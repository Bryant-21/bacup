//! `synthesize_object_lod`: gives converted FO4 base records a Distant LOD (`MNAM`) so lodgen produces object LOD (`.bto`).
//! Lodgen drops any ref whose base has no DistantLOD model. Runs after translate+fixups and before `build_esp`; with
//! `defer_proxies` that pass only decides candidates, and Finalize Plugin Records calls again with `proxy_plan` to build proxies.

use crate::ascii_case::{strip_prefix_ignore_ascii_case, strip_suffix_ignore_ascii_case};
use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::mem;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bytes::Bytes;
use indexmap::IndexMap;
use nif_core_native::convert_file::{ConvertFileOptions, convert_nif_file};
use nif_core_native::model::{NifBlock, NifFile, NifValue};
use regen_core::{AssetJob, ItemFailure, JobCx, JobKey, JobKind, JobRef, Jobs, Sink, SinkError};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use smol_str::SmolStr;

use esp_authoring_core::plugin_runtime::{
    NativePluginSlot, ParsedItem, ParsedRecord, ParsedSubrecord, plugin_handle_store_ref,
};

use crate::phase::lod_assets::{
    FO4_DIRECT_MNAM_BASE_SIGS, LOD_BASE_SIGS, lod_abs_path, should_skip_object_lod_model,
};
use crate::phase::lod_paths::derive_lod_candidates;
use crate::phase::{Phase, PhaseCtx, PhaseError, PhaseReport};
use crate::game::Game;

/// FO4 record flag bit 15, "Has Distant LOD".
const FLAG_HAS_DISTANT_LOD: u32 = 0x0000_8000;
const FLAG_DELETED: u32 = 0x0000_0020;
const FLAG_REFR_VISIBLE_WHEN_DISTANT: u32 = 0x0000_8000;
/// Starfield `LAYR.LODB` bit 0: the CK builds the layer's refs into composite LOD. Child layers do not inherit it.
const LAYR_LODB_BUILDS_LOD: u32 = 0x1;

const XALG_NEVER_VISIBLE_DISTANT: u64 = 0x0000_0008;
const XALG_VISIBLE_DISTANT: u64 = 0x0000_0200;
const MULTIREF_LOD_KEYWORD_OBJECT_ID: u32 = 0x0019_5411;

/// FO4 MNAM "Distant LOD" layout: 4 fixed CP-1252 slots of 260 bytes each.
const MNAM_SLOT: usize = 260;
const FO76_GENERATED_PROXY_PREFIX: &str = "LOD\\Generated\\FO76";
const SKYRIM_GENERATED_PROXY_PREFIX: &str = "LOD\\Generated\\SkyrimSE";
// FNV and FO3 bases keep their source object ids, so each game needs its own proxy folder.
const FNV_GENERATED_PROXY_PREFIX: &str = "LOD\\Generated\\FNV";
const FO3_GENERATED_PROXY_PREFIX: &str = "LOD\\Generated\\FO3";
const STARFIELD_GENERATED_PROXY_PREFIX: &str = "LOD\\Generated\\Starfield";
const GENERATED_PROXY_PREFIXES: [&str; 5] = [
    FO76_GENERATED_PROXY_PREFIX,
    SKYRIM_GENERATED_PROXY_PREFIX,
    FNV_GENERATED_PROXY_PREFIX,
    FO3_GENERATED_PROXY_PREFIX,
    STARFIELD_GENERATED_PROXY_PREFIX,
];
const PROXY_RATIOS: [f32; 4] = [0.35, 0.18, 0.08, 0.035];
const PROXY_MAX_TRIANGLES_PER_SHAPE: [usize; 4] = [2_000, 800, 192, 48];
const PROXY_TARGET_ERRORS: [f32; 4] = [0.02, 0.06, 0.14, 0.28];
const STRUCTURE_PROXY_RATIOS: [f32; 4] = [0.35, 0.18, 0.70, 0.35];
const STRUCTURE_PROXY_MAX_TRIANGLES_PER_SHAPE: [usize; 4] = [2_000, 800, usize::MAX, usize::MAX];
const STRUCTURE_PROXY_TARGET_ERRORS: [f32; 4] = [0.02, 0.06, 0.02, 0.02];
const STRUCTURE_PROXY_LOCK_BORDER: [bool; 4] = [true, true, true, true];
const STRUCTURE_PROXY_ALLOW_SLOPPY: [bool; 4] = [false, false, false, false];
// Budgets sit at the vanilla p90 triangle ratio of LOD to full model (hand-made LODs hide the loss with baked cards);
// LOD16/32 halve on from LOD8.
const OWN_LOD_RATIOS: [f32; 4] = [0.08, 0.035, 0.015, 0.008];
const OWN_LOD_MAX_TRIANGLES_PER_SHAPE: [usize; 4] = [2_000, 600, 250, 100];
const OWN_LOD_TARGET_ERRORS: [f32; 4] = [0.01, 0.02, 0.05, 0.10];
pub(crate) const OBJECT_LOD_OVERLAY_RELATIVE_PATH: &str = ".modkit/object_lod_overlay.v1.json";
const OBJECT_LOD_PROXY_PLAN_RELATIVE_PATH: &str = ".modkit/object_lod_proxy_plan.json";
const OBJECT_LOD_OVERLAY_VERSION: u32 = 1;

pub struct SynthesizeObjectLodPhase;

impl Phase for SynthesizeObjectLodPhase {
    fn name(&self) -> &'static str {
        "synthesize_object_lod"
    }

    // The proxy_plan pass runs in Finalize's session on the output plugin alone; the record-track pass
    // reads the source only for hints and takes none when the run has no source.
    fn requires_source_plugin(&self) -> bool {
        false
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let target_handle_id = ctx.run.target_handle_id;
        let source_dir = ctx.source_extracted_dir.to_path_buf();
        let mod_path = ctx.mod_path.to_path_buf();
        let source_game = ctx.run.source;
        let overlay_path = mod_path.join(OBJECT_LOD_OVERLAY_RELATIVE_PATH);
        let plan_path = mod_path.join(OBJECT_LOD_PROXY_PLAN_RELATIVE_PATH);
        let event_tx = ctx.run.event_tx.clone();
        let log_objlod = |message: String| {
            eprintln!("{message}");
            let _ = event_tx.try_send(crate::phase::PhaseEvent::Log {
                phase: "synthesize_object_lod",
                level: crate::phase::LogLevel::Info,
                message,
            });
        };

        if param_flag(ctx.params, "proxy_plan") {
            let Some(plan) = take_proxy_plan(&plan_path)? else {
                return Ok(PhaseReport::default());
            };
            let source_hints = SourceLodHints {
                ref_visible_reference_ids: plan.ref_visible_reference_ids.into_iter().collect(),
                ..Default::default()
            };
            let (changed, assets_written, warnings) =
                build_proxies(ctx, &plan.source_dir, &plan.candidates, plan.virtual_bases, &source_hints, &log_objlod)?;
            return Ok(PhaseReport { records_changed: changed, assets_written, warnings, ..Default::default() });
        }

        remove_stale_object_lod_overlay(&overlay_path)?;
        remove_stale_object_lod_overlay(&plan_path)?;

        ctx.check_cancel()?;

        let mut changed: u32 = 0;
        let mut pending = Vec::new();
        let mut virtual_bases = Vec::new();
        let source_hints_for_overlay;
        {
            let mut store = plugin_handle_store_ref()
                .lock()
                .map_err(|e| PhaseError::Internal(format!("plugin handle store poisoned: {e}")))?;
            let started = std::time::Instant::now();
            let source_hints = store
                .get(&ctx.run.source_handle_id)
                .map(|slot| source_lod_hints(slot, &source_dir))
                .transpose()?.unwrap_or_default();
            log_objlod(format!(
                "[objlod_timing] collect_source_lod_hints elapsed_ms={}",
                started.elapsed().as_millis()
            ));
            source_hints_for_overlay = source_hints.clone();
            let slot = store.get_mut(&target_handle_id).ok_or_else(|| {
                PhaseError::Internal(format!("unknown target handle {target_handle_id}"))
            })?;

            let started = std::time::Instant::now();
            let visible_scol_components =
                collect_visible_scol_component_ids(&slot.parsed.root_items, &source_hints, Some(slot));
            log_objlod(format!(
                "[objlod_timing] collect_visible_scol_components elapsed_ms={}",
                started.elapsed().as_millis()
            ));
            let started = std::time::Instant::now();
            synthesize_in_items(
                &mut slot.parsed.root_items,
                &mod_path,
                &source_dir,
                &source_hints,
                &visible_scol_components,
                source_game,
                &mut changed,
                &mut pending,
            );
            log_objlod(format!(
                "[objlod_timing] synthesize_in_items changed={changed} elapsed_ms={}",
                started.elapsed().as_millis()
            ));
            let started = std::time::Instant::now();
            collect_virtual_lod_bases(
                &slot.parsed.root_items,
                &mod_path,
                &source_dir,
                &source_hints,
                &visible_scol_components,
                source_game,
                &mut virtual_bases,
                &mut pending,
            );
            log_objlod(format!(
                "[objlod_timing] collect_virtual_lod_bases virtual_bases={} elapsed_ms={}",
                virtual_bases.len(),
                started.elapsed().as_millis()
            ));
            if changed > 0 {
                slot.clear_record_count_cache();
                slot.invalidate_sections();
            }
        }

        ctx.check_cancel()?;

        if param_flag(ctx.params, "defer_proxies") {
            let mut ref_visible_reference_ids: Vec<u32> =
                source_hints_for_overlay.ref_visible_reference_ids.into_iter().collect();
            ref_visible_reference_ids.sort_unstable();
            let plan = ProxyPlan { source_dir, candidates: pending, virtual_bases, ref_visible_reference_ids };
            write_proxy_plan(&plan_path, &plan)?;
            log_objlod(format!(
                "[objlod_timing] proxies deferred until the converted models exist: candidates={} virtual_bases={}",
                plan.candidates.len(),
                plan.virtual_bases.len()
            ));
            return Ok(PhaseReport { records_changed: changed, ..Default::default() });
        }

        let (proxy_changed, assets_written, warnings) =
            build_proxies(ctx, &source_dir, &pending, virtual_bases, &source_hints_for_overlay, &log_objlod)?;
        Ok(PhaseReport {
            records_changed: changed.saturating_add(proxy_changed),
            assets_written,
            warnings,
            ..Default::default()
        })
    }
}

fn param_flag(params: &JsonValue, name: &str) -> bool {
    params.get(name).and_then(JsonValue::as_bool).unwrap_or(false)
}

/// What the record-track pass decided, for the pass that builds proxies once the converted models are in the output: a
/// proxy decimated from the source NIF lacks the materials the NIF stage gives the converted model.
#[derive(Serialize, Deserialize)]
struct ProxyPlan {
    source_dir: PathBuf,
    candidates: Vec<ProxyCandidate>,
    virtual_bases: Vec<GeneratedProxyMnam>,
    ref_visible_reference_ids: Vec<u32>,
}

fn write_proxy_plan(path: &Path, plan: &ProxyPlan) -> Result<(), PhaseError> {
    let io = |error: std::io::Error| PhaseError::Internal(format!("write object LOD proxy plan {}: {error}", path.display()));
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(io)?;
    let bytes = serde_json::to_vec(plan)
        .map_err(|error| PhaseError::Internal(format!("serialize object LOD proxy plan: {error}")))?;
    std::fs::write(path, bytes).map_err(io)
}

/// The plan the record-track pass left, removed once read; `None` when there is none.
fn take_proxy_plan(path: &Path) -> Result<Option<ProxyPlan>, PhaseError> {
    let bytes = match source_vfs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(PhaseError::Internal(format!("read object LOD proxy plan {}: {error}", path.display()))),
    };
    let plan = serde_json::from_slice(&bytes)
        .map_err(|error| PhaseError::Internal(format!("parse object LOD proxy plan {}: {error}", path.display())))?;
    remove_stale_object_lod_overlay(path)?;
    Ok(Some(plan))
}

/// Builds the proxies, gives bases whose proxy was built their MNAM and writes the overlay. Returns (records changed, assets written, warnings).
fn build_proxies(
    ctx: &mut PhaseCtx<'_>,
    source_dir: &Path,
    pending: &[ProxyCandidate],
    mut virtual_bases: Vec<GeneratedProxyMnam>,
    source_hints_for_overlay: &SourceLodHints,
    log_objlod: &dyn Fn(String),
) -> Result<(u32, u32, u32), PhaseError> {
    let target_handle_id = ctx.run.target_handle_id;
    let mod_path = ctx.mod_path.to_path_buf();
    let pending = &with_built_tree_lods(pending, &mod_path)[..];
    let source_game = ctx.run.source;
    let conversion_workers = parse_conversion_workers(ctx.params, ctx.run.config.conversion_workers);
    let overlay_path = mod_path.join(OBJECT_LOD_OVERLAY_RELATIVE_PATH);
    let mut changed = 0u32;
    let unique_source_models = pending
        .iter()
        .map(|candidate| candidate.source_mnam.to_ascii_lowercase())
        .collect::<HashSet<_>>()
        .len();
    let started = std::time::Instant::now();
    let jobs_core = crate::phase::nifs::outputs::job_core(ctx);
    let native_material_namespace =
        crate::native_starfield::active(ctx.run).then(|| crate::native_starfield::material_namespace(ctx.run));
    let generated = generate_proxy_candidates(
        pending,
        &mod_path,
        source_dir,
        source_game,
        native_material_namespace.as_deref(),
        &jobs_core,
        conversion_workers,
        ctx.cancel,
    )?;
    let materials = far_materials(&generated);
    let bakes: Vec<FarMaterialJob<'_>> =
        materials.iter().map(|(mat, colour)| FarMaterialJob { mat, vertex_color: *colour, mod_path: &mod_path, source_dir }).collect();
    let runner = Jobs { workers: conversion_workers, budget: &jobs_core.budget, sink: &jobs_core.sink, gpu: None, cancel: ctx.cancel };
    let mut warning_messages = Vec::new();
    for (material, result) in materials.keys().zip(runner.run(&bakes)) {
        match result {
            Ok(warnings) => warning_messages.extend(warnings),
            Err(ItemFailure::Cancelled) => return Err(PhaseError::Cancelled),
            Err(ItemFailure::Failed(error)) => warning_messages.push(format!("far material {material}: {error}")),
        }
    }
    if let Err(error) = regen_core::sink::store_receipts(&mod_path, &jobs_core.sink.receipts()) {
        return Err(PhaseError::Internal(format!("synthesize_object_lod: receipt store: {error}")));
    }
    let mut proxy_timing = ProxyGenerationTiming::default();
    for result in &generated {
        proxy_timing.merge(result.timing);
    }
    log_objlod(format!(
        "[objlod_timing] generate_proxy_candidates pending={} elapsed_ms={}",
        pending.len(),
        started.elapsed().as_millis()
    ));
    log_objlod(format!(
        "[objlod_timing] generate_proxy_candidate_workers unique_source_models={} source_resolution_ms={} nif_probe_ms={} emission_ms={} source_path_probes={} nif_loads={} outputs_attempted={} directory_preparations={}",
        unique_source_models,
        proxy_timing.source_resolution.as_millis(),
        proxy_timing.nif_probe.as_millis(),
        proxy_timing.emission.as_millis(),
        proxy_timing.source_path_probes,
        proxy_timing.nif_loads,
        proxy_timing.outputs_attempted,
        proxy_timing.directory_preparations,
    ));
    let assets_written: u32 = generated
        .iter()
        .map(|r| r.assets_written)
        .sum::<usize>()
        .try_into()
        .unwrap_or(u32::MAX);
    warning_messages.extend(generated.iter().flat_map(|r| r.warnings.iter().cloned()));
    let warnings: u32 = warning_messages.len().try_into().unwrap_or(u32::MAX);
    for warning in &warning_messages {
        let sym = ctx
            .run
            .interner
            .intern(&format!("synthesize_object_lod:{warning}"));
        ctx.run.warnings.push(sym);
    }
    let successful: Vec<GeneratedProxyMnam> =
        generated.into_iter().filter_map(|r| r.generated).collect();
    log_objlod(format!(
        "[objlod_timing] card_lods_replaced_by_full_model_proxy={}",
        successful.iter().filter(|proxy| proxy.replaces_card_lod).count()
    ));
    virtual_bases.extend(
        successful
            .iter()
            .filter(|generated| {
                !FO4_DIRECT_MNAM_BASE_SIGS.contains(&generated.signature.as_str())
            })
            .cloned(),
    );

    if !successful.is_empty() || !virtual_bases.is_empty() {
        let started = std::time::Instant::now();
        let mut store = plugin_handle_store_ref()
            .lock()
            .map_err(|e| PhaseError::Internal(format!("plugin handle store poisoned: {e}")))?;
        let slot = store.get_mut(&target_handle_id).ok_or_else(|| {
            PhaseError::Internal(format!("unknown target handle {target_handle_id}"))
        })?;
        let proxy_changed =
            apply_generated_proxy_mnams(&mut slot.parsed.root_items, &successful);
        if proxy_changed > 0 {
            changed = changed.saturating_add(proxy_changed);
            slot.clear_record_count_cache();
            slot.invalidate_sections();
        }
        if !virtual_bases.is_empty() {
            let overlay = build_object_lod_overlay(
                &slot.parsed.root_items,
                &virtual_bases,
                source_hints_for_overlay,
                &ctx.run.config.output_plugin_name,
                Some(slot),
            )?;
            if !overlay.entries.is_empty() {
                write_object_lod_overlay(&overlay_path, &overlay)?;
            }
        }
        log_objlod(format!(
            "[objlod_timing] apply_mnams_and_overlay proxy_changed={proxy_changed} elapsed_ms={}",
            started.elapsed().as_millis()
        ));
    }

    Ok((changed, assets_written, warnings))
}

type SourceMnamMap = HashMap<(String, u32), [Option<String>; 4]>;
type SourceObjectIdSet = HashSet<u32>;

#[derive(Clone, Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
struct SourceLodHints {
    mnams: SourceMnamMap,
    base_visible_distant: SourceObjectIdSet,
    ref_visible_distant: SourceObjectIdSet,
    ref_visible_reference_ids: SourceObjectIdSet,
    /// Refs on a Starfield LOD layer: their target placement gets Visible When Distant.
    lod_layer_reference_ids: SourceObjectIdSet,
    never_visible_distant: SourceObjectIdSet,
    has_source: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ProxyCandidate {
    signature: String,
    form_id: u32,
    source_mnam: String,
    slots: [Option<String>; 4],
    outputs: Vec<ProxyOutput>,
    set_base_flag: bool,
    /// The shipped LOD mesh this proxy replaces; it stays in MNAM if the proxy cannot be built.
    replaces_card_lod: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ProxyOutput {
    level: usize,
    mnam: String,
    /// The shipped LOD mesh this level copies as is, in place of decimating the full model.
    copy_of: Option<String>,
}

#[derive(Debug)]
struct ProxyGenerationResult {
    generated: Option<GeneratedProxyMnam>,
    far_materials: Vec<FarMaterial>,
    assets_written: usize,
    warnings: Vec<String>,
    timing: ProxyGenerationTiming,
}

#[derive(Clone, Copy, Debug, Default)]
struct ProxyGenerationTiming {
    source_resolution: Duration,
    nif_probe: Duration,
    emission: Duration,
    source_path_probes: usize,
    nif_loads: usize,
    outputs_attempted: usize,
    directory_preparations: usize,
}

impl ProxyGenerationTiming {
    fn merge(&mut self, other: Self) {
        self.source_resolution += other.source_resolution;
        self.nif_probe += other.nif_probe;
        self.emission += other.emission;
        self.source_path_probes += other.source_path_probes;
        self.nif_loads += other.nif_loads;
        self.outputs_attempted += other.outputs_attempted;
        self.directory_preparations += other.directory_preparations;
    }
}

#[derive(Clone, Copy)]
struct ProxyDecimationProfile {
    ratios: [f32; 4],
    max_triangles_per_shape: [usize; 4],
    target_errors: [f32; 4],
    lock_border: [bool; 4],
    allow_sloppy: [bool; 4],
}

const DEFAULT_PROXY_DECIMATION_PROFILE: ProxyDecimationProfile = ProxyDecimationProfile {
    ratios: PROXY_RATIOS,
    max_triangles_per_shape: PROXY_MAX_TRIANGLES_PER_SHAPE,
    target_errors: PROXY_TARGET_ERRORS,
    lock_border: [false, false, false, false],
    allow_sloppy: [false, false, true, true],
};

const STRUCTURE_PROXY_DECIMATION_PROFILE: ProxyDecimationProfile = ProxyDecimationProfile {
    ratios: STRUCTURE_PROXY_RATIOS,
    max_triangles_per_shape: STRUCTURE_PROXY_MAX_TRIANGLES_PER_SHAPE,
    target_errors: STRUCTURE_PROXY_TARGET_ERRORS,
    lock_border: STRUCTURE_PROXY_LOCK_BORDER,
    allow_sloppy: STRUCTURE_PROXY_ALLOW_SLOPPY,
};

const OWN_LOD_DECIMATION_PROFILE: ProxyDecimationProfile = ProxyDecimationProfile {
    ratios: OWN_LOD_RATIOS,
    max_triangles_per_shape: OWN_LOD_MAX_TRIANGLES_PER_SHAPE,
    target_errors: OWN_LOD_TARGET_ERRORS,
    lock_border: [false, false, false, false],
    allow_sloppy: [false, false, true, true],
};

const OWN_STRUCTURE_LOD_DECIMATION_PROFILE: ProxyDecimationProfile = ProxyDecimationProfile {
    lock_border: [true, true, true, true],
    allow_sloppy: [false, false, false, false],
    ..OWN_LOD_DECIMATION_PROFILE
};

/// Pairs whose object LOD is decimated from the full model; the shipped LOD mesh only opts a base in (its low-res geometry
/// and textures read as blurry slabs next to FO4). Starfield copies its shipped LOD instead (see `push_own_lod_proxy`).
fn decimates_own_lod(source: Game) -> bool {
    matches!(source, Game::Fo3 | Game::Fnv | Game::Skyrim | Game::SkyrimSe | Game::Oblivion | Game::Starfield)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct GeneratedProxyMnam {
    signature: String,
    form_id: u32,
    slots: [Option<String>; 4],
    set_base_flag: bool,
    replaces_card_lod: bool,
}

#[derive(Debug, Serialize)]
struct ObjectLodOverlayDocument {
    schema_version: u32,
    plugin_name: String,
    plugin_size: u64,
    plugin_mtime_ns: u64,
    entries: Vec<ObjectLodOverlayEntry>,
}

#[derive(Clone, Debug, Serialize)]
struct ObjectLodOverlayEntry {
    reference_form_id: u32,
    placed_base_form_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    component_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    component_base_form_id: Option<u32>,
    base_signature: String,
    lod_models: [Option<String>; 4],
    force_visible: bool,
}

#[derive(Clone, Copy)]
struct OverlayPlacedRef {
    form_id: u32,
    base_form_id: u32,
    requests_lod: bool,
    in_visible_distant_group: bool,
}

fn synthesize_in_items(
    items: &mut [ParsedItem],
    mod_path: &Path,
    source_dir: &Path,
    source_hints: &SourceLodHints,
    visible_scol_components: &HashSet<u32>,
    source_game: Game,
    changed: &mut u32,
    pending: &mut Vec<ProxyCandidate>,
) {
    for item in items {
        match item {
            // The ref, not its base, opts in: the base's other placements stay out of LOD.
            ParsedItem::Record(record)
                if record.signature.as_str() == "REFR"
                    && record.flags & FLAG_REFR_VISIBLE_WHEN_DISTANT == 0
                    && source_hints.lod_layer_reference_ids.contains(&local_object_id(record.form_id)) =>
            {
                record.flags |= FLAG_REFR_VISIBLE_WHEN_DISTANT;
                *changed += 1;
            }
            ParsedItem::Record(record) => {
                if synthesize_record_with_visible_components(
                    record,
                    mod_path,
                    source_dir,
                    source_hints,
                    visible_scol_components,
                    source_game,
                    pending,
                ) {
                    *changed += 1;
                }
            }
            ParsedItem::Group(group) => {
                synthesize_in_items(
                    &mut group.children,
                    mod_path,
                    source_dir,
                    source_hints,
                    visible_scol_components,
                    source_game,
                    changed,
                    pending,
                );
            }
        }
    }
}

#[cfg(test)]
fn synthesize_record(
    record: &mut ParsedRecord,
    mod_path: &Path,
    source_dir: &Path,
    source_hints: &SourceLodHints,
    source_game: Game,
    pending: &mut Vec<ProxyCandidate>,
) -> bool {
    synthesize_record_with_visible_components(
        record,
        mod_path,
        source_dir,
        source_hints,
        &HashSet::new(),
        source_game,
        pending,
    )
}

fn synthesize_record_with_visible_components(
    record: &mut ParsedRecord,
    mod_path: &Path,
    source_dir: &Path,
    source_hints: &SourceLodHints,
    visible_scol_components: &HashSet<u32>,
    source_game: Game,
    pending: &mut Vec<ProxyCandidate>,
) -> bool {
    if !LOD_BASE_SIGS.contains(&record.signature.as_str()) {
        return false;
    }
    if record.flags & FLAG_DELETED != 0 {
        return suppress_target_distant_lod(record);
    }
    if !FO4_DIRECT_MNAM_BASE_SIGS.contains(&record.signature.as_str()) {
        return suppress_target_distant_lod(record);
    }
    let record_object_id = local_object_id(record.form_id);
    if source_hints
        .never_visible_distant
        .contains(&record_object_id)
    {
        return suppress_target_distant_lod(record);
    }
    let modl = record_modl(record);
    if modl.as_deref().is_some_and(should_skip_object_lod_model) {
        return suppress_target_distant_lod(record);
    }
    let base_visible = source_hints
        .base_visible_distant
        .contains(&record_object_id);
    let ref_visible = source_hints.ref_visible_distant.contains(&record_object_id);
    let is_tree = record.signature.as_str() == "TREE";
    let is_scol = record.signature.as_str() == "SCOL";
    let tree_uses_tree_policy = is_tree;
    let can_emit_lod = !source_hints.has_source
        || tree_uses_tree_policy
        || base_visible
        || ref_visible
        || visible_scol_components.contains(&record_object_id);
    let can_set_base_flag = !source_hints.has_source || tree_uses_tree_policy || base_visible;

    if record_has_non_empty_mnam(record) {
        if record_has_generated_proxy_mnam(record) {
            if is_scol {
                return suppress_target_distant_lod(record);
            }
            if !can_emit_lod {
                return suppress_target_distant_lod(record);
            }
            let mut changed = false;
            if !can_set_base_flag && record.flags & FLAG_HAS_DISTANT_LOD != 0 {
                record.flags &= !FLAG_HAS_DISTANT_LOD;
                record.raw_payload = None;
                changed = true;
            }
            if let Some(candidate) = missing_generated_proxy_candidate(
                record,
                mod_path,
                can_set_base_flag,
                generated_proxy_prefix_for_source(source_game),
            ) {
                pending.push(candidate);
            }
            return changed;
        }
        if let Some(candidate) = missing_generated_proxy_candidate(
            record,
            mod_path,
            can_set_base_flag,
            generated_proxy_prefix_for_source(source_game),
        ) {
            pending.push(candidate);
        } else if decimates_own_lod(source_game) {
            let shipped = record.subrecords.iter().find(|s| s.signature.as_str() == "MNAM").map(|s| raw_mnam_slots(&s.data));
            if let (Some(modl), Some(shipped)) = (modl.as_deref(), shipped) {
                let set_base_flag = can_set_base_flag || record.flags & FLAG_HAS_DISTANT_LOD != 0;
                push_own_lod_proxy(record, modl, &shipped, set_base_flag, source_game, pending);
            }
        }
        return false;
    }
    let key = (record.signature.to_string(), record_object_id);
    if let Some(slots) = source_hints.mnams.get(&key) {
        write_mnam(record, slots);
        record.flags |= FLAG_HAS_DISTANT_LOD;
        record.raw_payload = None;
        if decimates_own_lod(source_game) {
            if let Some(modl) = modl.as_deref() {
                push_own_lod_proxy(record, modl, slots, true, source_game, pending);
            }
        }
        return true;
    }
    let Some(modl) = modl else {
        return false;
    };

    let Some(slots) = resolve_lod_slots(&modl, source_dir, source_game) else {
        if !can_emit_lod {
            return false;
        }
        if is_scol {
            return false;
        }
        if let Some(candidate) = generated_proxy_candidate_with_prefix(
            record,
            &modl,
            can_set_base_flag,
            generated_proxy_prefix_for_source(source_game),
        ) {
            pending.push(candidate);
        }
        return false;
    };

    // FO3/FNV: the GECK only LODs refs flagged Visible When Distant, leaving most placements of a base that ships a `_lod.nif`
    // out of the distance; a shipped LOD mesh opts every ref in.
    let shipped_lod_opts_in = matches!(source_game, Game::Fnv | Game::Fo3);
    if !can_emit_lod && !shipped_lod_opts_in {
        return false;
    }
    let can_set_base_flag = can_set_base_flag || shipped_lod_opts_in;
    write_mnam(record, &slots);
    if can_set_base_flag {
        record.flags |= FLAG_HAS_DISTANT_LOD;
    } else {
        record.flags &= !FLAG_HAS_DISTANT_LOD;
    }
    record.raw_payload = None;
    if decimates_own_lod(source_game) {
        push_own_lod_proxy(record, &modl, &slots, can_set_base_flag, source_game, pending);
    }
    true
}

fn push_own_lod_proxy(
    record: &ParsedRecord,
    modl: &str,
    shipped: &[Option<String>; 4],
    set_base_flag: bool,
    source_game: Game,
    pending: &mut Vec<ProxyCandidate>,
) {
    // Shipped tree LODs are crossed cards built for the distance; decimating leaf cards erases the canopy.
    if record.signature.as_str() == "TREE" {
        return;
    }
    if let Some(mut candidate) =
        generated_proxy_candidate_with_prefix(record, modl, set_base_flag, generated_proxy_prefix_for_source(source_game))
    {
        candidate.replaces_card_lod = shipped.iter().flatten().next().cloned();
        // Starfield's LOD is baked for the distance (cards kept, 0..1 UVs on its own texture where the full
        // model's tile), so the proxy keeps that geometry and only names the baked BGSM for the native .mat.
        if source_game == Game::Starfield {
            for output in &mut candidate.outputs {
                output.copy_of = shipped[output.level].clone();
            }
        }
        pending.push(candidate);
    }
}

fn collect_virtual_lod_bases(
    items: &[ParsedItem],
    mod_path: &Path,
    source_dir: &Path,
    source_hints: &SourceLodHints,
    visible_scol_components: &HashSet<u32>,
    source_game: Game,
    ready: &mut Vec<GeneratedProxyMnam>,
    pending: &mut Vec<ProxyCandidate>,
) {
    for item in items {
        match item {
            ParsedItem::Record(record)
                if LOD_BASE_SIGS.contains(&record.signature.as_str())
                    && !FO4_DIRECT_MNAM_BASE_SIGS.contains(&record.signature.as_str()) =>
            {
                collect_virtual_lod_base(
                    record,
                    mod_path,
                    source_dir,
                    source_hints,
                    visible_scol_components,
                    source_game,
                    ready,
                    pending,
                );
            }
            ParsedItem::Group(group) => collect_virtual_lod_bases(
                &group.children,
                mod_path,
                source_dir,
                source_hints,
                visible_scol_components,
                source_game,
                ready,
                pending,
            ),
            _ => {}
        }
    }
}

fn collect_virtual_lod_base(
    record: &ParsedRecord,
    _mod_path: &Path,
    source_dir: &Path,
    source_hints: &SourceLodHints,
    visible_scol_components: &HashSet<u32>,
    source_game: Game,
    ready: &mut Vec<GeneratedProxyMnam>,
    pending: &mut Vec<ProxyCandidate>,
) {
    if record.flags & FLAG_DELETED != 0 {
        return;
    }
    let object_id = local_object_id(record.form_id);
    if source_hints.never_visible_distant.contains(&object_id)
        || record_modl(record)
            .as_deref()
            .is_some_and(should_skip_object_lod_model)
    {
        return;
    }
    let base_visible = source_hints.base_visible_distant.contains(&object_id);
    let ref_visible = source_hints.ref_visible_distant.contains(&object_id);
    let is_tree = record.signature.as_str() == "TREE";
    let is_scol = record.signature.as_str() == "SCOL";
    let tree_uses_tree_policy = is_tree;
    let can_emit_lod = !source_hints.has_source
        || tree_uses_tree_policy
        || base_visible
        || ref_visible
        || visible_scol_components.contains(&object_id);
    if !can_emit_lod {
        return;
    }
    let force_base_visible = !source_hints.has_source || tree_uses_tree_policy || base_visible;
    let key = (record.signature.to_string(), object_id);
    let modl = record_modl(record);
    let shipped = source_hints.mnams.get(&key).cloned().or_else(|| {
        modl.as_deref().and_then(|modl| resolve_lod_slots(modl, source_dir, source_game))
    });
    if let Some(slots) = shipped {
        // A successful proxy is appended to `virtual_bases` after this fallback and wins the overlay key.
        if decimates_own_lod(source_game) {
            if let Some(modl) = modl.as_deref() {
                push_own_lod_proxy(record, modl, &slots, force_base_visible, source_game, pending);
            }
        }
        ready.push(GeneratedProxyMnam {
            signature: record.signature.to_string(),
            form_id: object_id,
            slots,
            set_base_flag: force_base_visible,
            replaces_card_lod: false,
        });
        return;
    }
    let Some(modl) = modl else {
        return;
    };
    if !is_scol {
        if let Some(candidate) = generated_proxy_candidate_with_prefix(
            record,
            &modl,
            force_base_visible,
            generated_proxy_prefix_for_source(source_game),
        ) {
            pending.push(candidate);
        }
    }
}

fn build_object_lod_overlay(
    items: &[ParsedItem],
    virtual_bases: &[GeneratedProxyMnam],
    source_hints: &SourceLodHints,
    plugin_name: &str,
    slot: Option<&NativePluginSlot>,
) -> Result<ObjectLodOverlayDocument, PhaseError> {
    let virtual_by_key: HashMap<(String, u32), &GeneratedProxyMnam> = virtual_bases
        .iter()
        .map(|base| ((base.signature.clone(), base.form_id), base))
        .collect();
    let mut records_by_form_id = HashMap::new();
    collect_lod_base_records(items, &mut records_by_form_id);
    let mut placed_refs = Vec::new();
    collect_overlay_placed_refs(items, false, slot, &mut placed_refs);
    let mut entries = Vec::new();
    for placed in placed_refs {
        let Some(placed_base) = records_by_form_id.get(&placed.base_form_id).copied() else {
            continue;
        };
        let force_ref_visible = placed.in_visible_distant_group
            || placed.requests_lod
            || source_hints
                .ref_visible_reference_ids
                .contains(&local_object_id(placed.form_id));
        if placed_base.signature.as_str() == "SCOL" {
            if let Some(virtual_base) =
                virtual_by_key.get(&("SCOL".to_string(), local_object_id(placed_base.form_id)))
            {
                entries.push(object_lod_overlay_entry(
                    placed.form_id,
                    placed_base.form_id,
                    None,
                    None,
                    virtual_base,
                    force_ref_visible,
                )?);
                continue;
            }
            for (component_index, component_base_form_id) in
                scol_component_base_form_ids(placed_base)
                    .into_iter()
                    .enumerate()
            {
                let Some(component_base) = records_by_form_id.get(&component_base_form_id).copied()
                else {
                    continue;
                };
                let Some(virtual_base) = virtual_by_key.get(&(
                    component_base.signature.to_string(),
                    local_object_id(component_base.form_id),
                )) else {
                    continue;
                };
                entries.push(object_lod_overlay_entry(
                    placed.form_id,
                    placed_base.form_id,
                    Some(component_index as u32),
                    Some(component_base.form_id),
                    virtual_base,
                    force_ref_visible,
                )?);
            }
            continue;
        }
        let Some(virtual_base) = virtual_by_key.get(&(
            placed_base.signature.to_string(),
            local_object_id(placed_base.form_id),
        )) else {
            continue;
        };
        entries.push(object_lod_overlay_entry(
            placed.form_id,
            placed_base.form_id,
            None,
            None,
            virtual_base,
            force_ref_visible,
        )?);
    }
    entries.sort_by_key(|entry| {
        (
            entry.reference_form_id,
            entry.placed_base_form_id,
            entry.component_index,
            entry.component_base_form_id,
        )
    });
    entries.dedup_by(|left, right| {
        left.reference_form_id == right.reference_form_id
            && left.placed_base_form_id == right.placed_base_form_id
            && left.component_index == right.component_index
            && left.component_base_form_id == right.component_base_form_id
    });
    Ok(ObjectLodOverlayDocument {
        schema_version: OBJECT_LOD_OVERLAY_VERSION,
        plugin_name: plugin_name.to_string(),
        plugin_size: 0,
        plugin_mtime_ns: 0,
        entries,
    })
}

fn object_lod_overlay_entry(
    reference_form_id: u32,
    placed_base_form_id: u32,
    component_index: Option<u32>,
    component_base_form_id: Option<u32>,
    virtual_base: &GeneratedProxyMnam,
    force_ref_visible: bool,
) -> Result<ObjectLodOverlayEntry, PhaseError> {
    let mut lod_models = [None, None, None, None];
    for (target, source) in lod_models.iter_mut().zip(&virtual_base.slots) {
        if let Some(path) = source {
            *target = Some(normalize_overlay_model_path(path)?);
        }
    }
    if lod_models.iter().all(Option::is_none) {
        return Err(PhaseError::Internal(format!(
            "object LOD overlay {:08X} has no model slots",
            reference_form_id
        )));
    }
    Ok(ObjectLodOverlayEntry {
        reference_form_id,
        placed_base_form_id,
        component_index,
        component_base_form_id,
        base_signature: virtual_base.signature.clone(),
        lod_models,
        force_visible: virtual_base.set_base_flag || force_ref_visible,
    })
}

fn normalize_overlay_model_path(path: &str) -> Result<String, PhaseError> {
    let normalized = path.trim().replace('/', "\\");
    let portable = normalized.replace('\\', "/");
    let candidate = Path::new(&portable);
    if normalized.is_empty()
        || normalized.contains('\0')
        || candidate.is_absolute()
        || candidate.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
        || !matches!(
            candidate.extension().and_then(|ext| ext.to_str()),
            Some(ext) if ext.eq_ignore_ascii_case("nif") || ext.eq_ignore_ascii_case("dds")
        )
    {
        return Err(PhaseError::Internal(format!(
            "unsafe object LOD overlay model path {path:?}"
        )));
    }
    Ok(normalized)
}

fn collect_lod_base_records<'a>(items: &'a [ParsedItem], out: &mut HashMap<u32, &'a ParsedRecord>) {
    for item in items {
        match item {
            ParsedItem::Record(record)
                if LOD_BASE_SIGS.contains(&record.signature.as_str())
                    && record.flags & FLAG_DELETED == 0 =>
            {
                out.insert(record.form_id, record);
            }
            ParsedItem::Group(group) => collect_lod_base_records(&group.children, out),
            _ => {}
        }
    }
}

fn collect_visible_scol_component_ids(
    items: &[ParsedItem],
    source_hints: &SourceLodHints,
    slot: Option<&NativePluginSlot>,
) -> HashSet<u32> {
    let mut records_by_form_id = HashMap::new();
    collect_lod_base_records(items, &mut records_by_form_id);
    let mut placed_refs = Vec::new();
    collect_overlay_placed_refs(items, false, slot, &mut placed_refs);
    let mut components = HashSet::new();
    for placed in placed_refs {
        let Some(base) = records_by_form_id.get(&placed.base_form_id).copied() else {
            continue;
        };
        if base.signature.as_str() != "SCOL"
            || !(placed.in_visible_distant_group
                || placed.requests_lod
                || source_hints
                    .ref_visible_reference_ids
                    .contains(&local_object_id(placed.form_id))
                || source_hints
                    .ref_visible_distant
                    .contains(&local_object_id(base.form_id)))
        {
            continue;
        }
        for component_form_id in scol_component_base_form_ids(base) {
            if records_by_form_id.contains_key(&component_form_id) {
                components.insert(local_object_id(component_form_id));
            }
        }
    }
    components
}

fn collect_overlay_placed_refs(
    items: &[ParsedItem],
    in_visible_distant_group: bool,
    slot: Option<&NativePluginSlot>,
    out: &mut Vec<OverlayPlacedRef>,
) {
    for item in items {
        match item {
            ParsedItem::Record(record)
                if record.signature.as_str() == "REFR" && record.flags & FLAG_DELETED == 0 =>
            {
                let mut first_name = None;
                let mut xalg = 0;
                let mut multiref = false;
                for (sig, data) in crate::source_read::placed_target_fields(slot, record) {
                    match &sig {
                        b"NAME" if first_name.is_none() => first_name = Some(read_u32_at(data, 0)),
                        b"XALG" => xalg |= read_xalg_flags(data),
                        b"XLKR" => multiref |= read_u32_at(data, 0).map(local_object_id) == Some(MULTIREF_LOD_KEYWORD_OBJECT_ID),
                        _ => {}
                    }
                }
                if let Some(Some(base_form_id)) = first_name {
                    out.push(OverlayPlacedRef {
                        form_id: record.form_id, base_form_id, in_visible_distant_group,
                        requests_lod: ref_requests_lod(record.flags, xalg, multiref),
                    });
                }
            }
            ParsedItem::Group(group) => collect_overlay_placed_refs(
                &group.children,
                in_visible_distant_group || group.group_type == 10,
                slot,
                out,
            ),
            _ => {}
        }
    }
}

fn scol_component_base_form_ids(record: &ParsedRecord) -> Vec<u32> {
    let mut current_base = None;
    let mut components = Vec::new();
    for subrecord in &record.subrecords {
        match subrecord.signature.as_str() {
            "ONAM" => current_base = read_u32_at(&subrecord.data, 0),
            "DATA" => {
                if let Some(base) = current_base {
                    components.extend(std::iter::repeat_n(base, subrecord.data.len() / 28));
                }
            }
            _ => {}
        }
    }
    components
}

fn remove_stale_object_lod_overlay(path: &Path) -> Result<(), PhaseError> {
    if source_vfs::exists(&path) {
        std::fs::remove_file(path).map_err(|error| {
            PhaseError::Internal(format!(
                "remove stale object LOD overlay {}: {error}",
                path.display()
            ))
        })?;
    }
    Ok(())
}

fn write_object_lod_overlay(
    path: &Path,
    overlay: &ObjectLodOverlayDocument,
) -> Result<(), PhaseError> {
    let parent = path.parent().ok_or_else(|| {
        PhaseError::Internal(format!(
            "object LOD overlay has no parent: {}",
            path.display()
        ))
    })?;
    std::fs::create_dir_all(parent).map_err(|error| {
        PhaseError::Internal(format!(
            "create object LOD overlay directory {}: {error}",
            parent.display()
        ))
    })?;
    let bytes = serde_json::to_vec_pretty(overlay)
        .map_err(|error| PhaseError::Internal(format!("serialize object LOD overlay: {error}")))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|error| {
        PhaseError::Internal(format!("create object LOD overlay temp file: {error}"))
    })?;
    temporary.write_all(&bytes).map_err(|error| {
        PhaseError::Internal(format!("write object LOD overlay temp file: {error}"))
    })?;
    temporary.flush().map_err(|error| {
        PhaseError::Internal(format!("flush object LOD overlay temp file: {error}"))
    })?;
    temporary.persist(path).map_err(|error| {
        PhaseError::Internal(format!(
            "persist object LOD overlay {}: {}",
            path.display(),
            error.error
        ))
    })?;
    Ok(())
}

fn record_has_non_empty_mnam(record: &ParsedRecord) -> bool {
    record
        .subrecords
        .iter()
        .any(|s| s.signature.as_str() == "MNAM" && s.data.iter().any(|&b| b != 0))
}

fn missing_generated_proxy_candidate(
    record: &ParsedRecord,
    mod_path: &Path,
    set_base_flag: bool,
    generated_proxy_prefix: &str,
) -> Option<ProxyCandidate> {
    let mnam = record
        .subrecords
        .iter()
        .find(|s| s.signature.as_str() == "MNAM")?;
    let slots = raw_mnam_slots(&mnam.data);
    let mut has_generated_proxy = false;
    let mut missing_generated_proxy = false;
    for path in slots.iter().flatten() {
        if !is_generated_proxy_mnam(path) {
            continue;
        }
        has_generated_proxy = true;
        if !source_vfs::is_file(&mnam_abs_path_from_mod_root(mod_path, path)) {
            missing_generated_proxy = true;
        }
    }
    if !has_generated_proxy || !missing_generated_proxy {
        return None;
    }
    let modl = record
        .subrecords
        .iter()
        .find(|s| s.signature.as_str() == "MODL")
        .map(|s| read_zstring(&s.data))
        .filter(|m| !m.is_empty())?;
    generated_proxy_candidate_with_prefix(record, &modl, set_base_flag, generated_proxy_prefix)
}

fn record_has_generated_proxy_mnam(record: &ParsedRecord) -> bool {
    record
        .subrecords
        .iter()
        .find(|s| s.signature.as_str() == "MNAM")
        .map(|mnam| {
            raw_mnam_slots(&mnam.data)
                .iter()
                .flatten()
                .any(|path| is_generated_proxy_mnam(path))
        })
        .unwrap_or(false)
}

fn raw_mnam_slots(data: &[u8]) -> [Option<String>; 4] {
    let mut slots: [Option<String>; 4] = [None, None, None, None];
    for (level, slot) in slots.iter_mut().enumerate() {
        let off = level * MNAM_SLOT;
        if off >= data.len() {
            break;
        }
        let end = (off + MNAM_SLOT).min(data.len());
        let path = normalize_mnam_slot_path(&data[off..end]);
        if !path.is_empty() {
            *slot = Some(path);
        }
    }
    slots
}

fn is_generated_proxy_mnam(path: &str) -> bool {
    let normalized = path.replace('/', "\\");
    GENERATED_PROXY_PREFIXES
        .iter()
        .any(|prefix| {
            let prefix = format!("{prefix}\\");
            normalized
                .get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(&prefix))
        })
}

fn source_lod_hints(slot: &NativePluginSlot, source_dir: &Path) -> Result<SourceLodHints, PhaseError> {
    if !slot.has_projected_source_tree() {
        return Ok(collect_source_lod_hints(&slot.parsed.root_items, source_dir));
    }
    let layers = collect_lod_layers(&slot.parsed.root_items);
    let mut out = SourceLodHints { has_source: true, ..Default::default() };
    let mut signatures = LOD_BASE_SIGS.to_vec();
    signatures.push("REFR");
    slot.visit_lazy_records(&signatures, |record| {
        collect_source_lod_hint(record, source_dir, &layers, &mut out);
        std::ops::ControlFlow::Continue(())
    }).map_err(PhaseError::Internal)?;
    Ok(out)
}

fn collect_source_lod_hints(items: &[ParsedItem], source_dir: &Path) -> SourceLodHints {
    let mut out = SourceLodHints::default();
    out.has_source = true;
    let lod_layers = collect_lod_layers(items);
    collect_source_lod_hints_in_items(items, source_dir, &lod_layers, &mut out);
    out
}

/// Starfield opts refs into distant LOD by layer (its composite LOD), not by a flag on the ref or base.
fn collect_lod_layers(items: &[ParsedItem]) -> SourceObjectIdSet {
    items
        .iter()
        .filter_map(|item| match item {
            ParsedItem::Group(group) if &group.label == b"LAYR" => Some(&group.children),
            _ => None,
        })
        .flatten()
        .filter_map(|item| match item {
            ParsedItem::Record(record) => Some(crate::source_read::uncompressed_record_view(record)),
            ParsedItem::Group(_) => None,
        })
        .filter(|layer| {
            record_formid_subrecord(layer, "LODB").is_some_and(|lodb| lodb & LAYR_LODB_BUILDS_LOD != 0)
        })
        .map(|layer| local_object_id(layer.form_id))
        .collect()
}

fn collect_source_lod_hints_in_items(
    items: &[ParsedItem],
    source_dir: &Path,
    lod_layers: &SourceObjectIdSet,
    out: &mut SourceLodHints,
) {
    for item in items {
        match item {
            ParsedItem::Record(record) => collect_source_lod_hint(record, source_dir, lod_layers, out),
            ParsedItem::Group(group) => {
                collect_source_lod_hints_in_items(&group.children, source_dir, lod_layers, out)
            }
        }
    }
}

fn collect_source_lod_hint(record: &ParsedRecord, source_dir: &Path, lod_layers: &SourceObjectIdSet, out: &mut SourceLodHints) {
    if record.flags & FLAG_DELETED != 0 { return; }
    if LOD_BASE_SIGS.contains(&record.signature.as_str()) {
        let object_id = local_object_id(record.form_id);
        if record_modl(record)
            .as_deref()
            .is_some_and(should_skip_object_lod_model)
        {
            out.never_visible_distant.insert(object_id);
            return;
        }
        if source_record_is_never_visible_distant(record) {
            out.never_visible_distant.insert(object_id);
            return;
        }
        if let Some(slots) = source_mnam_slots(record, source_dir) {
            out.mnams
                .insert((record.signature.to_string(), object_id), slots);
        }
        if source_record_is_visible_distant(record) {
            out.base_visible_distant.insert(object_id);
        }
    } else if record.signature == "REFR" {
        let record = crate::source_read::uncompressed_record_view(record);
        let on_lod_layer = record_formid_subrecord(&record, "XLYR")
            .is_some_and(|layer| lod_layers.contains(&local_object_id(layer)));
        if on_lod_layer {
            out.lod_layer_reference_ids.insert(local_object_id(record.form_id));
        }
        if on_lod_layer || source_ref_requests_object_lod(&record) {
            out.ref_visible_reference_ids
                .insert(local_object_id(record.form_id));
            if let Some(base_form_id) = record_formid_subrecord(&record, "NAME") {
                out.ref_visible_distant.insert(local_object_id(base_form_id));
            }
        }
    }
}

fn source_mnam_slots(record: &ParsedRecord, source_dir: &Path) -> Option<[Option<String>; 4]> {
    let mnam = record
        .subrecords
        .iter()
        .find(|s| s.signature.as_str() == "MNAM")?;
    slots_from_mnam_bytes(&mnam.data, source_dir)
}

fn record_modl(record: &ParsedRecord) -> Option<String> {
    record
        .subrecords
        .iter()
        .find(|s| s.signature.as_str() == "MODL")
        .map(|s| read_zstring(&s.data))
        .filter(|m| !m.is_empty())
}

fn source_record_is_visible_distant(record: &ParsedRecord) -> bool {
    let flags = source_xalg_flags(record);
    if flags & XALG_NEVER_VISIBLE_DISTANT != 0 {
        return false;
    }
    record.flags & FLAG_HAS_DISTANT_LOD != 0 || flags & XALG_VISIBLE_DISTANT != 0
}

fn source_ref_requests_object_lod(record: &ParsedRecord) -> bool {
    ref_requests_lod(record.flags, source_xalg_flags(record), record_has_multiref_lod_link(record))
}

fn ref_requests_lod(flags: u32, xalg: u64, multiref: bool) -> bool {
    xalg & XALG_NEVER_VISIBLE_DISTANT == 0 && (flags & FLAG_HAS_DISTANT_LOD != 0 || xalg & XALG_VISIBLE_DISTANT != 0 || multiref)
}

fn record_has_multiref_lod_link(record: &ParsedRecord) -> bool {
    record
        .subrecords
        .iter()
        .filter(|s| s.signature.as_str() == "XLKR")
        .any(|s| {
            read_u32_at(&s.data, 0)
                .map(local_object_id)
                .is_some_and(|object_id| object_id == MULTIREF_LOD_KEYWORD_OBJECT_ID)
        })
}

fn source_record_is_never_visible_distant(record: &ParsedRecord) -> bool {
    source_xalg_flags(record) & XALG_NEVER_VISIBLE_DISTANT != 0
}

fn source_xalg_flags(record: &ParsedRecord) -> u64 {
    record
        .subrecords
        .iter()
        .filter(|s| s.signature.as_str() == "XALG")
        .fold(0u64, |acc, s| acc | read_xalg_flags(&s.data))
}

fn suppress_target_distant_lod(record: &mut ParsedRecord) -> bool {
    let original_subrecord_count = record.subrecords.len();
    record.subrecords.retain(|s| s.signature.as_str() != "MNAM");
    let had_distant_lod_flag = record.flags & FLAG_HAS_DISTANT_LOD != 0;
    record.flags &= !FLAG_HAS_DISTANT_LOD;
    let changed = original_subrecord_count != record.subrecords.len() || had_distant_lod_flag;
    if changed {
        record.raw_payload = None;
    }
    changed
}

fn record_formid_subrecord(record: &ParsedRecord, sig: &str) -> Option<u32> {
    let data = &record
        .subrecords
        .iter()
        .find(|s| s.signature.as_str() == sig)?
        .data;
    if data.len() < 4 {
        return None;
    }
    Some(u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
}

fn read_u32_at(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn local_object_id(form_id: u32) -> u32 {
    form_id & 0x00ff_ffff
}

fn read_xalg_flags(data: &[u8]) -> u64 {
    let mut bytes = [0u8; 8];
    let len = data.len().min(bytes.len());
    bytes[..len].copy_from_slice(&data[..len]);
    u64::from_le_bytes(bytes)
}

fn slots_from_mnam_bytes(data: &[u8], source_dir: &Path) -> Option<[Option<String>; 4]> {
    let mut slots: [Option<String>; 4] = [None, None, None, None];
    for (level, slot) in slots.iter_mut().enumerate() {
        let off = level * MNAM_SLOT;
        if off >= data.len() {
            break;
        }
        let end = (off + MNAM_SLOT).min(data.len());
        let path = normalize_mnam_slot_path(&data[off..end]);
        if path.is_empty() || !mnam_source_exists(source_dir, &path) {
            continue;
        }
        *slot = Some(path);
    }
    recover_misaligned_mnam_slots(data, source_dir, &mut slots);
    fill_far_lod_sibling_slots(source_dir, &mut slots);
    fill_missing_lod_slots(&mut slots);
    if slots.iter().any(Option::is_some) {
        Some(slots)
    } else {
        None
    }
}

fn normalize_mnam_slot_path(data: &[u8]) -> String {
    let mut path = read_zstring(data).trim().replace('/', "\\");
    if let Some(rest) = strip_prefix_ignore_ascii_case(&path, "meshes\\") {
        path = rest.to_string();
    }
    path
}

fn mnam_abs_path(source_dir: &Path, mnam: &str) -> PathBuf {
    let mut p = source_dir.join("meshes");
    let lower = mnam.to_ascii_lowercase().replace('\\', "/");
    for component in lower.split('/') {
        if !component.is_empty() {
            p.push(component);
        }
    }
    p
}

fn mnam_source_exists(source_dir: &Path, mnam: &str) -> bool {
    source_vfs::is_file(&mnam_abs_path(source_dir, mnam))
}

fn recover_misaligned_mnam_slots(data: &[u8], source_dir: &Path, slots: &mut [Option<String>; 4]) {
    for (offset, path) in scan_mnam_lod_paths(data, source_dir) {
        let level = ((offset + MNAM_SLOT / 2) / MNAM_SLOT).min(slots.len() - 1);
        if slots[level].is_none() {
            slots[level] = Some(path);
        }
    }
}

fn scan_mnam_lod_paths(data: &[u8], source_dir: &Path) -> Vec<(usize, String)> {
    let mut paths = Vec::new();
    for start in 0..data.len() {
        if !mk_core::asset_path::is_lod_path_start(data, start) {
            continue;
        }
        let Some(end) = find_nif_path_end(data, start) else {
            continue;
        };
        let path = String::from_utf8_lossy(&data[start..end])
            .trim()
            .replace('/', "\\");
        if mnam_source_exists(source_dir, &path) {
            paths.push((start, path));
        }
    }
    paths
}

fn find_nif_path_end(data: &[u8], start: usize) -> Option<usize> {
    let mut idx = start;
    while idx + 4 <= data.len() {
        if data[idx..idx + 4].eq_ignore_ascii_case(b".nif") {
            return Some(idx + 4);
        }
        let b = data[idx];
        if !(b == b'\\'
            || b == b'/'
            || b == b'_'
            || b == b'-'
            || b == b'.'
            || b.is_ascii_alphanumeric())
        {
            return None;
        }
        idx += 1;
    }
    None
}

fn fill_far_lod_sibling_slots(source_dir: &Path, slots: &mut [Option<String>; 4]) {
    let existing: Vec<String> = slots.iter().flatten().cloned().collect();
    for path in existing {
        let Some(source_level) = lod_suffix_level(&path) else {
            continue;
        };
        for level in source_level + 1..slots.len() {
            if slots[level].is_some() {
                continue;
            }
            let Some(candidate) = replace_lod_suffix_level(&path, level) else {
                continue;
            };
            if mnam_source_exists(source_dir, &candidate) {
                slots[level] = Some(candidate);
            }
        }
    }
}

fn lod_suffix_level(path: &str) -> Option<usize> {
    let lower = path.to_ascii_lowercase();
    let marker = "_lod_";
    let marker_idx = lower.rfind(marker)?;
    let digit_idx = marker_idx + marker.len();
    let bytes = lower.as_bytes();
    let digit = *bytes.get(digit_idx)?;
    if !bytes.get(digit_idx + 1..)?.eq(b".nif") || !(b'0'..=b'3').contains(&digit) {
        return None;
    }
    Some((digit - b'0') as usize)
}

fn replace_lod_suffix_level(path: &str, level: usize) -> Option<String> {
    if level > 3 {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    let marker_idx = lower.rfind("_lod_")?;
    let digit_idx = marker_idx + "_lod_".len();
    if !lower.as_bytes().get(digit_idx + 1..)?.eq(b".nif") {
        return None;
    }
    let mut out = String::with_capacity(path.len());
    out.push_str(&path[..digit_idx]);
    out.push(char::from(b'0' + level as u8));
    out.push_str(&path[digit_idx + 1..]);
    Some(out)
}

/// The 4 FO4 MNAM slot strings for a MODL, found by checking the source game's `_lod` convention under
/// `source_dir`. Multi-level (`_lod_0..3`) wins over single (`_lod`).
fn resolve_lod_slots(
    modl: &str,
    source_dir: &Path,
    source_game: Game,
) -> Option<[Option<String>; 4]> {
    let candidates = derive_lod_candidates(source_game, modl);
    if candidates.is_empty() {
        return None;
    }
    let mut slots: [Option<String>; 4] = [None, None, None, None];
    let mut any = false;
    for c in candidates.iter().filter(|c| c.multi) {
        if c.level < 4 && lod_source_exists(source_dir, &c.source_rel) {
            slots[c.level] = Some(c.mnam.clone());
            any = true;
        }
    }
    if any {
        fill_missing_lod_slots(&mut slots);
    }
    if !any {
        for c in candidates.iter().filter(|c| !c.multi) {
            if lod_source_exists(source_dir, &c.source_rel) {
                for slot in &mut slots {
                    *slot = Some(c.mnam.clone());
                }
                any = true;
                break;
            }
        }
    }
    if any { Some(slots) } else { None }
}

fn fill_missing_lod_slots(slots: &mut [Option<String>; 4]) {
    for level in 0..slots.len() {
        if slots[level].is_some() {
            continue;
        }
        let replacement = (level + 1..slots.len())
            .find_map(|idx| slots[idx].clone())
            .or_else(|| (0..level).rev().find_map(|idx| slots[idx].clone()));
        slots[level] = replacement;
    }
}

#[cfg(test)]
fn generated_proxy_candidate(
    record: &ParsedRecord,
    modl: &str,
    set_base_flag: bool,
) -> Option<ProxyCandidate> {
    generated_proxy_candidate_with_prefix(record, modl, set_base_flag, FO76_GENERATED_PROXY_PREFIX)
}

fn with_built_tree_lods(pending: &[ProxyCandidate], mod_path: &Path) -> Vec<ProxyCandidate> {
    let mut pending = pending.to_vec();
    for candidate in pending.iter_mut().filter(|candidate| candidate.signature == "TREE") {
        let Some(stem) = candidate.source_mnam.get(..candidate.source_mnam.len().saturating_sub(4)) else { continue };
        let distant = format!("{stem}_lod.nif");
        if source_vfs::is_file(&mnam_abs_path_from_mod_root(mod_path, &distant)) {
            for output in &mut candidate.outputs { output.copy_of.get_or_insert_with(|| distant.clone()); }
        }
    }
    pending
}

fn generated_proxy_candidate_with_prefix(
    record: &ParsedRecord,
    modl: &str,
    set_base_flag: bool,
    generated_proxy_prefix: &str,
) -> Option<ProxyCandidate> {
    if record.signature.as_str() == "SCOL" {
        return None;
    }
    let source_mnam = normalize_full_model_mnam_path(modl)?;
    let record_object_id = local_object_id(record.form_id);
    let mut slots: [Option<String>; 4] = [None, None, None, None];
    let mut outputs = Vec::with_capacity(4);
    for level in 0..4 {
        let mnam = generated_proxy_mnam_with_prefix(
            generated_proxy_prefix,
            &record.signature,
            record_object_id,
            level,
        );
        slots[level] = Some(mnam.clone());
        outputs.push(ProxyOutput { level, mnam, copy_of: None });
    }
    Some(ProxyCandidate {
        signature: record.signature.to_string(),
        form_id: record_object_id,
        source_mnam,
        slots,
        outputs,
        set_base_flag,
        replaces_card_lod: None,
    })
}

fn generated_proxy_mnam_with_prefix(
    generated_proxy_prefix: &str,
    signature: &str,
    form_id: u32,
    level: usize,
) -> String {
    format!(
        "{generated_proxy_prefix}\\{}\\{:06X}_LOD_{level}.nif",
        signature,
        form_id & 0x00ff_ffff
    )
}

fn generated_proxy_prefix_for_source(source: Game) -> &'static str {
    match source {
        Game::SkyrimSe => SKYRIM_GENERATED_PROXY_PREFIX,
        Game::Fnv => FNV_GENERATED_PROXY_PREFIX,
        Game::Fo3 => FO3_GENERATED_PROXY_PREFIX,
        Game::Starfield => STARFIELD_GENERATED_PROXY_PREFIX,
        _ => FO76_GENERATED_PROXY_PREFIX,
    }
}

/// A `Meshes\`-relative path a translated record names, as the source data names it: FNV/FO3 records name meshes under the
/// run's asset root, the extracted source has no root.
fn source_mesh_rel(path: &str, source_game: Game) -> &str {
    match source_game {
        Game::Fnv | Game::Fo3 => conv_core::legacy_assets::strip_legacy_asset_root(path),
        _ => path,
    }
}

fn normalize_full_model_mnam_path(modl: &str) -> Option<String> {
    let mut path = modl.trim().trim_end_matches('\0').trim().replace('/', "\\");
    while let Some(stripped) = path.strip_prefix('\\') {
        path = stripped.to_string();
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(&path, "meshes\\") {
        path = rest.to_string();
    }
    strip_suffix_ignore_ascii_case(&path, ".nif")?;
    Some(path)
}

fn mnam_abs_path_from_mod_root(mod_path: &Path, mnam: &str) -> PathBuf {
    let mut p = mod_path.join("data").join("Meshes");
    for component in mnam.replace('\\', "/").split('/') {
        if !component.is_empty() {
            p.push(component);
        }
    }
    p
}

fn apply_generated_proxy_mnams(items: &mut [ParsedItem], generated: &[GeneratedProxyMnam]) -> u32 {
    let by_key: HashMap<(String, u32), &GeneratedProxyMnam> = generated
        .iter()
        .map(|g| ((g.signature.clone(), g.form_id), g))
        .collect();
    apply_generated_proxy_mnams_in_items(items, &by_key)
}

fn apply_generated_proxy_mnams_in_items(
    items: &mut [ParsedItem],
    generated: &HashMap<(String, u32), &GeneratedProxyMnam>,
) -> u32 {
    let mut changed = 0u32;
    for item in items {
        match item {
            ParsedItem::Record(record) => {
                let key = (
                    record.signature.to_string(),
                    local_object_id(record.form_id),
                );
                if let Some(proxy) = generated.get(&key) {
                    if !FO4_DIRECT_MNAM_BASE_SIGS.contains(&record.signature.as_str()) {
                        continue;
                    }
                    if !proxy.replaces_card_lod
                        && record
                            .subrecords
                            .iter()
                            .any(|s| s.signature.as_str() == "MNAM" && s.data.iter().any(|&b| b != 0))
                    {
                        continue;
                    }
                    write_mnam(record, &proxy.slots);
                    if proxy.set_base_flag {
                        record.flags |= FLAG_HAS_DISTANT_LOD;
                    } else {
                        record.flags &= !FLAG_HAS_DISTANT_LOD;
                    }
                    record.raw_payload = None;
                    changed = changed.saturating_add(1);
                }
            }
            ParsedItem::Group(group) => {
                changed = changed.saturating_add(apply_generated_proxy_mnams_in_items(
                    &mut group.children,
                    generated,
                ));
            }
        }
    }
    changed
}

fn generate_proxy_candidates(
    candidates: &[ProxyCandidate],
    mod_path: &Path,
    source_dir: &Path,
    source_game: Game,
    native_material_namespace: Option<&str>,
    jobs_core: &crate::run::AssetJobCore,
    conversion_workers: Option<usize>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Vec<ProxyGenerationResult>, PhaseError> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let jobs: Vec<ProxyJob<'_>> = candidates
        .iter()
        .map(|candidate| {
            let source = proxy_source_paths(&candidate.source_mnam, mod_path, source_dir, source_game);
            let input_bytes = source.iter().find_map(|path| source_vfs::len(path).ok()).unwrap_or(0);
            ProxyJob { candidate, mod_path, source_dir, source_game, native_material_namespace, input_bytes }
        })
        .collect();
    let runner = Jobs { workers: conversion_workers, budget: &jobs_core.budget, sink: &jobs_core.sink, gpu: None, cancel };
    runner
        .run(&jobs)
        .into_iter()
        .map(|result| match result {
            Ok(result) => Ok(result),
            Err(ItemFailure::Cancelled) => Err(PhaseError::Cancelled),
            Err(ItemFailure::Failed(error)) => Err(PhaseError::Internal(format!("synthesize_object_lod: {error}"))),
        })
        .collect()
}

struct ProxyJob<'a> {
    candidate: &'a ProxyCandidate,
    mod_path: &'a Path,
    source_dir: &'a Path,
    source_game: Game,
    native_material_namespace: Option<&'a str>,
    input_bytes: u64,
}

impl AssetJob for ProxyJob<'_> {
    const KIND: JobKind = JobKind::Nif;
    type Out = ProxyGenerationResult;

    fn key(&self) -> JobKey {
        let outputs: Vec<String> = self
            .candidate
            .outputs
            .iter()
            .map(|output| match &output.copy_of {
                Some(copy) => format!("{}={copy}", output.mnam),
                None => output.mnam.clone(),
            })
            .collect();
        let card_lod = self.candidate.replaces_card_lod.as_deref().unwrap_or_default();
        let params = format!(
            "objlod_proxy|{:?}|{}|{}|{}|{}",
            self.source_game,
            self.candidate.source_mnam.to_lowercase(),
            outputs.join("|").to_lowercase(),
            card_lod.to_lowercase(),
            self.native_material_namespace.unwrap_or_default()
        );
        let mut inputs: Vec<[u8; 32]> = proxy_sources(self.candidate)
            .into_iter()
            .flat_map(|source| proxy_source_paths(source, self.mod_path, self.source_dir, self.source_game))
            .map(|path| regen_core::jobs::input_fingerprint(&path))
            .collect();
        if !card_lod.is_empty() {
            inputs.push(regen_core::jobs::input_fingerprint(&mnam_abs_path(self.source_dir, source_mesh_rel(card_lod, self.source_game))));
        }
        JobKey::new(Self::KIND, params.as_bytes(), &inputs)
    }

    fn estimate(&self) -> u64 {
        Self::KIND.estimate(self.input_bytes)
    }

    fn run(&self, cx: &JobCx<'_>) -> Result<ProxyGenerationResult, ItemFailure> {
        Ok(generate_proxy_candidate_assets(
            self.candidate,
            self.mod_path,
            self.source_dir,
            self.source_game,
            self.native_material_namespace,
            cx.sink(),
            cx.by(),
        ))
    }
}

/// The models a candidate's outputs are built from, in output order: the full model, or the shipped levels it copies.
fn proxy_sources(candidate: &ProxyCandidate) -> Vec<&str> {
    let mut sources: Vec<&str> = Vec::new();
    for output in &candidate.outputs {
        let source = output.copy_of.as_deref().unwrap_or(&candidate.source_mnam);
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    sources
}

/// The converted model in the output, then the extracted source (the order the job probes them).
fn proxy_source_paths(source_mnam: &str, mod_path: &Path, source_dir: &Path, source_game: Game) -> [PathBuf; 2] {
    [
        mnam_abs_path_from_mod_root(mod_path, source_mnam),
        mnam_abs_path(source_dir, source_mesh_rel(source_mnam, source_game)),
    ]
}

/// Loads the model a proxy output is built from, with its materials named for lodgen; `None` after a warning.
#[allow(clippy::too_many_arguments)]
fn load_proxy_source(
    candidate: &ProxyCandidate,
    source_mnam: &str,
    mod_path: &Path,
    source_dir: &Path,
    source_game: Game,
    native_material_namespace: Option<&str>,
    far_materials: &mut Vec<FarMaterial>,
    warnings: &mut Vec<String>,
    timing: &mut ProxyGenerationTiming,
) -> Option<(PathBuf, NifFile)> {
    let started = Instant::now();
    let [output_source_path, extracted_source_path] = proxy_source_paths(source_mnam, mod_path, source_dir, source_game);
    timing.source_path_probes += 1;
    let source = if source_vfs::is_file(&output_source_path) {
        Some((output_source_path, false))
    } else {
        timing.source_path_probes += 1;
        source_vfs::is_file(&extracted_source_path)
            .then_some((extracted_source_path, true))
    };
    timing.source_resolution += started.elapsed();
    let Some((source_path, requires_conversion)) = source else {
        warnings.push(format!(
            "{:06X}: source proxy model missing {source_mnam}",
            candidate.form_id & 0x00ff_ffff,
        ));
        return None;
    };

    let started = Instant::now();
    timing.nif_loads += if requires_conversion { 2 } else { 1 };
    let (mut source_nif, conversion_warnings) = match load_proxy_source_nif(
        &source_path,
        requires_conversion,
        source_game,
        mod_path,
        source_dir,
    ) {
        Ok(result) => result,
        Err(err) => {
            timing.nif_probe += started.elapsed();
            warnings.push(format!(
                "{:06X}: source proxy model unreadable {}: {err}",
                candidate.form_id & 0x00ff_ffff,
                source_path.display()
            ));
            return None;
        }
    };
    if let Some((block, reason)) = source_nif.blocks.iter().find_map(|block| {
        nif_core_native::operations::access::index_sensitive_geometry_reason(&source_nif, block)
            .map(|reason| (block.block_id, reason))
    }) {
        timing.nif_probe += started.elapsed();
        warnings.push(format!("{}: skipped LOD proxy, shape {block}: {reason}", source_path.display()));
        return None;
    }
    warnings.extend(conversion_warnings.into_iter().map(|warning| {
        format!(
            "{:06X}: source proxy conversion {}: {warning}",
            candidate.form_id & 0x00ff_ffff,
            source_path.display()
        )
    }));
    // A proxy copied from a stale output or user-mod NIF can still carry them; FO4's BSMeshCombiner
    // dereferences a shape's shader unchecked.
    nif_core_native::convert_file::drop_shaderless_shapes(&mut source_nif);
    if let Some(namespace) = native_material_namespace {
        let materials_db = source_dir.join("materials").join("materialsbeta.cdb");
        far_materials.extend(name_far_starfield_materials(
            &mut source_nif,
            namespace,
            |material| materials_native::cdb_to_bgsm::starfield_material_bakes_lit(&materials_db, material),
            |material| materials_native::cdb_to_bgsm::starfield_material_tints_by_vertex_color(&materials_db, material),
        ));
    }
    timing.nif_probe += started.elapsed();
    Some((source_path, source_nif))
}

fn generate_proxy_candidate_assets(
    candidate: &ProxyCandidate,
    mod_path: &Path,
    source_dir: &Path,
    source_game: Game,
    native_material_namespace: Option<&str>,
    sink: &Sink,
    by: JobRef,
) -> ProxyGenerationResult {
    let mut far_materials = Vec::new();
    let mut warnings = Vec::new();
    let mut timing = ProxyGenerationTiming::default();
    let mut assets_written = 0usize;
    let mut prepared_parent = None;
    let profile = proxy_decimation_profile(&candidate.source_mnam, source_game);
    let mut source: Option<(&str, PathBuf, NifFile)> = None;
    let mut source_geometry = None;
    for output in &candidate.outputs {
        let source_mnam = output.copy_of.as_deref().unwrap_or(&candidate.source_mnam);
        let (_, source_path, source_nif) = match &mut source {
            Some(loaded) if loaded.0 == source_mnam => loaded,
            slot => {
                let Some((path, nif)) = load_proxy_source(
                    candidate,
                    source_mnam,
                    mod_path,
                    source_dir,
                    source_game,
                    native_material_namespace,
                    &mut far_materials,
                    &mut warnings,
                    &mut timing,
                ) else {
                    return ProxyGenerationResult { generated: None, far_materials, assets_written, warnings, timing };
                };
                source_geometry = None;
                slot.insert((source_mnam, path, nif))
            }
        };
        // An animated model's rest pose is not what the game shows idle, so the shipped LOD mesh it would replace stays.
        if output.copy_of.is_none()
            && candidate.replaces_card_lod.is_some()
            && source_nif.blocks.iter().any(|block| block.type_name == "NiControllerManager")
        {
            return ProxyGenerationResult { generated: None, far_materials, assets_written, warnings, timing };
        }
        let started = Instant::now();
        timing.outputs_attempted += 1;
        let mut nif = source_nif.clone();
        if output.copy_of.is_none() {
            let shapes = source_geometry.get_or_insert_with(|| {
                source_nif.blocks.iter().enumerate()
                    .filter_map(|(index, block)| Some((index, extract_inline_geometry(block)?)))
                    .collect::<Vec<_>>()
            });
            if decimate_nif_inline_geometry(&mut nif, shapes, &profile, output.level).is_none() {
                timing.emission += started.elapsed();
                warnings.push(format!(
                    "{:06X}: source proxy model has out-of-range triangle indices {}",
                    candidate.form_id & 0x00ff_ffff,
                    source_path.display()
                ));
                return ProxyGenerationResult {
                    generated: None,
                    far_materials,
                    assets_written,
                    warnings,
                    timing,
                };
            }
            if shapes.is_empty() {
                timing.emission += started.elapsed();
                warnings.push(format!(
                    "{:06X}: no inline geometry for generated LOD proxy {}",
                    candidate.form_id & 0x00ff_ffff,
                    source_path.display()
                ));
                return ProxyGenerationResult {
                    generated: None,
                    far_materials,
                    assets_written,
                    warnings,
                    timing,
                };
            }
        }
        let output_path = mnam_abs_path_from_mod_root(mod_path, &output.mnam);
        if let Some(parent) = output_path.parent() {
            if prepared_parent.as_deref() != Some(parent) {
                timing.directory_preparations += 1;
                prepared_parent = Some(parent.to_path_buf());
            }
        }
        if let Err(err) = put_proxy(sink, by, &output_path, &mut nif) {
            timing.emission += started.elapsed();
            warnings.push(format!(
                "{:06X}: write generated proxy failed {}: {err}",
                candidate.form_id & 0x00ff_ffff,
                output_path.display()
            ));
            return ProxyGenerationResult {
                generated: None,
                far_materials,
                assets_written,
                warnings,
                timing,
            };
        }
        assets_written += 1;
        timing.emission += started.elapsed();
    }

    ProxyGenerationResult {
        generated: Some(GeneratedProxyMnam {
            signature: candidate.signature.clone(),
            form_id: candidate.form_id,
            slots: candidate.slots.clone(),
            set_base_flag: candidate.set_base_flag,
            replaces_card_lod: candidate.replaces_card_lod.is_some(),
        }),
        far_materials,
        assets_written,
        warnings,
        timing,
    }
}

/// Namespace of the BGSMs and textures baked for far models, apart from FO4's own `Materials\Architecture\...`.
const FAR_MATERIAL_NAMESPACE: &str = "LOD\\Generated\\Starfield";

/// A Starfield `.mat` far models use, with the vertex colours of the shapes that name it added up.
#[derive(Debug, Clone, PartialEq)]
struct FarMaterial {
    mat: String,
    color_sum: [f64; 4],
    vertices: u64,
}

/// `Materials\X.mat` by lowercased path, with the mean vertex colour over every far model.
fn far_materials(generated: &[ProxyGenerationResult]) -> std::collections::BTreeMap<String, [f32; 4]> {
    let mut sums: std::collections::BTreeMap<String, ([f64; 4], u64)> = Default::default();
    for material in generated.iter().filter(|result| result.generated.is_some()).flat_map(|result| &result.far_materials) {
        let (sum, vertices) = sums.entry(material.mat.to_ascii_lowercase()).or_default();
        for (total, part) in sum.iter_mut().zip(material.color_sum) {
            *total += part;
        }
        *vertices += material.vertices;
    }
    sums.into_iter()
        .map(|(mat, (sum, vertices))| (mat, sum.map(|total| if vertices == 0 { 1.0 } else { (total / vertices as f64) as f32 })))
        .collect()
}

struct FarMaterialJob<'a> {
    mat: &'a str,
    vertex_color: [f32; 4],
    mod_path: &'a Path,
    source_dir: &'a Path,
}

impl AssetJob for FarMaterialJob<'_> {
    const KIND: JobKind = JobKind::Material;
    type Out = Vec<String>;

    fn key(&self) -> JobKey {
        let database = self.source_dir.join("materials").join("materialsbeta.cdb");
        let databases: Vec<_> =
            materials_native::cdb_to_bgsm::cdb_files(&database).iter().map(|path| regen_core::jobs::input_fingerprint(path)).collect();
        JobKey::new(Self::KIND, format!("objlod_material|{}|{:?}", self.mat, self.vertex_color).as_bytes(), &databases)
    }

    /// One 4K source file at a time, and every layer's maps at the far size.
    fn estimate(&self) -> u64 {
        64 << 20
    }

    fn run(&self, cx: &JobCx<'_>) -> Result<Vec<String>, ItemFailure> {
        use materials_native::sf_mat_bake::{SfMaterial, convert_far, output_material_path};
        let database = self.source_dir.join("materials").join("materialsbeta.cdb");
        let payload = materials_native::cdb_to_bgsm::project_material(&database, self.mat).map_err(ItemFailure::Failed)?;
        let baked = convert_far(&payload, self.source_dir, self.mat, &FAR_MATERIAL_NAMESPACE.replace('\\', "/"), self.vertex_color)
            .map_err(ItemFailure::Failed)?;
        let SfMaterial::Bgsm(bgsm) = baked.material else {
            return Err(ItemFailure::Failed("not a lit material".into()));
        };
        let game = materials_native::convert::Game::Starfield;
        let bgsm = materials_native::convert::downgrade_bgsm(bgsm, self.mat, game, materials_native::convert::Game::Fo4);
        let material = far_material_path(&output_material_path(self.mat, false));
        let files = baked
            .textures
            .iter()
            .map(|texture| (texture.path.clone(), texture.bytes.clone()))
            .chain([(material.replace('\\', "/"), materials_native::bgsm::write(&bgsm))]);
        for (path, bytes) in files {
            let at = crate::phase::nifs::outputs::data_path(cx.sink(), &self.mod_path.join("data").join(&path))
                .ok_or_else(|| ItemFailure::Failed(format!("outside the sink's data root: {path}")))?
                .map_err(|error| ItemFailure::Failed(error.to_string()))?;
            cx.sink().put(&at, &bytes, cx.by()).map_err(|error| ItemFailure::Failed(format!("{path}: {error}")))?;
        }
        Ok(baked.warnings)
    }
}

/// `Materials\X.bgsm` in the far models' namespace.
fn far_material_path(path: &str) -> String {
    format!("Materials\\{FAR_MATERIAL_NAMESPACE}\\{}", strip_prefix_ignore_ascii_case(path, "Materials\\").unwrap_or(path))
}

/// lodgen textures a LOD shape from its BGSM, and a native Starfield `.mat` only F4FS reads drew the LOD flat white, so the
/// proxy names a BGSM this phase bakes from it. A shape whose `.mat` bakes to no BGSM (glass, effects, blanks) leaves the
/// proxy: lodgen drew it as a white mirror and FO4's LOD shader is opaque. Vertex colours stay only on materials they tint;
/// elsewhere they are layer weights, which FO4 would draw as colour. Returns the materials to bake.
fn name_far_starfield_materials(
    nif: &mut NifFile,
    namespace: &str,
    bakes_lit: impl Fn(&str) -> bool,
    tints: impl Fn(&str) -> bool,
) -> Vec<FarMaterial> {
    let native_root = format!("Materials\\{}\\", namespace.trim_matches(['/', '\\']));
    let mut baked: HashMap<usize, FarMaterial> = HashMap::new();
    let mut unbaked = Vec::new();
    for block in &mut nif.blocks {
        let path = match block.get_field("Name") {
            Some(NifValue::String(name)) if block.type_name.ends_with("ShaderProperty") => {
                name.trim_end_matches('\0').replace('/', "\\")
            }
            _ => continue,
        };
        if !path.to_ascii_lowercase().ends_with(".mat") {
            continue;
        }
        let source = match path.get(..native_root.len()) {
            Some(root) if root.eq_ignore_ascii_case(&native_root) => format!("Materials\\{}", &path[native_root.len()..]),
            _ => path,
        };
        if bakes_lit(&source) {
            let bgsm = far_material_path(&materials_native::sf_mat_bake::output_material_path(&source, false));
            block.set_field("Name", NifValue::String(bgsm));
            baked.insert(block.block_id, FarMaterial { mat: source, color_sum: [0.0; 4], vertices: 0 });
        } else {
            unbaked.push(block.block_id);
        }
    }
    for block in &mut nif.blocks {
        let Some(NifValue::Ref(shader)) = block.get_field("Shader Property") else { continue };
        let Some(material) = usize::try_from(*shader).ok().and_then(|shader| baked.get_mut(&shader)) else { continue };
        let Some(NifValue::Array(vertices)) = block.get_field("Vertex Data") else { continue };
        for vertex in vertices {
            let color = match vertex {
                NifValue::Struct(fields) => color4(fields.get("Vertex Colors")),
                _ => None,
            };
            for (sum, channel) in material.color_sum.iter_mut().zip(color.unwrap_or([1.0; 4])) {
                *sum += f64::from(channel);
            }
        }
        material.vertices += vertices.len() as u64;
        if !tints(&material.mat) {
            nif_core_native::skin::pack::strip_vertex_colors(block);
        }
    }
    let shapes: Vec<usize> = nif
        .blocks
        .iter()
        .filter(|block| matches!(block.get_field("Shader Property"), Some(NifValue::Ref(id)) if *id >= 0 && unbaked.contains(&(*id as usize))))
        .map(|block| block.block_id)
        .collect();
    unbaked.extend(shapes);
    nif.remove_blocks(&unbaked);
    baked.into_values().collect()
}

/// Writes one proxy through the sink. Two bases on the same source model name the same proxy: the first in plan order writes it.
fn put_proxy(sink: &Sink, by: JobRef, output_path: &Path, nif: &mut NifFile) -> Result<(), ConversionError> {
    let at = crate::phase::nifs::outputs::data_path(sink, output_path)
        .ok_or_else(|| ConversionError::InvalidData(format!("outside the sink's data root: {}", output_path.display())))?.map_err(ConversionError::external)?;
    nif.normalize_texture_paths();
    let bytes = nif.to_bytes().map_err(ConversionError::external)?;
    match sink.put(&at, &bytes, by) {
        Ok(_) | Err(SinkError::Duplicate { .. }) => Ok(()),
        Err(error) => Err((error.to_string()).into()),
    }
}

fn load_proxy_source_nif(
    source_path: &Path,
    requires_conversion: bool,
    source_game: Game,
    mod_path: &Path,
    source_dir: &Path,
) -> Result<(NifFile, Vec<String>), ConversionError> {
    if !requires_conversion {
        return NifFile::load(source_path.to_path_buf())
            .map(|nif| (nif, Vec::new())).map_err(ConversionError::external);
    }

    let temp_dir = tempfile::Builder::new()
        .prefix("modkit_object_lod_")
        .tempdir().map_err(ConversionError::external)?;
    let converted_path = temp_dir.path().join("source.nif");
    let material_output_dir =
        (source_game == Game::SkyrimSe).then(|| mod_path.join("data").join("Materials"));
    let options = ConvertFileOptions {
        source_material_dir: Some(source_dir.to_path_buf()),
        material_source_overrides: crate::material_source_overrides::material_source_overrides()
            .clone(),
        ..Default::default()
    };
    let report = convert_nif_file(
        source_path,
        &converted_path,
        source_game.as_str(),
        Game::Fo4.as_str(),
        material_output_dir.as_deref(),
        &options,
    ).map_err(ConversionError::external)?;
    if !report.errors.is_empty() {
        return Err((report.errors.join("; ")).into());
    }
    if !report.supported || !source_vfs::is_file(&converted_path) {
        return Err(ConversionError::InvalidData("source-to-FO4 NIF conversion produced no output".to_string()));
    }
    let mut nif = NifFile::load(converted_path).map_err(ConversionError::external)?;
    // The proxy names the textures the run ships: FNV/FO3 textures live under the run's asset root.
    if let Some(root) = source_game.legacy_asset_root() {
        crate::phase::gamebryo_nifs::root_nif_textures(&mut nif, root);
    }
    Ok((nif, report.warnings))
}

fn proxy_decimation_profile(source_mnam: &str, source_game: Game) -> ProxyDecimationProfile {
    match (decimates_own_lod(source_game), is_structure_proxy_model_path(source_mesh_rel(source_mnam, source_game))) {
        (true, true) => OWN_STRUCTURE_LOD_DECIMATION_PROFILE,
        (true, false) => OWN_LOD_DECIMATION_PROFILE,
        (false, true) => STRUCTURE_PROXY_DECIMATION_PROFILE,
        (false, false) => DEFAULT_PROXY_DECIMATION_PROFILE,
    }
}

fn is_structure_proxy_model_path(source_mnam: &str) -> bool {
    let model = normalize_proxy_model_path(source_mnam);
    if model.starts_with("landscape/trees/")
        || model.starts_with("landscape/plants/")
        || model.starts_with("landscape/grass/")
        || model.starts_with("landscape/rocks/")
        || model.starts_with("flora/")
    {
        return false;
    }

    model.starts_with("architecture/")
        || model.starts_with("dungeons/")
        || model.starts_with("interiors/")
        || model.starts_with("workshop/")
        || model.contains("/architecture/")
}

fn normalize_proxy_model_path(source_mnam: &str) -> String {
    let mut model = source_mnam
        .trim()
        .trim_end_matches('\0')
        .trim()
        .trim_start_matches(['\\', '/'])
        .replace('\\', "/")
        .to_ascii_lowercase();
    if let Some(stripped) = model.strip_prefix("meshes/") {
        model = stripped.to_string();
    }
    if let Some(stripped) = model.strip_prefix("fo76/") {
        model = stripped.to_string();
    }
    model
}

fn decimate_nif_inline_geometry(
    nif: &mut NifFile,
    shapes: &[(usize, InlineGeometry)],
    profile: &ProxyDecimationProfile,
    level: usize,
) -> Option<()> {
    for (index, geometry) in shapes {
        let before = geometry.triangles.len();
        let simplified = simplify_indices(
            geometry,
            profile.ratios[level],
            profile.max_triangles_per_shape[level],
            profile.target_errors[level],
            profile.lock_border[level],
            profile.allow_sloppy[level],
        )?;
        if simplified.len() >= 3 && simplified.len() < before.saturating_mul(3) {
            rewrite_inline_geometry(&mut nif.blocks[*index], &simplified, before);
        }
    }
    Some(())
}

fn is_inline_geometry_block(block: &NifBlock) -> bool {
    matches!(
        block.type_name.as_str(),
        "BSTriShape" | "BSDynamicTriShape" | "BSSubIndexTriShape"
    ) && matches!(block.get_field("Vertex Data"), Some(NifValue::Array(a)) if !a.is_empty())
        && matches!(block.get_field("Triangles"), Some(NifValue::Array(a)) if !a.is_empty())
}

struct InlineGeometry {
    positions: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    attributes: Vec<f32>,
    weights: Vec<f32>,
}

fn extract_inline_geometry(block: &NifBlock) -> Option<InlineGeometry> {
    if !is_inline_geometry_block(block) {
        return None;
    }
    let vertex_data = match block.get_field("Vertex Data")? {
        NifValue::Array(items) => items,
        _ => return None,
    };
    let mut positions = Vec::with_capacity(vertex_data.len());
    let mut uvcoords = Vec::new();
    let mut normals = Vec::new();
    let mut vertex_colors = Vec::new();
    for value in vertex_data {
        let NifValue::Struct(fields) = value else {
            return None;
        };
        positions.push(vec3(fields.get("Vertex"))?);
        if let Some(uv) = uv2(fields.get("UV")) {
            uvcoords.push(uv);
        }
        if let Some(normal) = vec3(fields.get("Normal")) {
            normals.push(normal);
        }
        if let Some(color) = color4(fields.get("Vertex Colors"))
            .or_else(|| color4(fields.get("Vertex Color")))
            .or_else(|| color4(fields.get("Color")))
        {
            vertex_colors.push(color);
        }
    }
    let triangles = read_triangles(block.get_field("Triangles"));
    if positions.len() < 4 || triangles.is_empty() {
        return None;
    }
    let (attributes, weights) = vertex_attributes(positions.len(), &uvcoords, &normals, &vertex_colors);
    Some(InlineGeometry { positions, triangles, attributes, weights })
}

fn simplify_indices(
    geometry: &InlineGeometry,
    ratio: f32,
    max_triangles_per_shape: usize,
    target_error: f32,
    lock_border: bool,
    allow_sloppy: bool,
) -> Option<std::borrow::Cow<'_, [u32]>> {
    let indices = geometry.triangles.as_flattened();
    if indices
        .iter()
        .any(|&index| index as usize >= geometry.positions.len())
    {
        return None;
    }
    if ratio <= 0.0 || ratio >= 1.0 || indices.len() < 12 {
        return Some(indices.into());
    }
    let target_triangles = (((geometry.triangles.len() as f32) * ratio).ceil() as usize)
        .min(max_triangles_per_shape)
        .max(4);
    let target_indices = target_triangles.saturating_mul(3);
    if target_indices >= indices.len() {
        return Some(indices.into());
    }

    let adapter = meshopt::VertexDataAdapter::new(
        meshopt::typed_to_bytes(&geometry.positions),
        mem::size_of::<[f32; 3]>(),
        0,
    )
    .expect("inline proxy positions are tightly packed [f32; 3]");
    let locks = vec![false; geometry.positions.len()];
    let attribute_count = geometry.weights.len();
    let mut result_error = 0.0f32;
    let mut options = meshopt::SimplifyOptions::None;
    options.set(meshopt::SimplifyOptions::LockBorder, lock_border);
    // Small loose parts otherwise block the target and force the sloppy mode, which tears the outline.
    options.set(meshopt::SimplifyOptions::Prune, allow_sloppy);
    let simplified = if attribute_count > 0 {
        meshopt::simplify_with_attributes_and_locks(
            indices,
            &adapter,
            &geometry.attributes,
            &geometry.weights,
            attribute_count * mem::size_of::<f32>(),
            &locks,
            target_indices,
            target_error,
            options,
            Some(&mut result_error),
        )
    } else {
        meshopt::simplify_with_locks(
            indices,
            &adapter,
            &locks,
            target_indices,
            target_error,
            options,
            Some(&mut result_error),
        )
    };
    let mut out: std::borrow::Cow<'_, [u32]> = if simplified.len() >= 3 && simplified.len() < indices.len() {
        simplified.into()
    } else {
        indices.into()
    };
    if allow_sloppy && out.len() > target_indices {
        let sloppy = meshopt::simplify_sloppy(
            &out,
            &adapter,
            target_indices.min(out.len()),
            target_error,
            Some(&mut result_error),
        );
        if sloppy.len() >= 3 && sloppy.len() < out.len() {
            out = sloppy.into();
        }
    }
    Some(out)
}

fn vertex_attributes(
    vertex_count: usize, uvcoords: &[[f32; 2]], normals: &[[f32; 3]], vertex_colors: &[[f32; 4]],
) -> (Vec<f32>, Vec<f32>) {
    let has_uv = uvcoords.len() == vertex_count;
    let has_normals = normals.len() == vertex_count;
    let has_colors = vertex_colors.len() == vertex_count;
    let mut attribute_count = 0usize;
    if has_uv {
        attribute_count += 2;
    }
    if has_normals {
        attribute_count += 3;
    }
    if has_colors {
        attribute_count += 4;
    }
    if attribute_count == 0 {
        return (Vec::new(), Vec::new());
    }

    let mut attributes = Vec::with_capacity(vertex_count * attribute_count);
    for i in 0..vertex_count {
        if has_uv {
            attributes.extend_from_slice(&uvcoords[i]);
        }
        if has_normals {
            attributes.extend_from_slice(&normals[i]);
        }
        if has_colors {
            attributes.extend_from_slice(&vertex_colors[i]);
        }
    }

    let mut weights = Vec::with_capacity(attribute_count);
    if has_uv {
        weights.extend_from_slice(&[1.0, 1.0]);
    }
    if has_normals {
        weights.extend_from_slice(&[0.25, 0.25, 0.25]);
    }
    if has_colors {
        weights.extend_from_slice(&[0.10, 0.10, 0.10, 0.10]);
    }
    (attributes, weights)
}

fn rewrite_inline_geometry(block: &mut NifBlock, indices: &[u32], original_triangles: usize) {
    let original_vertices = match block.get_field("Vertex Data") {
        Some(NifValue::Array(items)) => items,
        _ => return,
    };
    let vertex_count = original_vertices.len() as u32;
    let mut old_to_new: HashMap<u32, u32> = HashMap::new();
    let mut new_vertices = Vec::new();
    let mut new_triangles = Vec::new();

    for chunk in indices.chunks_exact(3) {
        let tri = [chunk[0], chunk[1], chunk[2]];
        if tri[0] >= vertex_count
            || tri[1] >= vertex_count
            || tri[2] >= vertex_count
            || tri[0] == tri[1]
            || tri[1] == tri[2]
            || tri[0] == tri[2]
        {
            continue;
        }
        let mut remapped = [0u32; 3];
        for (i, old) in tri.into_iter().enumerate() {
            let new = if let Some(new) = old_to_new.get(&old) {
                *new
            } else {
                let new = new_vertices.len() as u32;
                old_to_new.insert(old, new);
                new_vertices.push(original_vertices[old as usize].clone());
                new
            };
            remapped[i] = new;
        }
        new_triangles.push(triangle_value(remapped));
    }

    if new_triangles.is_empty() || new_triangles.len() >= original_triangles {
        return;
    }

    let vertex_count = new_vertices.len();
    let triangle_count = new_triangles.len();
    let data_size = inline_data_size(block, vertex_count, triangle_count);
    update_inline_bounds(block, &new_vertices);
    block.set_field("Vertex Data", NifValue::Array(new_vertices));
    block.set_field("Num Vertices", NifValue::UInt(vertex_count as u64));
    block.set_field("Triangles", NifValue::Array(new_triangles));
    block.set_field("Num Triangles", NifValue::UInt(triangle_count as u64));
    block.set_field("Data Size", NifValue::UInt(data_size as u64));
}

fn inline_data_size(block: &NifBlock, vertices: usize, triangles: usize) -> usize {
    let stride = block
        .get_field("Vertex Desc")
        .map(NifValue::as_i64)
        .unwrap_or(0)
        & 0xF;
    (stride.max(0) as usize)
        .saturating_mul(vertices)
        .saturating_mul(4)
        .saturating_add(triangles.saturating_mul(6))
}

fn update_inline_bounds(block: &mut NifBlock, vertices: &[NifValue]) {
    let mut points = Vec::new();
    for vertex in vertices {
        let NifValue::Struct(fields) = vertex else {
            continue;
        };
        if let Some(v) = vec3(fields.get("Vertex")) {
            points.push(v);
        }
    }
    if points.is_empty() || block.get_field("Bounding Sphere").is_none() {
        return;
    }
    let center = bbox_center(&points);
    let radius = points
        .iter()
        .map(|p| distance(*p, center))
        .fold(0.0f32, f32::max);
    let mut sphere = IndexMap::new();
    sphere.insert("Center".to_string(), NifValue::Vec3(center));
    sphere.insert("Radius".to_string(), NifValue::Float(radius as f64));
    block.set_field("Bounding Sphere", NifValue::Struct(sphere));
}

fn bbox_center(points: &[[f32; 3]]) -> [f32; 3] {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for p in points {
        for i in 0..3 {
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ]
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[cfg(test)]
fn count_inline_triangles(block: &NifBlock) -> usize {
    read_triangles(block.get_field("Triangles")).len()
}

fn read_triangles(v: Option<&NifValue>) -> Vec<[u32; 3]> {
    match v {
        Some(NifValue::Array(items)) => items
            .iter()
            .filter_map(|t| match t {
                NifValue::Struct(f) => Some([
                    val_u64(f.get("v1"))? as u32,
                    val_u64(f.get("v2"))? as u32,
                    val_u64(f.get("v3"))? as u32,
                ]),
                NifValue::Array(a) if a.len() == 3 => Some([
                    val_u64(Some(&a[0]))? as u32,
                    val_u64(Some(&a[1]))? as u32,
                    val_u64(Some(&a[2]))? as u32,
                ]),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn triangle_value(triangle: [u32; 3]) -> NifValue {
    let mut fields = IndexMap::new();
    fields.insert("v1".to_string(), NifValue::UInt(triangle[0] as u64));
    fields.insert("v2".to_string(), NifValue::UInt(triangle[1] as u64));
    fields.insert("v3".to_string(), NifValue::UInt(triangle[2] as u64));
    NifValue::Struct(fields)
}

/// True iff `<source_dir>/meshes/<source_rel>` is a file, joined like `lod_assets` so the MNAM-written set matches the shipped-mesh set.
fn lod_source_exists(source_dir: &Path, source_rel: &str) -> bool {
    source_vfs::is_file(&lod_abs_path(source_dir, source_rel))
}

/// Writes the 1040-byte MNAM (4 x 260, unused slots zero-filled), replacing an existing MNAM or appending one (FO4 places
/// MNAM last in STAT). Callers must first check the signature is in `FO4_DIRECT_MNAM_BASE_SIGS`.
fn write_mnam(record: &mut ParsedRecord, slots: &[Option<String>; 4]) {
    let mut mnam = vec![0u8; MNAM_SLOT * 4];
    for (level, slot) in slots.iter().enumerate() {
        if let Some(path) = slot {
            let bytes = path.as_bytes();
            let len = bytes.len().min(MNAM_SLOT - 1); // keep a null terminator
            let off = level * MNAM_SLOT;
            mnam[off..off + len].copy_from_slice(&bytes[..len]);
        }
    }
    let data = Bytes::from(mnam);
    if let Some(existing) = record
        .subrecords
        .iter_mut()
        .find(|s| s.signature.as_str() == "MNAM")
    {
        existing.data = data;
    } else {
        record.subrecords.push(ParsedSubrecord {
            signature: SmolStr::new("MNAM"),
            data,
            semantic_type: None,
        });
    }
}

fn read_zstring(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

fn parse_conversion_workers(p: &JsonValue, fallback: Option<usize>) -> Option<usize> {
    p.get("conversion_workers")
        .and_then(|v| v.as_u64())
        .and_then(|workers| usize::try_from(workers).ok())
        .filter(|workers| *workers > 0)
        .or_else(|| fallback.filter(|workers| *workers > 0))
}

fn val_u64(v: Option<&NifValue>) -> Option<u64> {
    match v? {
        NifValue::UInt(u) => Some(*u),
        NifValue::Int(i) if *i >= 0 => Some(*i as u64),
        NifValue::Float(f) if *f >= 0.0 => Some(*f as u64),
        NifValue::Ref(r) if *r >= 0 => Some(*r as u64),
        _ => None,
    }
}

fn val_f32(v: Option<&NifValue>) -> Option<f32> {
    match v? {
        NifValue::Float(f) => Some(*f as f32),
        NifValue::Int(i) => Some(*i as f32),
        NifValue::UInt(u) => Some(*u as f32),
        _ => None,
    }
}

fn vec3(v: Option<&NifValue>) -> Option<[f32; 3]> {
    match v? {
        NifValue::Vec3(v) => Some(*v),
        NifValue::Struct(fields) => Some([
            val_f32(fields.get("x")).unwrap_or(0.0),
            val_f32(fields.get("y")).unwrap_or(0.0),
            val_f32(fields.get("z")).unwrap_or(0.0),
        ]),
        _ => None,
    }
}

fn uv2(v: Option<&NifValue>) -> Option<[f32; 2]> {
    match v? {
        NifValue::Struct(fields) => Some([
            val_f32(fields.get("u")).unwrap_or(0.0),
            val_f32(fields.get("v")).unwrap_or(0.0),
        ]),
        NifValue::Array(items) if items.len() >= 2 => Some([
            val_f32(Some(&items[0])).unwrap_or(0.0),
            val_f32(Some(&items[1])).unwrap_or(0.0),
        ]),
        _ => None,
    }
}

fn color4(v: Option<&NifValue>) -> Option<[f32; 4]> {
    match v? {
        NifValue::Color4(c) | NifValue::Vec4(c) => Some(*c),
        // Colours read from a file are bytes.
        NifValue::Struct(fields) => Some(["r", "g", "b", "a"].map(|channel| match fields.get(channel) {
            Some(NifValue::UInt(byte)) => *byte as f32 / 255.0,
            other => val_f32(other).unwrap_or(1.0),
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_sink(mod_root: &Path) -> Sink {
        Sink::loose(mod_root.join("data"))
    }

    fn test_by() -> JobRef {
        JobRef { kind: JobKind::Nif, key: JobKey::new(JobKind::Nif, b"test", &[]) }
    }

    use esp_authoring_core::plugin_runtime::{
        plugin_handle_close_native, plugin_handle_new_native, plugin_handle_store_ref,
    };

    use crate::run::{RunConfig, RunParams, create_run};
    use crate::game::Game;

    fn stat_record(form_id: u32, modl: &str) -> ParsedRecord {
        base_record("STAT", form_id, modl, 0)
    }

    fn stat_record_with_flags(form_id: u32, modl: &str, flags: u32) -> ParsedRecord {
        base_record("STAT", form_id, modl, flags)
    }

    fn tree_record(form_id: u32, modl: &str) -> ParsedRecord {
        base_record("TREE", form_id, modl, 0)
    }

    fn base_record(signature: &str, form_id: u32, modl: &str, flags: u32) -> ParsedRecord {
        let mut model = modl.as_bytes().to_vec();
        model.push(0);
        ParsedRecord {
            signature: SmolStr::new(signature),
            form_id,
            flags,
            version_control: 0,
            form_version: None,
            version2: None,
            subrecords: vec![ParsedSubrecord {
                signature: SmolStr::new("MODL"),
                data: Bytes::from(model),
                semantic_type: None,
            }],
            raw_payload: None,
            parse_error: None,
        }
    }

    fn xalg_subrecord(flags: u64) -> ParsedSubrecord {
        ParsedSubrecord {
            signature: SmolStr::new("XALG"),
            data: Bytes::from(flags.to_le_bytes().to_vec()),
            semantic_type: None,
        }
    }

    fn name_subrecord(form_id: u32) -> ParsedSubrecord {
        ParsedSubrecord {
            signature: SmolStr::new("NAME"),
            data: Bytes::from(form_id.to_le_bytes().to_vec()),
            semantic_type: None,
        }
    }

    fn xlkr_subrecord(keyword_form_id: u32, linked_ref_form_id: u32) -> ParsedSubrecord {
        let mut data = Vec::with_capacity(8);
        data.extend_from_slice(&keyword_form_id.to_le_bytes());
        data.extend_from_slice(&linked_ref_form_id.to_le_bytes());
        ParsedSubrecord {
            signature: SmolStr::new("XLKR"),
            data: Bytes::from(data),
            semantic_type: None,
        }
    }

    fn refr_record(form_id: u32, base_form_id: u32, xalg_flags: u64) -> ParsedRecord {
        ParsedRecord {
            signature: SmolStr::new("REFR"),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: None,
            version2: None,
            subrecords: vec![xalg_subrecord(xalg_flags), name_subrecord(base_form_id)],
            raw_payload: None,
            parse_error: None,
        }
    }

    #[test]
    fn packed_placed_object_lod_overlay_preserves_name_and_visibility() {
        fn overlay(packed: bool) -> Vec<u8> {
            let handle = plugin_handle_new_native("Out.esm", Some("fo4")).unwrap();
            let window = packed.then(|| esp_authoring_core::plugin_runtime::PackedPlacedWindow::open(handle).unwrap());
            let document = {
                let mut store = plugin_handle_store_ref().lock().unwrap();
                let slot = store.get_mut(&handle).unwrap();
                let base = base_record("ACTI", 0x801, r"Architecture\Foo.nif", 0);
                let mut linked = refr_record(0x802, 0x801, 0);
                linked.subrecords.push(xlkr_subrecord(MULTIREF_LOD_KEYWORD_OBJECT_ID, 0x804));
                linked.subrecords.push(name_subrecord(0x900));
                let mut forbidden = linked.clone();
                forbidden.form_id = 0x803;
                forbidden.subrecords.push(xalg_subrecord(XALG_NEVER_VISIBLE_DISTANT));
                let mut original_lazy = refr_record(0x804, 0x801, 0);
                original_lazy.subrecords.clear();
                original_lazy.raw_payload = Some(Bytes::from_static(b"NAME\x04\x00\x01\x08\x00\x00"));
                let linked = slot.pack_placed_record(linked);
                let forbidden = slot.pack_placed_record(forbidden);
                slot.parsed.root_items = vec![base, linked, forbidden, original_lazy].into_iter().map(ParsedItem::Record).collect();
                build_object_lod_overlay(&slot.parsed.root_items, &[GeneratedProxyMnam {
                    signature: "ACTI".into(), form_id: 0x801,
                    slots: [Some(r"LOD\Foo.nif".into()), None, None, None],
                    set_base_flag: false, replaces_card_lod: false,
                }], &SourceLodHints::default(), "Out.esm", Some(slot)).unwrap()
            };
            assert_eq!(document.entries.len(), 2);
            assert!(document.entries[0].force_visible && !document.entries[1].force_visible);
            drop(window);
            plugin_handle_close_native(handle);
            serde_json::to_vec(&document).unwrap()
        }
        assert_eq!(overlay(false), overlay(true));
    }

    fn write_lod_fixture(root: &Path, rel: &str) {
        let mut path = root.join("meshes");
        for component in rel.split('/') {
            path.push(component);
        }
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"nif").unwrap();
    }

    fn write_full_model_fixture(root: &Path, rel: &str, grid: usize) -> PathBuf {
        write_full_model_fixture_at(mnam_abs_path_from_mod_root(root, rel), grid)
    }

    fn write_source_full_model_fixture(root: &Path, rel: &str, grid: usize, game: &str) -> PathBuf {
        write_full_model_fixture_for_game_at(mnam_abs_path(root, rel), grid, game)
    }

    fn write_full_model_fixture_at(path: PathBuf, grid: usize) -> PathBuf {
        write_full_model_fixture_for_game_at(path, grid, "fo4")
    }

    fn write_full_model_fixture_for_game_at(path: PathBuf, grid: usize, game: &str) -> PathBuf {
        let (vertices, triangles) = grid_geometry(grid);
        write_shape_fixture_at(path, vertices, triangles, game)
    }

    fn write_shape_fixture_at(
        path: PathBuf,
        vertices: Vec<NifValue>,
        triangles: Vec<NifValue>,
        game: &str,
    ) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut nif = NifFile::new(game);
        let texture_set = nif.add_block("BSShaderTextureSet", None);
        let shader_id = nif.add_block("BSLightingShaderProperty", None);
        nif.blocks[shader_id].set_field("Texture Set", NifValue::Ref(texture_set as i32));
        let shape_id = nif.add_block("BSTriShape", None);
        nif.blocks[shape_id].set_field("Shader Property", NifValue::Ref(shader_id as i32));
        nif.blocks[0].set_field("Num Children", NifValue::UInt(1));
        nif.blocks[0].set_field(
            "Children",
            NifValue::Array(vec![NifValue::Ref(shape_id as i32)]),
        );

        {
            let shape = &mut nif.blocks[shape_id];
            shape.set_field("Name", NifValue::String("proxy_source".into()));
            shape.set_field("Skin", NifValue::Ref(-1));
            shape.set_field("Vertex Desc", NifValue::Int(193_514_046_685_700));
            shape.set_field("Num Vertices", NifValue::UInt(vertices.len() as u64));
            shape.set_field("Vertex Data", NifValue::Array(vertices));
            shape.set_field("Num Triangles", NifValue::UInt(triangles.len() as u64));
            shape.set_field("Triangles", NifValue::Array(triangles));
            shape.set_field("Data Size", NifValue::UInt(0));
        }
        nif.save(Some(path.clone()))
            .unwrap_or_else(|err| panic!("write test NIF {}: {err}", path.display()));
        path
    }

    fn crossed_card_geometry(width: f32, height: f32) -> (Vec<NifValue>, Vec<NifValue>) {
        let corners = [
            [-width, 0.0, 0.0],
            [width, 0.0, 0.0],
            [width, 0.0, height],
            [-width, 0.0, height],
            [0.0, -width, 0.0],
            [0.0, width, 0.0],
            [0.0, width, height],
            [0.0, -width, height],
        ];
        let vertices = corners.iter().map(|&p| vertex_struct(p, [0.0, 0.0])).collect();
        let triangles = [[0, 1, 2], [0, 2, 3], [4, 5, 6], [4, 6, 7]].map(triangle_value).to_vec();
        (vertices, triangles)
    }

    fn solid_box_geometry(half: f32, cuts: usize) -> (Vec<NifValue>, Vec<NifValue>) {
        let (mut vertices, mut triangles) = (Vec::new(), Vec::new());
        for (u, v, w) in [(0, 1, 2), (1, 2, 0), (2, 0, 1)] {
            for side in [-half, half] {
                let base = vertices.len() as u32;
                for j in 0..=cuts {
                    for i in 0..=cuts {
                        let mut p = [0.0f32; 3];
                        p[u] = -half + 2.0 * half * i as f32 / cuts as f32;
                        p[v] = -half + 2.0 * half * j as f32 / cuts as f32;
                        p[w] = side;
                        vertices.push(vertex_struct(p, [0.0, 0.0]));
                    }
                }
                let stride = cuts as u32 + 1;
                for j in 0..cuts as u32 {
                    for i in 0..cuts as u32 {
                        let a = base + j * stride + i;
                        triangles.push(triangle_value([a, a + 1, a + stride + 1]));
                        triangles.push(triangle_value([a, a + stride + 1, a + stride]));
                    }
                }
            }
        }
        (vertices, triangles)
    }

    fn fnv_shipped_lod_fixture(lod: (Vec<NifValue>, Vec<NifValue>)) -> (tempfile::TempDir, tempfile::TempDir, ParsedRecord) {
        let source = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let modl = r"Architecture\Monorail\MRTest01.nif";
        write_shape_fixture_at(mnam_abs_path(source.path(), r"Architecture\Monorail\MRTest01_LOD.nif"), lod.0, lod.1, "fo4");
        let (vertices, triangles) = solid_box_geometry(1024.0, 8);
        write_shape_fixture_at(mnam_abs_path_from_mod_root(output.path(), modl), vertices, triangles, "fo4");
        let record = stat_record(0x0001_2345, modl);
        (source, output, record)
    }

    fn run_shipped_lod_flow(source: &Path, output: &Path, record: &mut ParsedRecord) -> Vec<ProxyGenerationResult> {
        let mut pending = Vec::new();
        assert!(synthesize_record(record, output, source, &SourceLodHints::default(), Game::Fnv, &mut pending));
        let sink = test_sink(output);
        pending
            .iter()
            .map(|candidate| generate_proxy_candidate_assets(candidate, output, source, Game::Fnv, None, &sink, test_by()))
            .collect()
    }

    fn apply_shipped_lod_proxies(record: &mut ParsedRecord, results: Vec<ProxyGenerationResult>) -> [Option<String>; 4] {
        let generated: Vec<GeneratedProxyMnam> = results.into_iter().filter_map(|result| result.generated).collect();
        let mut items = [ParsedItem::Record(record.clone())];
        apply_generated_proxy_mnams(&mut items, &generated);
        let ParsedItem::Record(updated) = &items[0] else { panic!("record") };
        *record = updated.clone();
        raw_mnam_slots(&record.subrecords.iter().find(|s| s.signature.as_str() == "MNAM").unwrap().data)
    }

    #[test]
    fn fnv_planar_card_lod_is_replaced_by_decimated_full_model() {
        let (source, output, mut record) = fnv_shipped_lod_fixture(crossed_card_geometry(1024.0, 600.0));
        let results = run_shipped_lod_flow(source.path(), output.path(), &mut record);
        let slots = apply_shipped_lod_proxies(&mut record, results);
        let lod0 = slots[0].as_deref().unwrap();
        assert!(lod0.contains(r"LOD\Generated"), "{lod0}");
        let proxy = NifFile::load(mnam_abs_path_from_mod_root(output.path(), lod0)).unwrap();
        let triangles = count_inline_triangles(proxy.blocks.iter().find(|b| b.type_name == "BSTriShape").unwrap());
        assert!(triangles > 4 && triangles < 768, "{triangles}");
    }

    #[test]
    fn fnv_shipped_lod_stays_when_the_full_model_cannot_be_decimated() {
        let (source, output, mut record) = fnv_shipped_lod_fixture(solid_box_geometry(1024.0, 4));
        std::fs::remove_file(mnam_abs_path_from_mod_root(output.path(), r"Architecture\Monorail\MRTest01.nif")).unwrap();
        let results = run_shipped_lod_flow(source.path(), output.path(), &mut record);
        let slots = apply_shipped_lod_proxies(&mut record, results);
        assert!(slots[0].as_deref().unwrap().ends_with("_LOD.nif"));
    }

    #[test]
    fn rooted_legacy_models_find_their_source_lod_and_proxy_under_the_game() {
        for (game, root, prefix) in [(Game::Fnv, "fnv", r"LOD\Generated\FNV\STAT\"), (Game::Fo3, "fo3", r"LOD\Generated\FO3\STAT\")] {
            let source = tempfile::tempdir().unwrap();
            let output = tempfile::tempdir().unwrap();
            let modl = format!(r"{root}\Architecture\Monorail\MRTest01.nif");
            // The source keeps the unrooted layout; the converted model ships under the root.
            let (vertices, triangles) = crossed_card_geometry(1024.0, 600.0);
            write_shape_fixture_at(mnam_abs_path(source.path(), r"Architecture\Monorail\MRTest01_LOD.nif"), vertices, triangles, "fo4");
            let (vertices, triangles) = solid_box_geometry(1024.0, 8);
            write_shape_fixture_at(mnam_abs_path_from_mod_root(output.path(), &modl), vertices, triangles, "fo4");
            let mut record = stat_record(0x0001_2345, &modl);
            let mut pending = Vec::new();
            assert!(synthesize_record(&mut record, output.path(), source.path(), &SourceLodHints::default(), game, &mut pending), "{game:?}");
            let shipped = raw_mnam_slots(&record.subrecords.iter().find(|s| s.signature.as_str() == "MNAM").unwrap().data);
            assert_eq!(shipped[0].as_deref(), Some(format!(r"{root}\Architecture\Monorail\MRTest01_LOD.nif").as_str()), "{game:?}");
            assert_eq!(pending.len(), 1, "{game:?}");
            assert!(pending[0].outputs.iter().all(|output| output.mnam.starts_with(prefix)), "{game:?}: {:?}", pending[0].outputs);
            let [_, extracted] = proxy_source_paths(&pending[0].source_mnam, output.path(), source.path(), game);
            assert_eq!(extracted, mnam_abs_path(source.path(), r"Architecture\Monorail\MRTest01.nif"), "{game:?}");
        }
    }

    #[test]
    fn generated_proxies_drop_shaderless_shapes() {
        let tmp = tempfile::tempdir().unwrap();
        let model = r"Architecture\Strip\NV_StripWall-L02.nif";
        let path = mnam_abs_path_from_mod_root(tmp.path(), model);
        write_full_model_fixture_at(path.clone(), 8);
        let mut nif = NifFile::load(path.clone()).unwrap();
        let (vertices, triangles) = grid_geometry(8);
        let shaderless = nif.add_block("BSTriShape", None);
        for (field, value) in [
            ("Name", NifValue::String("c_IBeam18:0".into())),
            ("Shader Property", NifValue::Ref(-1)),
            ("Vertex Desc", NifValue::Int(193_514_046_685_700)),
            ("Num Vertices", NifValue::UInt(vertices.len() as u64)),
            ("Vertex Data", NifValue::Array(vertices)),
            ("Num Triangles", NifValue::UInt(triangles.len() as u64)),
            ("Triangles", NifValue::Array(triangles)),
        ] {
            nif.blocks[shaderless].set_field(field, value);
        }
        nif.blocks[0].set_field("Num Children", NifValue::UInt(2));
        let mut children = match nif.blocks[0].get_field("Children") {
            Some(NifValue::Array(children)) => children.clone(),
            other => panic!("root children {other:?}"),
        };
        children.push(NifValue::Ref(shaderless as i32));
        nif.blocks[0].set_field("Children", NifValue::Array(children));
        nif.save(Some(path)).unwrap();

        let record = stat_record(0x0016_30DA, model);
        let candidate = generated_proxy_candidate_with_prefix(&record, model, true, FNV_GENERATED_PROXY_PREFIX).unwrap();
        let result = generate_proxy_candidate_assets(&candidate, tmp.path(), tmp.path(), Game::Fnv, None, &test_sink(tmp.path()), test_by());
        assert_eq!(result.assets_written, 4, "{result:?}");
        for output in &candidate.outputs {
            let proxy = NifFile::load(mnam_abs_path_from_mod_root(tmp.path(), &output.mnam)).unwrap();
            let shaders: Vec<_> = proxy
                .blocks
                .iter()
                .filter(|block| block.type_name == "BSTriShape")
                .map(|block| block.get_field("Shader Property").cloned())
                .collect();
            assert_eq!(shaders.len(), 1, "{}: {shaders:?}", output.mnam);
            assert!(matches!(shaders[0], Some(NifValue::Ref(id)) if id >= 0), "{}: {shaders:?}", output.mnam);
        }
    }

    #[test]
    fn animated_full_model_keeps_its_shipped_lod() {
        let tmp = tempfile::tempdir().unwrap();
        let model = r"fnv\Architecture\Repcon\RepBay.nif";
        let path = write_full_model_fixture(tmp.path(), model, 8);
        let mut nif = NifFile::load(path.clone()).unwrap();
        nif.add_block("NiControllerManager", None);
        nif.save(Some(path)).unwrap();

        let record = stat_record(0x000E_2890, model);
        let mut candidate = generated_proxy_candidate_with_prefix(&record, model, true, FNV_GENERATED_PROXY_PREFIX).unwrap();
        let unshipped = generate_proxy_candidate_assets(&candidate, tmp.path(), tmp.path(), Game::Fnv, None, &test_sink(tmp.path()), test_by());
        assert_eq!(unshipped.assets_written, 4, "no shipped LOD: the animated model is still decimated {unshipped:?}");

        let tmp_shipped = tempfile::tempdir().unwrap();
        let path = write_full_model_fixture(tmp_shipped.path(), model, 8);
        let mut nif = NifFile::load(path.clone()).unwrap();
        nif.add_block("NiControllerManager", None);
        nif.save(Some(path)).unwrap();
        candidate.replaces_card_lod = Some(r"fnv\Architecture\Repcon\RepBay_lod.nif".into());
        let result = generate_proxy_candidate_assets(&candidate, tmp_shipped.path(), tmp_shipped.path(), Game::Fnv, None, &test_sink(tmp_shipped.path()), test_by());
        assert!(result.generated.is_none(), "{result:?}");
        assert_eq!(result.assets_written, 0, "{result:?}");
    }

    #[test]
    fn own_lod_levels_shrink_and_match_levels_generated_individually() {
        let run = |levels_per_job| {
            let tmp = tempfile::tempdir().unwrap();
            let model = r"Landscape\Rocks\Rock01.nif";
            let (mut vertices, triangles) = grid_geometry(64);
            for (index, vertex) in vertices.iter_mut().enumerate() {
                let (x, y) = ((index % 65) as f32, (index / 65) as f32);
                *vertex = vertex_struct([x, y, 4.0 * (x * 0.4).sin() * (y * 0.3).cos()], [x / 64.0, y / 64.0]);
            }
            write_shape_fixture_at(mnam_abs_path_from_mod_root(tmp.path(), model), vertices, triangles, "fo4");
            let record = stat_record(0x0001_2345, model);
            let candidate = generated_proxy_candidate_with_prefix(&record, model, true, FO76_GENERATED_PROXY_PREFIX).unwrap();
            let sink = test_sink(tmp.path());
            for levels in candidate.outputs.chunks(levels_per_job) {
                let job = ProxyCandidate { outputs: levels.to_vec(), ..candidate.clone() };
                let result = generate_proxy_candidate_assets(&job, tmp.path(), tmp.path(), Game::Fnv, None, &sink, test_by());
                assert_eq!(result.assets_written, levels.len(), "{result:?}");
            }
            candidate
                .outputs
                .iter()
                .map(|output| {
                    let path = mnam_abs_path_from_mod_root(tmp.path(), &output.mnam);
                    (source_vfs::read(&path).unwrap(), total_inline_triangles(&path))
                })
                .collect::<Vec<_>>()
        };
        let first = run(4);
        assert_eq!(first, run(1));
        let tris: Vec<usize> = first.iter().map(|(_, tris)| *tris).collect();
        assert!(tris[0] < 64 * 64 * 2 && tris.windows(2).all(|pair| pair[1] < pair[0]), "{tris:?}");
        assert!(tris[3] <= OWN_LOD_MAX_TRIANGLES_PER_SHAPE[3], "{tris:?}");
    }

    #[test]
    fn fo3_shipped_lod_opts_in_bases_without_visible_when_distant() {
        let source = tempfile::tempdir().unwrap();
        let modl = r"Architecture\Wasteland\GasStation01.NIF";
        write_mnam_source_file(source.path(), r"Architecture\Wasteland\GasStation01_LOD.nif");
        let hints = collect_source_lod_hints(&[ParsedItem::Record(stat_record(0x0001_57FE, modl))], source.path());
        assert!(hints.has_source);
        for (game, opted_in) in [(Game::Fo3, true), (Game::Fnv, true), (Game::Fo76, false)] {
            let mut record = stat_record(0x0001_57FE, modl);
            let mut pending = Vec::new();
            let changed = synthesize_record(&mut record, source.path(), source.path(), &hints, game, &mut pending);
            assert_eq!(changed, opted_in, "{game:?}");
            assert_eq!(record.flags & FLAG_HAS_DISTANT_LOD != 0, opted_in, "{game:?}");
        }
    }

    #[test]
    fn skyrim_source_mnam_is_preserved_and_recovers_slot_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let lod = r"LOD\Architecture\Whiterun\WRWallGate_LOD.nif";
        write_mnam_source_file(tmp.path(), lod);

        let form_id = 0x0001_2345;
        let mut source = stat_record_with_flags(
            form_id,
            r"Architecture\Whiterun\WRWallGate.nif",
            FLAG_HAS_DISTANT_LOD,
        );
        let expected_slots: [Option<String>; 4] = std::array::from_fn(|_| Some(lod.to_string()));
        write_mnam(&mut source, &expected_slots);
        let source_hints = collect_source_lod_hints(&[ParsedItem::Record(source)], tmp.path());

        let mut target = stat_record(form_id, r"Architecture\Whiterun\WRWallGate.nif");
        let mut pending = Vec::new();
        let changed = synthesize_record(
            &mut target,
            tmp.path(),
            tmp.path(),
            &source_hints,
            Game::SkyrimSe,
            &mut pending,
        );

        assert!(changed);
        // The shipped LOD is only the fallback: the decimated full model replaces it once generated.
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].replaces_card_lod.as_deref(), Some(lod));
        assert!(pending[0].outputs.iter().all(|output| output.mnam.starts_with(r"LOD\Generated\SkyrimSE\STAT\")));
        assert_ne!(target.flags & FLAG_HAS_DISTANT_LOD, 0);
        let mnam = target
            .subrecords
            .iter()
            .find(|subrecord| subrecord.signature.as_str() == "MNAM")
            .expect("target MNAM");
        assert_eq!(raw_mnam_slots(&mnam.data), expected_slots);

        let tmp = tempfile::tempdir().unwrap();
        let lod1 = r"LOD\Landscape\Trees\Chargen\TreeMaplePW03Or_LOD_1.nif";
        let lod2 = r"LOD\Landscape\Trees\Chargen\TreeMaplePW03Or_LOD_2.nif";
        let lod3 = r"LOD\Landscape\Trees\Chargen\TreeMaplePW03Or_LOD_3.nif";
        for path in [lod1, lod2, lod3] {
            write_mnam_source_file(tmp.path(), path);
        }

        let mut data = vec![0u8; MNAM_SLOT * 4];
        write_mnam_test_path(&mut data, 0, lod1);
        write_mnam_test_path(&mut data, MNAM_SLOT, lod1);
        write_mnam_test_path(&mut data, MNAM_SLOT * 2 - 1, lod2);
        write_mnam_test_path(&mut data, MNAM_SLOT * 3 - 1, lod3);

        let slots = slots_from_mnam_bytes(&data, tmp.path()).expect("recovered source MNAM");

        assert_eq!(slots[0].as_deref(), Some(lod1));
        assert_eq!(slots[1].as_deref(), Some(lod1));
        assert_eq!(slots[2].as_deref(), Some(lod2));
        assert_eq!(slots[3].as_deref(), Some(lod3));

        let tmp = tempfile::tempdir().unwrap();
        let hlod = r"LOD\Farmhouse\Farmhouse01_HLOD.nif";
        let lod = r"LOD\Farmhouse\Farmhouse01_LOD.nif";
        for path in [hlod, lod] {
            write_mnam_source_file(tmp.path(), path);
        }

        let mut data = vec![0u8; MNAM_SLOT * 4];
        write_mnam_test_path(&mut data, 0, hlod);
        write_mnam_test_path(&mut data, MNAM_SLOT, hlod);
        write_mnam_test_path(&mut data, MNAM_SLOT * 2 - 1, hlod);
        write_mnam_test_path(&mut data, MNAM_SLOT * 3 - 1, lod);

        let slots = slots_from_mnam_bytes(&data, tmp.path()).expect("recovered source MNAM");

        assert_eq!(slots[0].as_deref(), Some(hlod));
        assert_eq!(slots[1].as_deref(), Some(hlod));
        assert_eq!(slots[2].as_deref(), Some(hlod));
        assert_eq!(slots[3].as_deref(), Some(lod));
    }

    #[test]
    fn generated_proxy_candidate_writes_decimated_assets_and_rejects_bad_indices() {
        let tmp = tempfile::tempdir().unwrap();
        write_full_model_fixture(tmp.path(), r"Architecture\SkiResort\SkiResort.nif", 8);
        let record = stat_record(0x0000_bc2a, r"Architecture\SkiResort\SkiResort.nif");
        let candidate =
            generated_proxy_candidate(&record, r"Architecture\SkiResort\SkiResort.nif", true)
                .expect("candidate");

        let result =
            generate_proxy_candidate_assets(&candidate, tmp.path(), tmp.path(), Game::Fo76, None, &test_sink(tmp.path()), test_by());

        assert_eq!(result.assets_written, 4, "{result:?}");
        assert!(result.generated.is_some(), "{result:?}");
        assert!(result.warnings.is_empty(), "{result:?}");
        assert_eq!(result.timing.source_path_probes, 1);
        assert_eq!(result.timing.nif_loads, 1);
        assert_eq!(result.timing.outputs_attempted, 4);
        assert_eq!(result.timing.directory_preparations, 1);
        for output in &candidate.outputs {
            assert!(mnam_abs_path_from_mod_root(tmp.path(), &output.mnam).is_file());
        }

        let tmp = tempfile::tempdir().unwrap();
        let model = r"Architecture\SkiResort\InvalidTriangles.nif";
        let source = write_full_model_fixture(tmp.path(), model, 2);
        let mut nif = NifFile::load(source).unwrap();
        let shape = nif
            .blocks
            .iter_mut()
            .find(|block| block.type_name == "BSTriShape")
            .unwrap();
        let mut triangles = match shape.get_field("Triangles").unwrap() {
            NifValue::Array(triangles) => triangles.clone(),
            _ => panic!("fixture triangles must be an array"),
        };
        let first = match &mut triangles[0] {
            NifValue::Struct(fields) => fields,
            _ => panic!("fixture triangle must be a struct"),
        };
        first.insert("v1".to_string(), NifValue::UInt(u16::MAX as u64));
        shape.set_field("Triangles", NifValue::Array(triangles));
        nif.save(None).unwrap();

        let record = stat_record(0x0000_bc2a, model);
        let candidate = generated_proxy_candidate(&record, model, true).unwrap();
        let result =
            generate_proxy_candidate_assets(&candidate, tmp.path(), tmp.path(), Game::Fo76, None, &test_sink(tmp.path()), test_by());

        assert_eq!(result.assets_written, 0, "{result:?}");
        assert!(result.generated.is_none(), "{result:?}");
        assert!(
            result
                .warnings
                .iter()
                .any(|warning| warning.contains("out-of-range triangle indices")),
            "{result:?}"
        );

        let tmp = tempfile::tempdir().unwrap();
        let source = write_full_model_fixture(tmp.path(), r"Landscape\Trees\Stump01.nif", 24);
        let record = stat_record(0x0004_0208, r"Landscape\Trees\Stump01.nif");
        let candidate = generated_proxy_candidate(&record, r"Landscape\Trees\Stump01.nif", true)
            .expect("candidate");

        let result =
            generate_proxy_candidate_assets(&candidate, tmp.path(), tmp.path(), Game::Fo76, None, &test_sink(tmp.path()), test_by());

        assert_eq!(result.assets_written, 4, "{result:?}");
        let source_tris = total_inline_triangles(&source);
        let lod0 = total_inline_triangles(&mnam_abs_path_from_mod_root(
            tmp.path(),
            candidate.outputs[0].mnam.as_str(),
        ));
        let lod1 = total_inline_triangles(&mnam_abs_path_from_mod_root(
            tmp.path(),
            candidate.outputs[1].mnam.as_str(),
        ));
        let lod3 = total_inline_triangles(&mnam_abs_path_from_mod_root(
            tmp.path(),
            candidate.outputs[3].mnam.as_str(),
        ));

        assert!(
            lod0 < source_tris,
            "LOD0 should be a proxy, not the source mesh"
        );
        assert!(lod1 < lod0, "LOD1 should be cheaper than LOD0");
        assert!(lod3 < lod1, "LOD3 should be cheaper than LOD1");
        assert!(
            lod3 <= PROXY_MAX_TRIANGLES_PER_SHAPE[3],
            "LOD3 should stay stump/shrub-scale, got {lod3}"
        );
    }

    #[test]
    fn generated_proxy_candidate_falls_back_to_source_model_and_ignores_scol_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        let mod_root = tmp.path().join("mod");
        write_source_full_model_fixture(
            &source_root,
            r"Architecture\SkiResort\SkiResort.nif",
            8,
            "fo76",
        );
        let record = stat_record(0x0000_bc2a, r"Architecture\SkiResort\SkiResort.nif");
        let candidate =
            generated_proxy_candidate(&record, r"Architecture\SkiResort\SkiResort.nif", true)
                .expect("candidate");

        let result =
            generate_proxy_candidate_assets(&candidate, &mod_root, &source_root, Game::Fo76, None, &test_sink(&mod_root), test_by());

        assert_eq!(result.assets_written, 4, "{result:?}");
        assert!(result.generated.is_some(), "{result:?}");
        assert!(result.warnings.is_empty(), "{result:?}");
        for output in &candidate.outputs {
            let output_path = mnam_abs_path_from_mod_root(&mod_root, &output.mnam);
            assert!(output_path.is_file());
            assert_fo4_header(&output_path);
        }

        let record = base_record(
            "SCOL",
            0x0084_274b,
            r"SCOL\SeventySix.esm\CM0084274B.NIF",
            0,
        );

        assert!(
            generated_proxy_candidate(&record, r"SCOL\SeventySix.esm\CM0084274B.NIF", true)
                .is_none()
        );
    }

    #[test]
    fn existing_generated_mnam_regenerates_missing_proxy_assets() {
        let tmp = tempfile::tempdir().unwrap();
        write_full_model_fixture(tmp.path(), r"Architecture\SkiResort\SkiResort.nif", 8);
        let handle_id = plugin_handle_new_native("OutputStaleProxy.esm", Some("fo4"))
            .expect("new target handle");
        {
            let mut record = stat_record(0x0000_bc2a, r"Architecture\SkiResort\SkiResort.nif");
            let slots: [Option<String>; 4] = std::array::from_fn(|level| {
                Some(format!(r"LOD\Generated\FO76\STAT\00BC2A_LOD_{level}.nif"))
            });
            write_mnam(&mut record, &slots);
            record.flags |= FLAG_HAS_DISTANT_LOD;

            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(slot, record);
        }

        let report = run_phase_on(handle_id, tmp.path());

        assert_eq!(report.records_changed, 0);
        assert_eq!(report.assets_written, 4);
        for level in 0..4 {
            let mnam = format!(r"LOD\Generated\FO76\STAT\00BC2A_LOD_{level}.nif");
            assert!(
                mnam_abs_path_from_mod_root(tmp.path(), &mnam).is_file(),
                "missing regenerated proxy {mnam}"
            );
        }

        plugin_handle_close_native(handle_id);
    }

    #[test]
    fn a_tree_with_its_own_distant_model_ships_that_at_every_level() {
        let tmp = tempfile::tempdir().unwrap();
        let (with, without) = (r"OblivionRemastered\models\00000B7D.nif", r"OblivionRemastered\models\00000B7E.nif");
        let distant = mnam_abs_path_from_mod_root(tmp.path(), r"OblivionRemastered\models\00000B7D_lod.nif");
        std::fs::create_dir_all(distant.parent().unwrap()).unwrap();
        std::fs::write(distant, b"nif").unwrap();
        let pending = [with, without].map(|model| generated_proxy_candidate(&tree_record(0xB7D, model), model, true).unwrap());
        let copied = with_built_tree_lods(&pending, tmp.path()).iter().map(|c| c.outputs.iter().filter(|o| o.copy_of.is_some()).count()).collect::<Vec<_>>();
        assert_eq!(copied, [4, 0]);
    }

    #[test]
    fn skyrim_trees_use_sibling_or_flat_lod_or_generate_a_proxy() {
        let tmp = tempfile::tempdir().unwrap();
        let model = r"Architecture\Farmhouse\Farmhouse01.nif";
        let sibling = r"architecture/farmhouse/farmhouse01_lod.nif";
        write_lod_fixture(tmp.path(), sibling);

        let form_id = 0x0000_084a;
        let source = stat_record_with_flags(form_id, model, FLAG_HAS_DISTANT_LOD);
        let source_hints = collect_source_lod_hints(&[ParsedItem::Record(source)], tmp.path());
        let mut target = stat_record(form_id, model);
        let mut pending = Vec::new();

        let changed = synthesize_record(
            &mut target,
            tmp.path(),
            tmp.path(),
            &source_hints,
            Game::SkyrimSe,
            &mut pending,
        );

        assert!(changed);
        assert_eq!(pending.len(), 1, "a STAT's shipped LOD is replaced by the decimated full model");
        let mnam = target
            .subrecords
            .iter()
            .find(|subrecord| subrecord.signature.as_str() == "MNAM")
            .expect("target MNAM");
        assert_eq!(
            raw_mnam_slots(&mnam.data),
            std::array::from_fn(|_| {
                Some(r"Architecture\Farmhouse\Farmhouse01_LOD.nif".to_string())
            })
        );

        let tmp = tempfile::tempdir().unwrap();
        let model = r"Landscape\Trees\TreePineForest01.nif";
        let form_id = 0x0001_3000;
        let source = tree_record(form_id, model);
        let source_hints = collect_source_lod_hints(&[ParsedItem::Record(source)], tmp.path());
        let target = tree_record(form_id, model);
        let mut ready = Vec::new();
        let mut pending = Vec::new();

        collect_virtual_lod_base(
            &target,
            tmp.path(),
            tmp.path(),
            &source_hints,
            &HashSet::new(),
            Game::SkyrimSe,
            &mut ready,
            &mut pending,
        );

        assert!(ready.is_empty());
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].signature, "TREE");
        assert_eq!(pending[0].form_id, form_id);
        assert!(pending[0].set_base_flag);

        let tmp = tempfile::tempdir().unwrap();
        let model = r"Landscape\Trees\TreePineForest01.nif";
        let flat_lod = r"Landscape\Trees\TreePineForest01_LOD_FLAT.nif";
        write_mnam_source_file(tmp.path(), flat_lod);
        let form_id = 0x0001_3000;
        let source = tree_record(form_id, model);
        let source_hints = collect_source_lod_hints(&[ParsedItem::Record(source)], tmp.path());
        let target = tree_record(form_id, model);
        let mut ready = Vec::new();
        let mut pending = Vec::new();

        collect_virtual_lod_base(
            &target,
            tmp.path(),
            tmp.path(),
            &source_hints,
            &HashSet::new(),
            Game::SkyrimSe,
            &mut ready,
            &mut pending,
        );

        assert!(pending.is_empty());
        assert_eq!(ready.len(), 1);
        assert_eq!(
            ready[0].slots,
            std::array::from_fn(|_| Some(flat_lod.to_string()))
        );
    }

    fn write_mnam_source_file(source_dir: &Path, mnam: &str) {
        let path = mnam_abs_path(source_dir, mnam);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"nif").unwrap();
    }

    fn write_mnam_test_path(data: &mut [u8], offset: usize, path: &str) {
        let bytes = path.as_bytes();
        data[offset..offset + bytes.len()].copy_from_slice(bytes);
    }

    fn total_inline_triangles(path: &Path) -> usize {
        let nif = NifFile::load(path.to_path_buf())
            .unwrap_or_else(|err| panic!("load generated NIF {}: {err}", path.display()));
        nif.blocks.iter().map(count_inline_triangles).sum()
    }

    fn assert_fo4_header(path: &Path) {
        let nif = NifFile::load(path.to_path_buf())
            .unwrap_or_else(|err| panic!("load generated NIF {}: {err}", path.display()));
        assert_eq!(nif.header.version, (20, 2, 0, 7), "{}", path.display());
        assert_eq!(nif.header.user_version, 12, "{}", path.display());
        assert_eq!(nif.header.bs_version, 130, "{}", path.display());
    }

    fn grid_geometry(grid: usize) -> (Vec<NifValue>, Vec<NifValue>) {
        let mut vertices = Vec::new();
        for y in 0..=grid {
            for x in 0..=grid {
                let fx = x as f32;
                let fy = y as f32;
                vertices.push(vertex_struct(
                    [fx, fy, 0.0],
                    [fx / grid as f32, fy / grid as f32],
                ));
            }
        }
        let mut triangles = Vec::new();
        let stride = grid + 1;
        for y in 0..grid {
            for x in 0..grid {
                let v0 = (y * stride + x) as u32;
                let v1 = v0 + 1;
                let v2 = v0 + stride as u32;
                let v3 = v2 + 1;
                triangles.push(triangle_value([v0, v1, v3]));
                triangles.push(triangle_value([v0, v3, v2]));
            }
        }
        (vertices, triangles)
    }

    fn vertex_struct(pos: [f32; 3], uv: [f32; 2]) -> NifValue {
        let mut fields = IndexMap::new();
        fields.insert("Vertex".into(), NifValue::Vec3(pos));
        fields.insert("Unused W".into(), NifValue::UInt(0));
        fields.insert("UV".into(), uv_value(uv));
        fields.insert("Normal".into(), NifValue::Vec3([0.0, 0.0, 1.0]));
        fields.insert("Bitangent Y".into(), NifValue::Float(0.0));
        NifValue::Struct(fields)
    }

    fn uv_value(uv: [f32; 2]) -> NifValue {
        let mut fields = IndexMap::new();
        fields.insert("u".into(), NifValue::Float(uv[0] as f64));
        fields.insert("v".into(), NifValue::Float(uv[1] as f64));
        NifValue::Struct(fields)
    }

    fn mnam_and_flags(handle_id: u64, form_id: u32) -> (Option<Vec<u8>>, u32) {
        let store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get(&handle_id).unwrap();
        fn find(items: &[ParsedItem], form_id: u32) -> Option<(Option<Vec<u8>>, u32)> {
            for item in items {
                match item {
                    ParsedItem::Record(r) if r.form_id == form_id => {
                        let mnam = r
                            .subrecords
                            .iter()
                            .find(|s| s.signature.as_str() == "MNAM")
                            .map(|s| s.data.to_vec());
                        return Some((mnam, r.flags));
                    }
                    ParsedItem::Group(g) => {
                        if let Some(found) = find(&g.children, form_id) {
                            return Some(found);
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        find(&slot.parsed.root_items, form_id).unwrap_or((None, 0))
    }

    fn run_phase_on_with_source(
        target_handle_id: u64,
        source_handle_id: u64,
        source_dir: &Path,
    ) -> PhaseReport {
        run_phase_with(target_handle_id, source_handle_id, source_dir, source_dir, serde_json::json!({}))
    }

    fn run_phase_with(
        target_handle_id: u64,
        source_handle_id: u64,
        mod_dir: &Path,
        source_dir: &Path,
        params: JsonValue,
    ) -> PhaseReport {
        run_phase_from(Game::Fo76, target_handle_id, source_handle_id, mod_dir, source_dir, params)
    }

    fn run_phase_from(
        source: Game,
        target_handle_id: u64,
        source_handle_id: u64,
        mod_dir: &Path,
        source_dir: &Path,
        params: JsonValue,
    ) -> PhaseReport {
        let owned = create_run(RunParams {
            source,
            target: Game::Fo4,
            source_handle_id,
            target_handle_id,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esm".into(),
                ..Default::default()
            },
        })
        .unwrap();
        let dispatch = crate::phase::DispatchParams {
            mod_path: mod_dir.to_path_buf(),
            source_extracted_dir: source_dir.to_path_buf(),
            target_extracted_dir: None,
            target_data_dir: None,
            params,
        };
        let report = crate::phase::run_phase(&owned, crate::phase::PhaseId::SynthesizeObjectLod, dispatch).unwrap();
        drop(owned);
        report
    }

    fn run_phase_on(handle_id: u64, source_dir: &Path) -> PhaseReport {
        run_phase_on_with_source(handle_id, 999_999, source_dir)
    }

    #[test]
    fn writes_mnam_and_flag_when_lod_exists() {
        let tmp = tempfile::tempdir().unwrap();
        write_lod_fixture(tmp.path(), "lod/architecture/foo/bar01_lod.nif");

        let handle_id = plugin_handle_new_native("Output.esm", Some("fo4")).expect("new handle");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                slot,
                stat_record(0x0000_0801, "Architecture\\Foo\\Bar01.nif"),
            );
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                slot,
                stat_record(0x0000_0802, "Architecture\\Foo\\Missing01.nif"),
            );
        }

        let report = run_phase_on(handle_id, tmp.path());
        assert_eq!(
            report.records_changed, 1,
            "only the STAT with a _lod changes"
        );

        let (mnam, flags) = mnam_and_flags(handle_id, 0x0000_0801);
        let mnam = mnam.expect("STAT 0x801 should have MNAM");
        assert_eq!(mnam.len(), MNAM_SLOT * 4, "MNAM must be 1040 bytes");
        assert_ne!(flags & FLAG_HAS_DISTANT_LOD, 0, "Has Distant LOD flag set");
        let level0 = read_zstring(&mnam[..MNAM_SLOT]);
        assert_eq!(level0, "LOD\\Architecture\\Foo\\Bar01_LOD.nif");
        for level in 1..4 {
            assert_eq!(
                read_zstring(&mnam[MNAM_SLOT * level..MNAM_SLOT * (level + 1)]),
                "LOD\\Architecture\\Foo\\Bar01_LOD.nif",
                "single _lod fallback should cover every LOD slot"
            );
        }

        let (missing_mnam, missing_flags) = mnam_and_flags(handle_id, 0x0000_0802);
        assert!(missing_mnam.is_none(), "no _lod => no MNAM");
        assert_eq!(missing_flags & FLAG_HAS_DISTANT_LOD, 0);

        plugin_handle_close_native(handle_id);
    }

    #[test]
    fn non_stat_lod_bases_get_no_mnam_and_exact_placed_overlays() {
        let tmp = tempfile::tempdir().unwrap();
        write_lod_fixture(tmp.path(), "lod/architecture/foo/activator_lod.nif");
        write_lod_fixture(tmp.path(), "lod/architecture/foo/movable_lod.nif");

        let handle_id = plugin_handle_new_native("OutputNonStat.esm", Some("fo4")).expect("new");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle_id).unwrap();
            for (signature, form_id, model) in [
                ("ACTI", 0x0000_bbf9, r"Architecture\Foo\Activator.nif"),
                ("MSTT", 0x0000_bbfa, r"Architecture\Foo\Movable.nif"),
            ] {
                esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                    slot,
                    base_record(signature, form_id, model, 0),
                );
            }
        }

        let report = run_phase_on(handle_id, tmp.path());
        assert_eq!(report.records_changed, 0);
        for form_id in [0x0000_bbf9, 0x0000_bbfa] {
            let (mnam, flags) = mnam_and_flags(handle_id, form_id);
            assert!(mnam.is_none(), "ACTI/MSTT must not receive FO4 STAT MNAM");
            assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0);
        }

        plugin_handle_close_native(handle_id);

        let base_form_id = 0x0000_bbf9;
        let reference_form_id = 0x0001_2345;
        let items = vec![
            ParsedItem::Record(base_record(
                "ACTI",
                base_form_id,
                r"Architecture\Foo\Activator.nif",
                0,
            )),
            ParsedItem::Record(refr_record(reference_form_id, base_form_id, 0)),
        ];
        let slots = [
            Some(r"LOD\Architecture\Foo\Activator_LOD.nif".to_string()),
            None,
            None,
            None,
        ];
        let overlay = build_object_lod_overlay(
            &items,
            &[GeneratedProxyMnam {
                signature: "ACTI".to_string(),
                form_id: local_object_id(base_form_id),
                slots: slots.clone(),
                set_base_flag: false,
                replaces_card_lod: false,
            }],
            &SourceLodHints::default(),
            "Output.esm",
            None,
        )
        .expect("object LOD overlay");

        assert_eq!(overlay.entries.len(), 1);
        let entry = &overlay.entries[0];
        assert_eq!(entry.reference_form_id, reference_form_id);
        assert_eq!(entry.placed_base_form_id, base_form_id);
        assert_eq!(entry.component_index, None);
        assert_eq!(entry.component_base_form_id, None);
        assert_eq!(entry.base_signature, "ACTI");
        assert_eq!(entry.lod_models, slots);
        assert!(!entry.force_visible);

        let base_form_id = 0x0000_bbf9;
        let reference_form_id = 0x0001_2345;
        let virtual_base = GeneratedProxyMnam {
            signature: "ACTI".to_string(),
            form_id: local_object_id(base_form_id),
            slots: [
                Some(r"LOD\Architecture\Foo\Activator_LOD.nif".to_string()),
                None,
                None,
                None,
            ],
            set_base_flag: true,
            replaces_card_lod: false,
        };
        let mut deleted_ref = refr_record(reference_form_id, base_form_id, 0);
        deleted_ref.flags = FLAG_DELETED;
        let deleted_reference_overlay = build_object_lod_overlay(
            &[
                ParsedItem::Record(base_record(
                    "ACTI",
                    base_form_id,
                    r"Architecture\Foo\Activator.nif",
                    0,
                )),
                ParsedItem::Record(deleted_ref),
            ],
            std::slice::from_ref(&virtual_base),
            &SourceLodHints::default(),
            "Output.esm",
            None,
        )
        .expect("deleted reference overlay");
        assert!(deleted_reference_overlay.entries.is_empty());

        let deleted_base_overlay = build_object_lod_overlay(
            &[
                ParsedItem::Record(base_record(
                    "ACTI",
                    base_form_id,
                    r"Architecture\Foo\Activator.nif",
                    FLAG_DELETED,
                )),
                ParsedItem::Record(refr_record(reference_form_id, base_form_id, 0)),
            ],
            std::slice::from_ref(&virtual_base),
            &SourceLodHints::default(),
            "Output.esm",
            None,
        )
        .expect("deleted base overlay");
        assert!(deleted_base_overlay.entries.is_empty());
    }

    #[test]
    fn overlay_matches_refs_to_bases_behind_fo4_masters() {
        let base_form_id = 0x0801_306D;
        let reference_form_id = 0x080F_EA8E;
        let slots = [Some(r"Landscape\Trees\TreePineForest01_LOD_FLAT.nif".to_string()), None, None, None];
        let overlay = build_object_lod_overlay(
            &[
                ParsedItem::Record(tree_record(base_form_id, r"Landscape\Trees\TreePineForest01.nif")),
                ParsedItem::Record(refr_record(reference_form_id, base_form_id, 0)),
            ],
            &[GeneratedProxyMnam {
                signature: "TREE".to_string(),
                form_id: local_object_id(base_form_id),
                slots: slots.clone(),
                set_base_flag: true,
                replaces_card_lod: false,
            }],
            &SourceLodHints::default(),
            "Skyrim.esm",
            None,
        )
        .expect("object LOD overlay");
        assert_eq!(overlay.entries.len(), 1);
        assert_eq!(overlay.entries[0].reference_form_id, reference_form_id);
        assert_eq!(overlay.entries[0].placed_base_form_id, base_form_id);
        assert_eq!(overlay.entries[0].lod_models, slots);
    }

    #[test]
    fn scol_overlay_targets_only_live_non_stat_components() {
        let scol_form_id = 0x0000_4000_u32;
        let component_form_id = 0x0000_4001_u32;
        let reference_form_id = 0x0000_5000_u32;
        let mut scol = base_record("SCOL", scol_form_id, r"SCOL\Composite.nif", 0);
        scol.subrecords.push(ParsedSubrecord {
            signature: SmolStr::new("ONAM"),
            data: Bytes::from(component_form_id.to_le_bytes().to_vec()),
            semantic_type: None,
        });
        scol.subrecords.push(ParsedSubrecord {
            signature: SmolStr::new("DATA"),
            data: Bytes::from(vec![0; 28]),
            semantic_type: None,
        });
        let items = vec![
            ParsedItem::Record(scol),
            ParsedItem::Record(base_record(
                "MSTT",
                component_form_id,
                r"Architecture\Foo\Movable.nif",
                0,
            )),
            ParsedItem::Record(refr_record(reference_form_id, scol_form_id, 0)),
        ];
        let overlay = build_object_lod_overlay(
            &items,
            &[GeneratedProxyMnam {
                signature: "MSTT".to_string(),
                form_id: local_object_id(component_form_id),
                slots: [
                    Some(r"LOD\Architecture\Foo\Movable_LOD.nif".to_string()),
                    None,
                    None,
                    None,
                ],
                set_base_flag: true,
                replaces_card_lod: false,
            }],
            &SourceLodHints::default(),
            "Output.esm",
            None,
        )
        .expect("SCOL component overlay");

        assert_eq!(overlay.entries.len(), 1);
        let entry = &overlay.entries[0];
        assert_eq!(entry.reference_form_id, reference_form_id);
        assert_eq!(entry.placed_base_form_id, scol_form_id);
        assert_eq!(entry.component_index, Some(0));
        assert_eq!(entry.component_base_form_id, Some(component_form_id));
        assert_eq!(entry.base_signature, "MSTT");
        assert!(entry.force_visible);

        let scol_form_id = 0x0000_4000_u32;
        let component_form_id = 0x0000_4001_u32;
        let mut scol = base_record("SCOL", scol_form_id, r"SCOL\Composite.nif", 0);
        scol.subrecords.push(ParsedSubrecord {
            signature: SmolStr::new("ONAM"),
            data: Bytes::from(component_form_id.to_le_bytes().to_vec()),
            semantic_type: None,
        });
        scol.subrecords.push(ParsedSubrecord {
            signature: SmolStr::new("DATA"),
            data: Bytes::from(vec![0; 28]),
            semantic_type: None,
        });
        let overlay = build_object_lod_overlay(
            &[
                ParsedItem::Record(scol),
                ParsedItem::Record(base_record(
                    "MSTT",
                    component_form_id,
                    r"Architecture\Foo\Movable.nif",
                    FLAG_DELETED,
                )),
                ParsedItem::Record(refr_record(0x0000_5000, scol_form_id, 0)),
            ],
            &[GeneratedProxyMnam {
                signature: "MSTT".to_string(),
                form_id: local_object_id(component_form_id),
                slots: [
                    Some(r"LOD\Architecture\Foo\Movable_LOD.nif".to_string()),
                    None,
                    None,
                    None,
                ],
                set_base_flag: true,
                replaces_card_lod: false,
            }],
            &SourceLodHints::default(),
            "Output.esm",
            None,
        )
        .expect("deleted SCOL component overlay");
        assert!(overlay.entries.is_empty());
    }

    #[test]
    fn visible_scol_ref_generates_overlay_or_synthesizes_unflagged_components() {
        let temp = tempfile::tempdir().unwrap();
        write_lod_fixture(temp.path(), "lod/architecture/foo/movable_lod.nif");
        let scol_form_id = 0x0000_4000_u32;
        let component_form_id = 0x0000_4001_u32;
        let reference_form_id = 0x0000_5000_u32;
        let mut scol = base_record("SCOL", scol_form_id, r"SCOL\Composite.nif", 0);
        scol.subrecords.push(ParsedSubrecord {
            signature: SmolStr::new("ONAM"),
            data: Bytes::from(component_form_id.to_le_bytes().to_vec()),
            semantic_type: None,
        });
        scol.subrecords.push(ParsedSubrecord {
            signature: SmolStr::new("DATA"),
            data: Bytes::from(vec![0; 28]),
            semantic_type: None,
        });
        let items = vec![
            ParsedItem::Record(scol),
            ParsedItem::Record(base_record(
                "MSTT",
                component_form_id,
                r"Architecture\Foo\Movable.nif",
                0,
            )),
            ParsedItem::Record(refr_record(
                reference_form_id,
                scol_form_id,
                XALG_VISIBLE_DISTANT,
            )),
        ];
        let source_hints = SourceLodHints {
            has_source: true,
            ..Default::default()
        };
        let visible_components = collect_visible_scol_component_ids(&items, &source_hints, None);
        assert_eq!(
            visible_components,
            HashSet::from([local_object_id(component_form_id)])
        );
        let mut virtual_bases = Vec::new();
        let mut pending = Vec::new();
        collect_virtual_lod_bases(
            &items,
            temp.path(),
            temp.path(),
            &source_hints,
            &visible_components,
            Game::Fo76,
            &mut virtual_bases,
            &mut pending,
        );
        assert!(pending.is_empty());
        assert_eq!(virtual_bases.len(), 1);

        let overlay = build_object_lod_overlay(&items, &virtual_bases, &source_hints, "Output.esm", None)
            .expect("visible SCOL component overlay");
        assert_eq!(overlay.entries.len(), 1);
        assert_eq!(overlay.entries[0].component_index, Some(0));
        assert_eq!(
            overlay.entries[0].component_base_form_id,
            Some(component_form_id)
        );
        assert!(overlay.entries[0].force_visible);

        let temp = tempfile::tempdir().unwrap();
        write_lod_fixture(temp.path(), "lod/architecture/foo/static_lod.nif");
        let scol_form_id = 0x0000_4100_u32;
        let component_form_id = 0x0000_4101_u32;
        let mut scol = base_record("SCOL", scol_form_id, r"SCOL\Composite.nif", 0);
        scol.subrecords.push(ParsedSubrecord {
            signature: SmolStr::new("ONAM"),
            data: Bytes::from(component_form_id.to_le_bytes().to_vec()),
            semantic_type: None,
        });
        scol.subrecords.push(ParsedSubrecord {
            signature: SmolStr::new("DATA"),
            data: Bytes::from(vec![0; 28]),
            semantic_type: None,
        });
        let items = vec![
            ParsedItem::Record(scol),
            ParsedItem::Record(refr_record(0x0000_5100, scol_form_id, XALG_VISIBLE_DISTANT)),
        ];
        let source_hints = SourceLodHints {
            has_source: true,
            ..Default::default()
        };
        let visible_components = collect_visible_scol_component_ids(
            &[
                items[0].clone(),
                ParsedItem::Record(stat_record(
                    component_form_id,
                    r"Architecture\Foo\Static.nif",
                )),
                items[1].clone(),
            ],
            &source_hints,
            None,
        );
        let mut component = stat_record(component_form_id, r"Architecture\Foo\Static.nif");
        let mut pending = Vec::new();

        let changed = synthesize_record_with_visible_components(
            &mut component,
            temp.path(),
            temp.path(),
            &source_hints,
            &visible_components,
            Game::Fo76,
            &mut pending,
        );

        assert!(changed);
        assert!(pending.is_empty());
        assert!(record_has_non_empty_mnam(&component));
        assert_eq!(component.flags & FLAG_HAS_DISTANT_LOD, 0);
    }

    #[test]
    fn copies_source_mnam_before_deriving_from_namespaced_modl() {
        let tmp = tempfile::tempdir().unwrap();
        write_lod_fixture(
            tmp.path(),
            "lod/landscape/trees/chargen/treemaplepw01or_lod_1.nif",
        );
        write_lod_fixture(
            tmp.path(),
            "lod/landscape/trees/chargen/treemaplepw01or_lod_2.nif",
        );
        write_lod_fixture(
            tmp.path(),
            "lod/landscape/trees/chargen/treemaplepw01or_lod_3.nif",
        );

        let source_handle_id =
            plugin_handle_new_native("Source.esm", Some("fo76")).expect("new source handle");
        let target_handle_id =
            plugin_handle_new_native("Output3.esm", Some("fo4")).expect("new target handle");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            let mut source = stat_record(
                0x0000_0820,
                "Landscape\\Trees\\Chargen\\TreeMaplePreWar01Orange.nif",
            );
            write_mnam(
                &mut source,
                &[
                    Some(r"LOD\Landscape\Trees\Chargen\TreeMaplePW01Or_LOD_1.nif".to_string()),
                    Some(r"LOD\Landscape\Trees\Chargen\TreeMaplePW01Or_LOD_1.nif".to_string()),
                    Some(r"LOD\Landscape\Trees\Chargen\TreeMaplePW01Or_LOD_2.nif".to_string()),
                    Some(r"LOD\Landscape\Trees\Chargen\TreeMaplePW01Or_LOD_3.nif".to_string()),
                ],
            );
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(source_slot, source);

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                target_slot,
                stat_record(
                    0x0000_0820,
                    "FO76\\Landscape\\Trees\\Chargen\\TreeMaplePreWar01Orange.nif",
                ),
            );
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 1);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0000_0820);
        let mnam = mnam.expect("source MNAM should be copied");
        assert_ne!(flags & FLAG_HAS_DISTANT_LOD, 0);
        assert_eq!(
            read_zstring(&mnam[..MNAM_SLOT]),
            r"LOD\Landscape\Trees\Chargen\TreeMaplePW01Or_LOD_1.nif"
        );
        assert_eq!(
            read_zstring(&mnam[MNAM_SLOT * 3..MNAM_SLOT * 4]),
            r"LOD\Landscape\Trees\Chargen\TreeMaplePW01Or_LOD_3.nif"
        );

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);
    }

    #[test]
    fn source_xalg_visible_distant_uses_full_model_proxy_or_skips_runtime_sky() {
        const XALG_VISIBLE_DISTANT: u64 = 0x0000_0200;

        let tmp = tempfile::tempdir().unwrap();
        write_full_model_fixture(tmp.path(), r"Architecture\SkiResort\SkiResort.nif", 8);
        let source_handle_id =
            plugin_handle_new_native("SourceXalg.esm", Some("fo76")).expect("new source handle");
        let target_handle_id =
            plugin_handle_new_native("OutputXalg.esm", Some("fo4")).expect("new target handle");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            let mut source = stat_record(0x0000_bc2a, r"Architecture\SkiResort\SkiResort.nif");
            source.subrecords.push(xalg_subrecord(XALG_VISIBLE_DISTANT));
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(source_slot, source);

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                target_slot,
                stat_record(0x0000_bc2a, r"Architecture\SkiResort\SkiResort.nif"),
            );
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 1);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0000_bc2a);
        let mnam = mnam.expect("XALG-visible source record should get proxy MNAM");
        assert_ne!(flags & FLAG_HAS_DISTANT_LOD, 0);
        for level in 0..4 {
            let slot = read_zstring(&mnam[MNAM_SLOT * level..MNAM_SLOT * (level + 1)]);
            assert_eq!(
                slot,
                format!(r"LOD\Generated\FO76\STAT\00BC2A_LOD_{level}.nif")
            );
            assert!(
                mnam_abs_path_from_mod_root(tmp.path(), &slot).is_file(),
                "generated proxy should exist for {slot}"
            );
        }

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);

        let tmp = tempfile::tempdir().unwrap();
        write_full_model_fixture(tmp.path(), r"Sky\Cloud_ValleyFog01_circle.nif", 8);
        let source_handle_id =
            plugin_handle_new_native("SourceSkyXalg.esm", Some("fo76")).expect("new source");
        let target_handle_id =
            plugin_handle_new_native("OutputSkyXalg.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            let mut source = stat_record(0x0001_827d, r"Sky\Cloud_ValleyFog01_circle.nif");
            source.subrecords.push(xalg_subrecord(XALG_VISIBLE_DISTANT));
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(source_slot, source);

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                target_slot,
                stat_record(0x0001_827d, r"Sky\Cloud_ValleyFog01_circle.nif"),
            );
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 0);
        assert_eq!(report.assets_written, 0);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0001_827d);
        assert!(mnam.is_none());
        assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0);

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);
    }

    #[test]
    fn compact_placed_payload_preserves_source_lod_hints() {
        let tmp = tempfile::tempdir().unwrap();
        let mut linked = refr_record(0x1001, 0x801, 0);
        linked
            .subrecords
            .push(xlkr_subrecord(MULTIREF_LOD_KEYWORD_OBJECT_ID, 0x2000));
        let records = vec![
            refr_record(0x1000, 0x800, XALG_VISIBLE_DISTANT),
            linked,
            refr_record(0x1002, 0x802, XALG_NEVER_VISIBLE_DISTANT),
        ];
        let eager = records
            .iter()
            .cloned()
            .map(ParsedItem::Record)
            .collect::<Vec<_>>();
        let compact = records
            .into_iter()
            .map(|mut record| {
                let mut payload = Vec::new();
                for subrecord in &record.subrecords {
                    payload.extend_from_slice(subrecord.signature.as_bytes());
                    payload.extend_from_slice(&(subrecord.data.len() as u16).to_le_bytes());
                    payload.extend_from_slice(&subrecord.data);
                }
                record.raw_payload = Some(Bytes::from(payload));
                record.subrecords.clear();
                ParsedItem::Record(record)
            })
            .collect::<Vec<_>>();
        let expected = collect_source_lod_hints(&eager, tmp.path());
        let actual = collect_source_lod_hints(&compact, tmp.path());
        assert_eq!(expected.ref_visible_distant, HashSet::from([0x800, 0x801]));
        assert_eq!(actual.ref_visible_distant, expected.ref_visible_distant);
        assert_eq!(
            actual.ref_visible_reference_ids,
            expected.ref_visible_reference_ids,
        );
    }

    #[test]
    fn projected_source_stream_preserves_lod_hints() {
        use esp_authoring_core::plugin_runtime::{ParsedGroup, plugin_handle_load_lazy_records_no_py, plugin_handle_save_preserving_identity_no_py};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Source.esm");
        let temp = plugin_handle_new_native("Source.esm", Some("fo76")).unwrap();
        let mut layer = base_record("LAYR", 0x804, "", 0);
        layer.subrecords.push(u32_subrecord("LODB", LAYR_LODB_BUILDS_LOD));
        let mut placed = refr_record(0x805, 0x801, 0);
        placed.subrecords.push(u32_subrecord("XLYR", layer.form_id));
        plugin_handle_store_ref().lock().unwrap().get_mut(&temp).unwrap().parsed.root_items = vec![
            ParsedItem::Group(ParsedGroup { label: *b"LAYR", group_type: 0, tail: Bytes::from_static(&[0; 8]), children: vec![ParsedItem::Record(layer)] }),
            ParsedItem::Record(stat_record_with_flags(0x801, "Building.nif", FLAG_HAS_DISTANT_LOD)),
            ParsedItem::Record(placed),
            ParsedItem::Record(refr_record(0x805, 0x802, XALG_VISIBLE_DISTANT)),
        ];
        plugin_handle_save_preserving_identity_no_py(temp, path.to_str().unwrap()).unwrap();
        plugin_handle_close_native(temp);
        let source = plugin_handle_load_lazy_records_no_py(path.to_str().unwrap(), "fo76", None, &[*b"REFR"]).unwrap();
        let target = plugin_handle_new_native("Target.esp", Some("fo4")).unwrap();
        let run = create_run(RunParams { source: Game::Fo76, target: Game::Fo4, source_handle_id: source,
            target_handle_id: target, master_handle_ids: vec![], config: RunConfig::default() }).unwrap();
        let hints = || source_lod_hints(&plugin_handle_store_ref().lock().unwrap()[&source], dir.path()).unwrap();
        let before = hints();
        assert_eq!(before.lod_layer_reference_ids, HashSet::from([0x805]));
        assert_eq!(before.ref_visible_distant, HashSet::from([0x801, 0x802]));
        crate::api::run::finish_world_translation(&run, true).unwrap();
        assert_eq!(hints(), before);
        drop(run);
        plugin_handle_close_native(source);
        plugin_handle_close_native(target);
    }

    fn u32_subrecord(signature: &str, value: u32) -> ParsedSubrecord {
        ParsedSubrecord {
            signature: SmolStr::new(signature),
            data: Bytes::from(value.to_le_bytes().to_vec()),
            semantic_type: None,
        }
    }

    fn record_with(signature: &str, form_id: u32, subrecords: Vec<ParsedSubrecord>) -> ParsedRecord {
        ParsedRecord {
            signature: SmolStr::new(signature),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: None,
            version2: None,
            subrecords,
            raw_payload: None,
            parse_error: None,
        }
    }

    #[test]
    fn starfield_lod_layer_refs_opt_in_without_the_base_flag() {
        const HOTEL: u32 = 0x04_efe5;
        const LAMP: u32 = 0x04_efe6;
        let tmp = tempfile::tempdir().unwrap();
        let hotel_model = r"Architecture\City\NewAtlantis\BuildingParts\Skyscrapper\NA_Hotel_01.nif";
        write_full_model_fixture(tmp.path(), hotel_model, 8);
        let source_handle_id = plugin_handle_new_native("Starfield.esm", Some("starfield")).expect("new source");
        let target_handle_id = plugin_handle_new_native("Starfield.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source = store.get_mut(&source_handle_id).unwrap();
            for record in [
                record_with("LAYR", 0x14_6aa0, vec![u32_subrecord("LODB", 1)]),
                record_with("LAYR", 0x00_11a1, vec![u32_subrecord("LODB", 2)]),
                record_with("REFR", 0x22_d67d, vec![name_subrecord(HOTEL), u32_subrecord("XLYR", 0x14_6aa0)]),
                record_with("REFR", 0x22_d67e, vec![name_subrecord(HOTEL)]),
                record_with("REFR", 0x22_d67f, vec![name_subrecord(LAMP), u32_subrecord("XLYR", 0x00_11a1)]),
            ] {
                esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(source, record);
            }
            let target = store.get_mut(&target_handle_id).unwrap();
            for record in [
                stat_record(0x0a00_0000 | HOTEL, hotel_model),
                stat_record(0x0a00_0000 | LAMP, r"Architecture\Lamp01.nif"),
                record_with("REFR", 0x0a22_d67d, vec![name_subrecord(0x0a00_0000 | HOTEL)]),
                record_with("REFR", 0x0a22_d67e, vec![name_subrecord(0x0a00_0000 | HOTEL)]),
                record_with("REFR", 0x0a22_d67f, vec![name_subrecord(0x0a00_0000 | LAMP)]),
            ] {
                esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(target, record);
            }
        }

        run_phase_from(Game::Starfield, target_handle_id, source_handle_id, tmp.path(), tmp.path(), serde_json::json!({}));

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0a00_0000 | HOTEL);
        let mnam = mnam.expect("a base placed on a LOD layer gets a proxy");
        assert_eq!(read_zstring(&mnam[..MNAM_SLOT]), r"LOD\Generated\Starfield\STAT\04EFE5_LOD_0.nif");
        assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0, "the hotel's other placements stay out of LOD");
        assert!(mnam_abs_path_from_mod_root(tmp.path(), r"LOD\Generated\Starfield\STAT\04EFE5_LOD_0.nif").is_file());
        assert_ne!(mnam_and_flags(target_handle_id, 0x0a22_d67d).1 & FLAG_REFR_VISIBLE_WHEN_DISTANT, 0);
        assert_eq!(mnam_and_flags(target_handle_id, 0x0a22_d67e).1 & FLAG_REFR_VISIBLE_WHEN_DISTANT, 0);
        assert_eq!(mnam_and_flags(target_handle_id, 0x0a22_d67f).1 & FLAG_REFR_VISIBLE_WHEN_DISTANT, 0);
        assert!(mnam_and_flags(target_handle_id, 0x0a00_0000 | LAMP).0.is_none(), "LODB 2 is not a LOD layer");

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);
    }

    #[test]
    fn starfield_proxies_name_the_far_material_and_drop_shapes_without_one() {
        let mut nif = NifFile::new("fo4");
        let mut block = |kind: &str, name: &str| {
            let id = nif.add_block(kind, None);
            nif.blocks[id].set_field("Name", NifValue::String(name.into()));
            id
        };
        let wall = block("BSTriShape", r"Na_hotel22:12.mat");
        let paint = block("BSLightingShaderProperty", r"Materials\Starfield\Architecture\City\NewAtlantis\NAPaintScuffed01_Grey02.mat");
        let window = block("BSTriShape", "Window");
        let glass = block("BSLightingShaderProperty", r"Materials\Starfield\Common\Glass\GlassCleanTransparent01.mat");
        block("BSLightingShaderProperty", r"Materials\Architecture\Foo.bgsm");
        nif.blocks[wall].set_field("Shader Property", NifValue::Ref(paint as i32));
        nif.blocks[window].set_field("Shader Property", NifValue::Ref(glass as i32));
        let vertex = |color: [u64; 4]| {
            let channels = ["r", "g", "b", "a"].into_iter().zip(color).map(|(name, byte)| (name.to_string(), NifValue::UInt(byte)));
            NifValue::Struct(IndexMap::from([("Vertex Colors".to_string(), NifValue::Struct(channels.collect()))]))
        };
        nif.blocks[wall].set_field("Vertex Data", NifValue::Array(vec![vertex([255, 0, 51, 255]), vertex([0; 4])]));
        nif.blocks[wall].set_field("Vertex Desc", NifValue::UInt(nif_core_native::skin::pack::vertex_desc_static(true) as u64));
        let bakes_lit = |material: &str| {
            assert!(material.starts_with(r"Materials\") && !material.contains(r"\Starfield\"), "{material}");
            !material.contains("Glass")
        };

        let mut tinted = nif.clone();
        name_far_starfield_materials(&mut tinted, "Starfield", bakes_lit, |_| true);
        let materials = name_far_starfield_materials(&mut nif, "Starfield", bakes_lit, |_| false);

        let mat = r"Materials\Architecture\City\NewAtlantis\NAPaintScuffed01_Grey02.mat".to_string();
        assert_eq!(materials, [FarMaterial { mat, color_sum: [1.0, 0.0, f64::from(0.2f32), 1.0], vertices: 2 }]);
        let coloured = |nif: &NifFile| match nif.blocks[wall].get_field("Vertex Data") {
            Some(NifValue::Array(vertices)) => matches!(&vertices[0], NifValue::Struct(fields) if fields.contains_key("Vertex Colors")),
            _ => panic!("no vertices"),
        };
        assert_eq!((coloured(&tinted), coloured(&nif)), (true, false), "layer weights are not a tint");

        let blocks: Vec<(&str, &NifValue)> =
            nif.blocks.iter().map(|b| (b.type_name.as_str(), b.get_field("Name").unwrap())).collect();
        let name = |name: &str| NifValue::String(name.into());
        assert_eq!(
            blocks,
            [
                ("BSFadeNode", &name("")),
                ("BSTriShape", &name(r"Na_hotel22:12.mat")),
                ("BSLightingShaderProperty", &name(r"Materials\LOD\Generated\Starfield\Architecture\City\NewAtlantis\NAPaintScuffed01_Grey02.bgsm")),
                ("BSLightingShaderProperty", &name(r"Materials\Architecture\Foo.bgsm")),
            ]
        );
        assert_eq!(nif.blocks[1].get_field("Shader Property"), Some(&NifValue::Ref(2)));
    }

    #[test]
    fn starfield_shipped_lod_is_copied_with_the_baked_material_not_decimated() {
        let source = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let modl = r"Landscape\Trees\TreeMesa\TreeMesaCanopyCard06.nif";
        let (vertices, triangles) = solid_box_geometry(1024.0, 8);
        write_shape_fixture_at(mnam_abs_path_from_mod_root(output.path(), modl), vertices, triangles, "fo4");
        for level in 0..4 {
            let shipped = format!(r"LOD\Generated\Landscape\Trees\TreeMesa\TreeMesaCanopyCard06_LOD_{level}.nif");
            write_mnam_source_file(source.path(), &shipped);
            let (vertices, triangles) = crossed_card_geometry(512.0, 600.0);
            let path = write_shape_fixture_at(mnam_abs_path_from_mod_root(output.path(), &shipped), vertices, triangles, "fo4");
            let mut nif = NifFile::load(path.clone()).unwrap();
            let shader = nif.blocks.iter().position(|b| b.type_name == "BSLightingShaderProperty").unwrap();
            nif.blocks[shader].set_field(
                "Name",
                NifValue::String(format!(r"Materials\Starfield\LOD\Generated\Landscape\Trees\TreeMesa\TreeMesaCanopyCard06_LOD_{level}.mat")),
            );
            nif.save(Some(path)).unwrap();
        }
        let hints = SourceLodHints { ref_visible_distant: [0x07_6453].into(), has_source: true, ..Default::default() };
        let mut record = stat_record(0x0a07_6453, modl);
        let mut pending = Vec::new();
        assert!(synthesize_record(&mut record, output.path(), source.path(), &hints, Game::Starfield, &mut pending));
        assert_eq!(record.flags & FLAG_HAS_DISTANT_LOD, 0, "only refs on a LOD layer opt in");
        assert_eq!(pending.len(), 1);

        let sink = test_sink(output.path());
        let result =
            generate_proxy_candidate_assets(&pending[0], output.path(), source.path(), Game::Starfield, Some("Starfield"), &sink, test_by());
        assert_eq!(result.assets_written, 4, "{result:?}");
        let slots = apply_shipped_lod_proxies(&mut record, vec![result]);
        for (level, slot) in slots.iter().enumerate() {
            let slot = slot.as_deref().unwrap();
            assert_eq!(slot, format!(r"LOD\Generated\Starfield\STAT\076453_LOD_{level}.nif"));
            let path = mnam_abs_path_from_mod_root(output.path(), slot);
            assert_eq!(total_inline_triangles(&path), 4, "level {level} keeps the shipped cards");
            let proxy = NifFile::load(path).unwrap();
            let material = proxy
                .blocks
                .iter()
                .find(|b| b.type_name == "BSLightingShaderProperty")
                .and_then(|b| match b.get_field("Name") {
                    Some(NifValue::String(name)) => Some(name.to_ascii_lowercase().replace('/', "\\")),
                    _ => None,
                })
                .unwrap();
            assert_eq!(
                material,
                format!(r"materials\lod\generated\starfield\lod\generated\landscape\trees\treemesa\treemesacanopycard06_lod_{level}.bgsm")
            );
        }
    }

    #[test]
    fn source_refr_visible_distant_and_multiref_lod_use_proxy_without_global_flag() {
        const XALG_VISIBLE_DISTANT: u64 = 0x0000_0200;

        let tmp = tempfile::tempdir().unwrap();
        write_full_model_fixture(tmp.path(), r"Effects\RadStormDistantCloud.nif", 8);
        let source_handle_id =
            plugin_handle_new_native("SourceEffectRefrXalg.esm", Some("fo76")).expect("new source");
        let target_handle_id =
            plugin_handle_new_native("OutputEffectRefrXalg.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                source_slot,
                refr_record(0x003a_308f, 0x0005_2b06, XALG_VISIBLE_DISTANT),
            );

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                target_slot,
                stat_record(0x0005_2b06, r"Effects\RadStormDistantCloud.nif"),
            );
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 0);
        assert_eq!(report.assets_written, 0);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0005_2b06);
        assert!(mnam.is_none());
        assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0);

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);

        let tmp = tempfile::tempdir().unwrap();
        write_full_model_fixture(tmp.path(), r"Architecture\SkiResort\SkiResort.nif", 8);
        let source_handle_id =
            plugin_handle_new_native("SourceRefrXalg.esm", Some("fo76")).expect("new source");
        let target_handle_id =
            plugin_handle_new_native("OutputRefrXalg.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                source_slot,
                refr_record(0x003a_308f, 0x0000_bc2a, XALG_VISIBLE_DISTANT),
            );

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                target_slot,
                stat_record(0x0000_bc2a, r"Architecture\SkiResort\SkiResort.nif"),
            );
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 1);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0000_bc2a);
        let mnam = mnam.expect("XALG-visible source placement should get proxy MNAM");
        assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0);
        assert_eq!(
            read_zstring(&mnam[..MNAM_SLOT]),
            r"LOD\Generated\FO76\STAT\00BC2A_LOD_0.nif"
        );
        assert_eq!(
            read_zstring(&mnam[MNAM_SLOT..MNAM_SLOT * 2]),
            r"LOD\Generated\FO76\STAT\00BC2A_LOD_1.nif"
        );

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);

        let tmp = tempfile::tempdir().unwrap();
        write_full_model_fixture(tmp.path(), r"Architecture\HighTech_Mansions\Wall01.nif", 8);
        let source_handle_id = plugin_handle_new_native("SourceRefrMultirefLod.esm", Some("fo76"))
            .expect("new source");
        let target_handle_id =
            plugin_handle_new_native("OutputRefrMultirefLod.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            let mut source_ref = refr_record(0x0709_1fae, 0x0700_316d, 0);
            source_ref
                .subrecords
                .push(xlkr_subrecord(0x0719_5411, 0x0733_978c));
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                source_slot,
                source_ref,
            );

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                target_slot,
                stat_record(0x0000_316d, r"Architecture\HighTech_Mansions\Wall01.nif"),
            );
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 1);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0000_316d);
        let mnam = mnam.expect("MultirefLOD source placement should get proxy MNAM");
        assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0);
        assert_eq!(
            read_zstring(&mnam[..MNAM_SLOT]),
            r"LOD\Generated\FO76\STAT\00316D_LOD_0.nif"
        );
    }

    #[test]
    fn stale_generated_proxy_mnam_is_cleared_for_runtime_unmarked_and_scol_sources() {
        const XALG_VISIBLE_DISTANT: u64 = 0x0000_0200;

        let tmp = tempfile::tempdir().unwrap();
        let source_handle_id =
            plugin_handle_new_native("SourceStaleSky.esm", Some("fo76")).expect("new source");
        let target_handle_id =
            plugin_handle_new_native("OutputStaleSky.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            let mut source = stat_record(0x0001_827d, r"Sky\Cloud_ValleyFog01_circle.nif");
            source.subrecords.push(xalg_subrecord(XALG_VISIBLE_DISTANT));
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(source_slot, source);

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            let mut target = stat_record_with_flags(
                0x0001_827d,
                r"Sky\Cloud_ValleyFog01_circle.nif",
                FLAG_HAS_DISTANT_LOD,
            );
            write_mnam(
                &mut target,
                &[
                    Some(r"LOD\Generated\FO76\STAT\01827D_LOD_0.nif".to_string()),
                    Some(r"LOD\Generated\FO76\STAT\01827D_LOD_1.nif".to_string()),
                    Some(r"LOD\Generated\FO76\STAT\01827D_LOD_2.nif".to_string()),
                    Some(r"LOD\Generated\FO76\STAT\01827D_LOD_3.nif".to_string()),
                ],
            );
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(target_slot, target);
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 1);
        assert_eq!(report.assets_written, 0);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0001_827d);
        assert!(mnam.is_none());
        assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0);

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);

        let tmp = tempfile::tempdir().unwrap();
        let source_handle_id =
            plugin_handle_new_native("SourceUnmarked.esm", Some("fo76")).expect("new source");
        let target_handle_id =
            plugin_handle_new_native("OutputStaleProxy.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                source_slot,
                stat_record(0x0001_bc2b, r"Landscape\Rocks\MtnTopStackedBoulder02.nif"),
            );

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            let mut target = stat_record_with_flags(
                0x0001_bc2b,
                r"Landscape\Rocks\MtnTopStackedBoulder02.nif",
                FLAG_HAS_DISTANT_LOD,
            );
            write_mnam(
                &mut target,
                &[
                    Some(r"LOD\Generated\FO76\STAT\01BC2B_LOD_0.nif".to_string()),
                    Some(r"LOD\Generated\FO76\STAT\01BC2B_LOD_1.nif".to_string()),
                    Some(r"LOD\Generated\FO76\STAT\01BC2B_LOD_2.nif".to_string()),
                    Some(r"LOD\Generated\FO76\STAT\01BC2B_LOD_3.nif".to_string()),
                ],
            );
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(target_slot, target);
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 1);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0001_bc2b);
        assert!(mnam.is_none());
        assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0);

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);

        let tmp = tempfile::tempdir().unwrap();
        let source_handle_id =
            plugin_handle_new_native("SourceScol.esm", Some("fo76")).expect("new source");
        let target_handle_id =
            plugin_handle_new_native("OutputScol.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                source_slot,
                base_record(
                    "SCOL",
                    0x0084_274b,
                    r"SCOL\SeventySix.esm\CM0084274B.NIF",
                    0,
                ),
            );

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            let mut target = base_record(
                "SCOL",
                0x0084_274b,
                r"SCOL\SeventySix.esm\CM0084274B.NIF",
                FLAG_HAS_DISTANT_LOD,
            );
            write_mnam(
                &mut target,
                &[
                    Some(r"LOD\Generated\FO76\SCOL\84274B_LOD_0.nif".to_string()),
                    Some(r"LOD\Generated\FO76\SCOL\84274B_LOD_1.nif".to_string()),
                    Some(r"LOD\Generated\FO76\SCOL\84274B_LOD_2.nif".to_string()),
                    Some(r"LOD\Generated\FO76\SCOL\84274B_LOD_3.nif".to_string()),
                ],
            );
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(target_slot, target);
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 1);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0084_274b);
        assert!(mnam.is_none());
        assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0);

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);
    }

    #[test]
    fn distant_lod_flags_use_full_model_proxy_when_no_lod_mesh() {
        let tmp = tempfile::tempdir().unwrap();
        write_full_model_fixture(tmp.path(), r"Architecture\SkiResort\SkiResort.nif", 8);
        let source_handle_id =
            plugin_handle_new_native("SourceHeaderFlag.esm", Some("fo76")).expect("new source");
        let target_handle_id =
            plugin_handle_new_native("OutputHeaderFlag.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                source_slot,
                stat_record_with_flags(
                    0x0000_bc2a,
                    r"Architecture\SkiResort\SkiResort.nif",
                    FLAG_HAS_DISTANT_LOD,
                ),
            );

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                target_slot,
                stat_record(0x0000_bc2a, r"Architecture\SkiResort\SkiResort.nif"),
            );
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 1);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0000_bc2a);
        let mnam = mnam.expect("source header distant-LOD flag should synthesize proxy MNAM");
        assert_ne!(flags & FLAG_HAS_DISTANT_LOD, 0);
        for level in 0..4 {
            let slot = read_zstring(&mnam[MNAM_SLOT * level..MNAM_SLOT * (level + 1)]);
            assert_eq!(
                slot,
                format!(r"LOD\Generated\FO76\STAT\00BC2A_LOD_{level}.nif")
            );
        }

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);

        let tmp = tempfile::tempdir().unwrap();
        write_full_model_fixture(tmp.path(), r"architecture\bunkers\BunExtMidTower02.nif", 8);
        let handle_id = plugin_handle_new_native("OutputFlag.esm", Some("fo4")).expect("new");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                slot,
                stat_record_with_flags(
                    0x003b_f623,
                    r"architecture\bunkers\BunExtMidTower02.nif",
                    FLAG_HAS_DISTANT_LOD,
                ),
            );
        }

        let report = run_phase_on(handle_id, tmp.path());
        assert_eq!(report.records_changed, 1);

        let (mnam, flags) = mnam_and_flags(handle_id, 0x003b_f623);
        let mnam = mnam.expect("distant flag should keep the record in object LOD");
        assert_ne!(flags & FLAG_HAS_DISTANT_LOD, 0);
        assert_eq!(
            read_zstring(&mnam[..MNAM_SLOT]),
            r"LOD\Generated\FO76\STAT\3BF623_LOD_0.nif"
        );
        assert_eq!(
            read_zstring(&mnam[MNAM_SLOT * 3..MNAM_SLOT * 4]),
            r"LOD\Generated\FO76\STAT\3BF623_LOD_3.nif"
        );

        plugin_handle_close_native(handle_id);
    }

    #[test]
    fn deferred_proxies_are_built_from_the_converted_model() {
        let tmp = tempfile::tempdir().unwrap();
        let (mod_root, source_root) = (tmp.path().join("mod"), tmp.path().join("source"));
        let model = r"architecture\bunkers\BunExtMidTower02.nif";
        write_source_full_model_fixture(&source_root, model, 8, "fo76");
        let handle_id = plugin_handle_new_native("OutputDeferred.esm", Some("fo4")).expect("new");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                slot,
                stat_record_with_flags(0x003b_f623, model, FLAG_HAS_DISTANT_LOD),
            );
        }
        let lod0 = mnam_abs_path_from_mod_root(&mod_root, r"LOD\Generated\FO76\STAT\3BF623_LOD_0.nif");

        // Record track: the NIF stage has not converted the model yet, so nothing is built.
        run_phase_with(handle_id, 999_999, &mod_root, &source_root, serde_json::json!({"defer_proxies": true}));
        assert!(mnam_and_flags(handle_id, 0x003b_f623).0.is_none());
        assert!(!lod0.exists());

        // Finalize runs in a session on the output plugin alone: source handle 0, an empty source dir.
        write_full_model_fixture(&mod_root, model, 2);
        let report = run_phase_with(handle_id, 0, &mod_root, Path::new(""), serde_json::json!({"proxy_plan": true}));
        assert_eq!(report.records_changed, 1);
        assert!(mnam_and_flags(handle_id, 0x003b_f623).0.is_some());
        assert!(total_inline_triangles(&lod0) <= 8, "{}", total_inline_triangles(&lod0));
        assert!(!mod_root.join(OBJECT_LOD_PROXY_PLAN_RELATIVE_PATH).exists());

        plugin_handle_close_native(handle_id);
    }

    #[test]
    fn source_xalg_never_visible_distant_suppresses_proxy_and_header_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let source_handle_id =
            plugin_handle_new_native("SourceNeverXalg.esm", Some("fo76")).expect("new source");
        let target_handle_id =
            plugin_handle_new_native("OutputNeverXalg.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            let mut source = stat_record(0x0000_bc2a, r"Architecture\SkiResort\SkiResort.nif");
            source.subrecords.push(xalg_subrecord(
                XALG_VISIBLE_DISTANT | XALG_NEVER_VISIBLE_DISTANT,
            ));
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(source_slot, source);

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                target_slot,
                stat_record(0x0000_bc2a, r"Architecture\SkiResort\SkiResort.nif"),
            );
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 0);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0000_bc2a);
        assert!(mnam.is_none());
        assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0);

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);

        let tmp = tempfile::tempdir().unwrap();
        let source_handle_id =
            plugin_handle_new_native("SourceNeverHeader.esm", Some("fo76")).expect("new source");
        let target_handle_id =
            plugin_handle_new_native("OutputNeverHeader.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            let mut source = stat_record_with_flags(
                0x0000_bc2a,
                r"Architecture\SkiResort\SkiResort.nif",
                FLAG_HAS_DISTANT_LOD,
            );
            source
                .subrecords
                .push(xalg_subrecord(XALG_NEVER_VISIBLE_DISTANT));
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(source_slot, source);

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                target_slot,
                stat_record(0x0000_bc2a, r"Architecture\SkiResort\SkiResort.nif"),
            );
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 0);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0000_bc2a);
        assert!(mnam.is_none());
        assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0);

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);

        let tmp = tempfile::tempdir().unwrap();
        write_full_model_fixture(tmp.path(), r"Landscape\Trees\MtnTopRedPineStump01.nif", 8);
        let source_handle_id = plugin_handle_new_native("SourceNeverTargetFlag.esm", Some("fo76"))
            .expect("new source");
        let target_handle_id =
            plugin_handle_new_native("OutputNeverTargetFlag.esm", Some("fo4")).expect("new target");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let source_slot = store.get_mut(&source_handle_id).unwrap();
            let mut source = stat_record(0x0004_0208, r"Landscape\Trees\MtnTopRedPineStump01.nif");
            source
                .subrecords
                .push(xalg_subrecord(XALG_NEVER_VISIBLE_DISTANT));
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(source_slot, source);

            let target_slot = store.get_mut(&target_handle_id).unwrap();
            esp_authoring_core::plugin_runtime::insert_parsed_record_in_slot(
                target_slot,
                stat_record_with_flags(
                    0x0004_0208,
                    r"Landscape\Trees\MtnTopRedPineStump01.nif",
                    FLAG_HAS_DISTANT_LOD,
                ),
            );
        }

        let report = run_phase_on_with_source(target_handle_id, source_handle_id, tmp.path());
        assert_eq!(report.records_changed, 1);
        assert_eq!(report.assets_written, 0);

        let (mnam, flags) = mnam_and_flags(target_handle_id, 0x0004_0208);
        assert!(mnam.is_none());
        assert_eq!(flags & FLAG_HAS_DISTANT_LOD, 0);

        plugin_handle_close_native(source_handle_id);
        plugin_handle_close_native(target_handle_id);
    }
}
