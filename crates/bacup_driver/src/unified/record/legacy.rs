use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use conversion_native::api::run as native_run;
use conversion_native::fnv_legacy_scripting::FnvLegacyScriptingResult;
use conversion_native::fnv_legacy_scripting::vmad::CompiledScriptEvidence;
use conversion_native::phase::{DispatchParams, PhaseId, PhaseReport};
use conversion_native::game::Game;
use serde_json::{Map, Value, json};

use crate::api::LogLevel;
use crate::asset_phases::havok_contracts::fo4_behavior_contracts_root;
use crate::assets::fnv_voice::{ProcessOptions, VoiceStatus, process_voice_manifest_with_progress, write_voice_processing_report};
use crate::assets::py_repr;
use crate::model::models::{ConversionSummary, FnvUnmappedFunctionPolicy, PluginPortRequest};
use crate::system::target_assets::TargetAssetStore;
use crate::unified::context::UnifiedCtx;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::run_handle::RecordRun;
use crate::unified::timing::record_timing;
use crate::unified::waves::summary::merge_wave_report_into_summary;

/// The closure captures the run's `ctx` and `runner`.
pub type CompileGeneratedPsc<'a> = &'a dyn Fn(&FnvLegacyScriptingResult) -> UnifiedResult<Vec<CompiledScriptEvidence>>;

/// Caller-resolved resource directories (`native_face_resources_dir`, `native_translation_maps_dir`).
#[derive(Debug, Clone)]
pub struct FaceResourceDirs {
    pub face_resources: PathBuf,
    pub translation_maps: PathBuf,
}

fn invalid(message: impl Into<String>) -> UnifiedError {
    UnifiedError::Invalid(message.into())
}

fn is_pair(request: &PluginPortRequest, source: Game, target: Game) -> bool {
    request.source_game == source && request.target_game == target
}

/// The gate of the optional FNV legacy phase (the caller adds "a native run exists"); FNV and FO3 runs.
pub fn fnv_legacy_phase_applies(request: &PluginPortRequest, ctx: &UnifiedCtx) -> bool {
    (is_pair(request, Game::Fnv, Game::Fo4)
        || is_pair(request, Game::Fo3, Game::Fo4)
        || is_pair(request, Game::Oblivion, Game::Fo4) && request.options.convert_scripts)
        && !ctx.fnv_legacy.completed.load(Ordering::SeqCst)
}

pub fn fnv_legacy_raises_on_error(request: &PluginPortRequest) -> bool {
    request.options.fnv_unmapped_function_policy == FnvUnmappedFunctionPolicy::Halt
}

/// Python `json.dumps(value, indent=2)`: two-space indent, ASCII-only output.
pub fn python_json_dumps_indent2(value: &Value) -> String {
    let pretty = serde_json::to_string_pretty(value).expect("json value serializes");
    let mut out = String::with_capacity(pretty.len());
    for ch in pretty.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            let mut units = [0u16; 2];
            for unit in ch.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

/// `skipped_records` grouped by `(SIGNATURE, reason)`: counts plus the editor ids seen, in order.
fn group_skipped(skipped: &[(String, String, String)]) -> BTreeMap<(String, String), (u64, Vec<String>)> {
    let mut grouped: BTreeMap<(String, String), (u64, Vec<String>)> = BTreeMap::new();
    for (signature, editor_id, reason) in skipped {
        let entry = grouped.entry((signature.to_uppercase(), reason.clone())).or_default();
        entry.0 += 1;
        entry.1.push(editor_id.clone());
    }
    grouped
}

/// Appends the values `target` does not hold yet, in order. Every failed voice line comes through here at once
/// (all of them when the source audio is missing), so it looks values up in a set, not the list.
fn push_unique(target: &mut Vec<String>, values: &[String]) {
    let mut seen: HashSet<String> = target.iter().cloned().collect();
    for value in values {
        if seen.insert(value.clone()) {
            target.push(value.clone());
        }
    }
}

fn voice_source_roots(ctx: &UnifiedCtx, request: &PluginPortRequest) -> UnifiedResult<Vec<PathBuf>> {
    let nonempty = |p: &Option<PathBuf>| p.clone().filter(|p| !p.as_os_str().is_empty());
    let base = nonempty(&ctx.conversion.source_data_dir)
        .or_else(|| nonempty(&request.source_data_dir))
        .ok_or_else(|| invalid("FNV voice manifest has entries but no source data directory"))?;
    let extra = if ctx.conversion.additional_source_asset_roots.is_empty() {
        &request.additional_source_asset_roots
    } else {
        &ctx.conversion.additional_source_asset_roots
    };
    let mut roots = vec![base];
    for root in extra {
        if !roots.contains(root) {
            roots.push(root.clone());
        }
    }
    Ok(roots)
}

fn status_name(status: VoiceStatus) -> String {
    serde_json::to_value(status).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

fn process_voice(voice_manifest: &Value, ctx: &UnifiedCtx, request: &PluginPortRequest, runner: &Runner, run: &RecordRun) -> UnifiedResult<()> {
    let report_root = ctx
        .conversion
        .diagnostics_root
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| ctx.mod_path.clone());
    let manifest_path = report_root.join("fnv_voice_manifest.json");
    // The manifest is written with CRLF line ends.
    let mut text = python_json_dumps_indent2(voice_manifest);
    text.push('\n');
    if cfg!(windows) {
        text = text.replace('\n', "\r\n");
    }
    crate::util::named_fs::create_dir_all(&report_root)?;
    crate::util::named_fs::write(&manifest_path, text)?;

    let roots = voice_source_roots(ctx, request)?;
    // Oblivion: a staged remastered line (an additional root) wins over the extracted 2006 MP3 of it.
    let oblivion = roots.iter().skip(1).chain(roots.first()).cloned().collect();
    let source_roots = vec![("fnv-base".to_string(), roots.clone()), ("fo3-base".to_string(), roots), ("oblivion-base".to_string(), oblivion)];
    let workers = ctx.conversion.conversion_workers.or(request.options.conversion_workers).filter(|w| *w > 0).unwrap_or(1);
    let started = std::time::Instant::now();
    let options = ProcessOptions {
        source_roots: &source_roots,
        output_mod_dir: &ctx.mod_path,
        target_plugin: &ctx.conversion.output_plugin_name,
        strict: false,
        workers,
    };
    let progress = |done: usize, total: usize, target: &std::path::Path| {
        run.emit_active_progress(runner, done, total, &target.display().to_string());
    };
    let results = process_voice_manifest_with_progress(&manifest_path, &options, &progress).map_err(|err| invalid(err.to_string()))?;
    let mut statuses: BTreeMap<String, u64> = BTreeMap::new();
    for row in &results {
        *statuses.entry(status_name(row.status)).or_default() += 1;
    }
    let mut fields = vec![("parent", json!("fnv_legacy_scripting")), ("entries", json!(results.len())), ("workers", json!(workers))];
    fields.extend(statuses.iter().map(|(status, count)| (status.as_str(), json!(count))));
    record_timing(ctx, "fnv_voice", started.elapsed().as_secs_f64(), &fields);
    write_voice_processing_report(&results, &report_root.join("fnv_voice_processing_report.json"))?;
    let without_lip: Vec<String> = results.iter().filter(|r| !r.status.is_success()).map(|r| r.target_path.clone()).collect();
    push_unique(&mut ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).lip_regeneration_needed, &without_lip);
    Ok(())
}

pub fn account_and_check(
    result: &FnvLegacyScriptingResult,
    ctx: &UnifiedCtx,
    request: &PluginPortRequest,
    runner: &Runner,
) -> UnifiedResult<()> {
    if !result.vmad_intents.is_empty() && !result.vmad_attached_in_rust {
        runner.emit_log(
            LogLevel::Warn,
            "FNV legacy scripting returned VMAD intents without native attachment; \
             Python record mutation fallback has been removed",
        );
    }
    apply_accounting(result, ctx, runner);
    Ok(())
}

pub fn apply_fnv_legacy_result(
    result: &FnvLegacyScriptingResult,
    ctx: &UnifiedCtx,
    request: &PluginPortRequest,
    runner: &Runner,
    run: &RecordRun,
    compile: CompileGeneratedPsc<'_>,
) -> UnifiedResult<()> {
    account_and_check(result, ctx, request, runner)?;

    let parent = [("parent", json!("fnv_legacy_scripting"))];
    let started = std::time::Instant::now();
    let evidence = compile(result)?;
    record_timing(ctx, "fnv_legacy_scripting:compile", started.elapsed().as_secs_f64(), &[parent[0].clone(), ("psc", json!(evidence.len()))]);
    let started = std::time::Instant::now();
    let reconciliation = native_run::fnv_reconcile_compiled_scripts(run.owned(), &evidence)
        .map_err(|e| UnifiedError::Native(e.to_string()))?;
    record_timing(ctx, "fnv_legacy_scripting:reconcile", started.elapsed().as_secs_f64(), &parent);
    let attached = i64::from(reconciliation.fragment_bindings_attached);
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "[FNV Scripts] reconciled compiled scripts before plugin save: standalone={} fragments={attached}",
            reconciliation.intents_built
        ),
    );

    if request.options.copy_sounds && !result.voice_manifest.entries.is_empty() {
        let manifest = serde_json::to_value(&result.voice_manifest).map_err(|e| invalid(e.to_string()))?;
        process_voice(&manifest, ctx, request, runner, run)?;
    } else if !result.translated_infos.is_empty() {
        runner.emit_log(
            LogLevel::Warn,
            &format!("FNV voice manifest is empty: {} translated INFO records get no FO4 voice audio or LIP", result.translated_infos.len()),
        );
    }
    Ok(())
}

fn apply_accounting(result: &FnvLegacyScriptingResult, ctx: &UnifiedCtx, runner: &Runner) {
    let skipped = &result.skipped_records;
    {
        let mut summary = ctx.summary.lock().unwrap_or_else(|e| e.into_inner());
        summary.fnv_condition_findings.extend(result.condition_findings.iter().cloned());
        summary.records_translated += u64::from(result.records_written);
        summary.records_warnings += u64::from(result.records_failed) + skipped.len() as u64;
    }

    if !skipped.is_empty() {
        let grouped = group_skipped(skipped);
        *ctx.fnv_legacy.skip_reasons.lock().unwrap_or_else(|e| e.into_inner()) =
            grouped.iter().map(|((signature, reason), (count, _))| (format!("{signature}:{reason}"), *count)).collect();
        for ((signature, reason), (count, examples)) in &grouped {
            if !matches!(signature.as_str(), "SCPT" | "QUST") {
                continue;
            }
            let sample = examples.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
            runner.emit_log(
                LogLevel::Warn,
                &format!("FNV legacy {signature} skipped: reason={} count={count} examples={sample}", py_repr(reason)),
            );
        }
    }

    runner.emit_log(
        LogLevel::Info,
        &format!(
            "FNV legacy scripting: translated {} SCPT, {} QUST, {} INFO, {} SCEN; written={} failed={}; psc={}/{}; skipped {}",
            result.translated_scripts.len(),
            result.translated_quests.len(),
            result.translated_infos.len(),
            result.translated_scenes.len(),
            result.records_written,
            result.records_failed,
            result.psc_files_written,
            result.psc_files_written + result.psc_files_skipped,
            skipped.len(),
        ),
    );
}

pub fn run_fnv_legacy_phase_from_run(
    ctx: &UnifiedCtx,
    request: &PluginPortRequest,
    runner: &Runner,
    run: &RecordRun,
    source_plugin: &Path,
    compile: CompileGeneratedPsc<'_>,
) -> UnifiedResult<()> {
    let mod_prefix = ctx.mod_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let plugin_name = source_plugin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let started = std::time::Instant::now();
    let report =
        native_run::fnv_legacy_scripting_from_run(run.owned(), &mod_prefix, &plugin_name, &ctx.mod_path.to_string_lossy())
            .map_err(|e| UnifiedError::Native(e.to_string()))?;
    let result = &report.result;
    record_timing(
        ctx,
        "fnv_legacy_scripting:translate",
        started.elapsed().as_secs_f64(),
        &[
            ("parent", json!("fnv_legacy_scripting")),
            ("scpt", json!(result.translated_scripts.len())),
            ("qust", json!(result.translated_quests.len())),
            ("info", json!(result.translated_infos.len())),
            ("scen", json!(result.translated_scenes.len())),
            ("voice_entries", json!(result.voice_manifest.entries.len())),
        ],
    );
    apply_fnv_legacy_result(&report.result, ctx, request, runner, run, compile)
}

fn dispatch(ctx: &UnifiedCtx, params: Value) -> DispatchParams {
    DispatchParams {
        mod_path: ctx.mod_path.clone(),
        source_extracted_dir: PathBuf::new(),
        target_extracted_dir: None,
        target_data_dir: None,
        params,
    }
}

pub fn params_for_convert_creatures() -> Value {
    json!({"target_creature_archetype": ""})
}

pub fn params_for_convert_equipment(ctx: &UnifiedCtx) -> Option<Value> {
    let mod_prefix = ctx.mod_path.file_name()?.to_string_lossy().into_owned();
    (!mod_prefix.is_empty()).then(|| json!({"addon_index_start": 20000, "mod_prefix": mod_prefix}))
}

fn run_native_observability_phase(ctx: &UnifiedCtx, runner: &Runner, run: &RecordRun, phase: PhaseId, tag: &str, params: Value) {
    let report = match native_run::run_phase(run.owned(), phase, dispatch(ctx, params)) {
        Ok(report) => report,
        Err(err) => {
            runner.emit_log(LogLevel::Warn, &format!("{} phase failed (non-fatal): {err}", phase.name()));
            return;
        }
    };
    let (key, count, label) = if phase == PhaseId::ConvertCreatures {
        ("changed", report.records_changed, "classified")
    } else {
        ("added", report.records_added, "synthetic_records")
    };
    record_timing(
        ctx,
        "native_phase",
        report.elapsed_ms as f64 / 1000.0,
        &[("phase_name", json!(phase.name())), (key, json!(count)), ("warnings", json!(report.warnings))],
    );
    runner.emit_log(
        LogLevel::Info,
        &format!("[{tag}] native phase done: {label}={count}, warnings={}, elapsed_ms={}", report.warnings, report.elapsed_ms),
    );
}

pub fn run_convert_creatures_phase(ctx: &UnifiedCtx, runner: &Runner, run: &RecordRun) {
    run_native_observability_phase(ctx, runner, run, PhaseId::ConvertCreatures, "Creatures", params_for_convert_creatures());
}

pub fn run_convert_equipment_phase(ctx: &UnifiedCtx, runner: &Runner, run: &RecordRun) {
    if let Some(params) = params_for_convert_equipment(ctx) {
        run_native_observability_phase(ctx, runner, run, PhaseId::ConvertEquipment, "Equipment", params);
    }
}

const HEAD_CANDIDATES: [(&str, &[&str]); 6] = [
    (
        "male",
        &[
            "Meshes/Actors/Character/CharacterAssets/BaseMaleHead.nif",
            "Meshes/Actors/Character/CharacterAssets/FaceParts/MaleHead.nif",
        ],
    ),
    (
        "female",
        &[
            "Meshes/Actors/Character/CharacterAssets/BaseFemaleHead.nif",
            "Meshes/Actors/Character/CharacterAssets/FaceParts/FemaleHead.nif",
        ],
    ),
    ("ghoul_male", &["Meshes/Actors/Character/CharacterAssets/MaleGhoulHead.nif"]),
    ("ghoul_female", &["Meshes/Actors/Character/CharacterAssets/FemaleGhoulHead.nif"]),
    ("child_male", &["Meshes/Actors/Character/CharacterAssets/ChildMaleHead.nif"]),
    ("child_female", &["Meshes/Actors/Character/CharacterAssets/ChildFemaleHead.nif"]),
];

/// `target_base_head_<sex>` params: the heads' paths in the FO4 archive mount.
pub fn target_face_params(store: &dyn TargetAssetStore) -> Map<String, Value> {
    let mut params = Map::new();
    for (sex, candidates) in HEAD_CANDIDATES {
        for candidate in candidates {
            if !store.has_asset(candidate) {
                continue;
            }
            if let Some(head) = store.resolve(candidate) {
                params.insert(format!("target_base_head_{sex}"), json!(head.to_string_lossy()));
                break;
            }
        }
    }
    params
}

pub fn face_phase_params(dirs: &FaceResourceDirs, output_plugin_name: &str, target: Map<String, Value>) -> Value {
    let mut params = Map::new();
    for variant in ["male", "female", "ghoul_male", "ghoul_female", "child_male", "child_female"] {
        let corr = dirs.face_resources.join(format!("fnv_to_fo4_correspondence_{variant}.npz"));
        let lut = dirs.face_resources.join(format!("fnv_to_fo4_facetint_uv_lut_{variant}.npz"));
        params.insert(format!("correspondence_path_{variant}"), json!(corr.to_string_lossy()));
        params.insert(format!("uv_lut_path_{variant}"), json!(lut.to_string_lossy()));
    }
    let name = if output_plugin_name.is_empty() { "Output.esp" } else { output_plugin_name };
    params.insert("output_plugin_name".into(), json!(name));
    params.insert("translation_maps_dir".into(), json!(dirs.translation_maps.to_string_lossy()));
    params.extend(target);
    Value::Object(params)
}

pub fn run_convert_face_phase(
    ctx: &UnifiedCtx,
    request: &PluginPortRequest,
    runner: &Runner,
    run: Option<&RecordRun>,
    dirs: &FaceResourceDirs,
) -> UnifiedResult<()> {
    let Some(run) = run else {
        runner.emit_log(LogLevel::Warn, "convert_face: no rust run; skipping");
        return Ok(());
    };
    let nonempty = |p: &Option<PathBuf>| p.clone().filter(|p| !p.as_os_str().is_empty());
    let source_extracted = nonempty(&ctx.source_extracted_dir)
        .or_else(|| nonempty(&ctx.extracted_dir))
        .or_else(|| nonempty(&ctx.conversion.source_data_dir))
        .or_else(|| nonempty(&request.source_data_dir))
        .unwrap_or_default();
    let store = ctx.target_asset_store.as_deref();
    let target = store.map(|s| target_face_params(s)).unwrap_or_default();
    let mut params = face_phase_params(dirs, &ctx.conversion.output_plugin_name, target);
    let faces = request.options.fo4_faces;
    if faces.morphs {
        params["fo4_morph_faces"] = json!(true);
        params["fo4_hair"] = json!(faces.fo4_hair);
    }
    // Without an extracted FO4 tree the archive mount stands in for it (else 0 baked: white, generic faces).
    let target_extracted = nonempty(&request.target_extracted_dir).or_else(|| store.map(|s| s.data_root()));
    let dispatch = DispatchParams {
        mod_path: ctx.mod_path.clone(),
        source_extracted_dir: source_extracted,
        target_extracted_dir: Some(target_extracted.unwrap_or_default()),
        target_data_dir: None,
        params,
    };
    native_run::run_phase(run.owned(), conversion_native::phase::PhaseId::ConvertFace, dispatch)
        .map(|_| ())
        .map_err(|e| UnifiedError::Phase { label: "convert_face".into(), msg: e.to_string() })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LegacyWeaponAnimations {
    Fnv,
    Skyrim,
    Oblivion,
    Starfield,
}

impl LegacyWeaponAnimations {
    fn source_game(self) -> Game {
        match self {
            Self::Fnv => Game::Fnv,
            Self::Skyrim => Game::SkyrimSe,
            Self::Oblivion => Game::Oblivion,
            Self::Starfield => Game::Starfield,
        }
    }

    pub fn phase(self) -> PhaseId {
        match self {
            Self::Fnv => PhaseId::ConvertLegacyWeaponAnimations,
            Self::Skyrim => PhaseId::ConvertSkyrimWeaponAnimations,
            Self::Oblivion => PhaseId::ConvertOblivionWeaponAnimations,
            Self::Starfield => PhaseId::ConvertStarfieldWeaponAnimations,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fnv => "Convert FNV Weapon Animations",
            Self::Skyrim => "Convert Skyrim Weapon Animations",
            Self::Oblivion => "Convert Oblivion Weapon Animations",
            Self::Starfield => "Convert Starfield Weapon Animations",
        }
    }

    /// FNV and FO3 install side by side, so each names its weapon clips, graphs and meshes for its own game; a shared
    /// name lets the later archive replace the other game's files.
    fn default_prefix(self, source: Game) -> &'static str {
        match self {
            Self::Fnv if source == Game::Fo3 => "B21_FO3",
            Self::Fnv => "B21_FNV",
            Self::Skyrim => "B21_Skyrim",
            Self::Oblivion => "B21_ImperialCity",
            Self::Starfield => "B21_SF",
        }
    }

    fn nif_error(self) -> &'static str {
        match self {
            Self::Fnv => {
                "FNV weapon animation conversion requires NIF conversion; enable convert_nifs or disable convert_animations"
            }
            Self::Skyrim => "Skyrim weapon animation conversion requires NIF conversion",
            Self::Oblivion => "Oblivion weapon animation conversion requires NIF conversion",
            Self::Starfield => "Starfield weapon animation conversion requires NIF conversion",
        }
    }
}

/// The scope gate shared by both weapon-animation phases; `Err` is a rejected scope.
pub fn weapon_animation_gate(kind: LegacyWeaponAnimations, request: &PluginPortRequest) -> UnifiedResult<bool> {
    let opts = &request.options;
    let source_matches = is_pair(request, kind.source_game(), Game::Fo4)
        || kind == LegacyWeaponAnimations::Fnv && is_pair(request, Game::Fo3, Game::Fo4);
    if !source_matches || !opts.convert_animations || !opts.translate_records {
        return Ok(false);
    }
    if !opts.convert_nifs {
        return Err(invalid(kind.nif_error()));
    }
    Ok(true)
}

pub fn run_weapon_animation_phase(
    kind: LegacyWeaponAnimations,
    request: &PluginPortRequest,
    ctx: &UnifiedCtx,
    run: &RecordRun,
    summary: &mut ConversionSummary,
) -> UnifiedResult<()> {
    if !weapon_animation_gate(kind, request)? {
        return Ok(());
    }
    let mut log = |_: LogLevel, _: &str| {};
    let contracts_root =
        fo4_behavior_contracts_root(ctx.conversion.target_extracted_dir.as_deref(), ctx.target_asset_store.as_deref().map(|s| s as &dyn TargetAssetStore), &mut log)
            .map_err(|e| invalid(e.to_string()))?
            .filter(|p| !p.as_os_str().is_empty());
    let dispatch = DispatchParams {
        mod_path: ctx.mod_path.clone(),
        source_extracted_dir: ctx.conversion.source_data_dir.clone().unwrap_or_default(),
        target_extracted_dir: contracts_root,
        target_data_dir: None,
        params: json!({"mod_prefix": kind.default_prefix(request.source_game)}),
    };
    let report = native_run::run_phase(run.owned(), kind.phase(), dispatch)
        .map_err(|e| UnifiedError::Phase { label: kind.phase().name().into(), msg: e.to_string() })?;
    let flag = match kind {
        LegacyWeaponAnimations::Fnv => &ctx.fnv_legacy.weapon_animation_profiles,
        LegacyWeaponAnimations::Skyrim => &ctx.fnv_legacy.skyrim_weapon_animation_profiles,
        LegacyWeaponAnimations::Oblivion => &ctx.fnv_legacy.oblivion_weapon_animation_profiles,
        LegacyWeaponAnimations::Starfield => &ctx.fnv_legacy.starfield_weapon_animation_profiles,
    };
    flag.store(report.records_added != 0 || report.records_changed != 0, Ordering::SeqCst);
    merge_wave_report_into_summary(summary, kind.phase().name(), &wave_report_value(&report));
    Ok(())
}

fn wave_report_value(report: &PhaseReport) -> Value {
    json!({
        "assets_written": report.assets_written,
        "records_dropped": report.records_dropped,
        "items_failed": report.items_failed,
    })
}
