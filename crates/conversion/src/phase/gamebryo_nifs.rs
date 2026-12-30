use conv_core::error::ConversionError;
use conv_core::legacy_assets::{legacy_asset_root, pc_platform_path, rooted_data_path, rooted_relative_path, strip_legacy_asset_root};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use materials_native::{bgem, bgsm};
use nif_core_native::convert_file::{
    ConvertFileOptions, ConvertFileReport, DarkBake, FinalNifDependencies, apply_external_bgsm_shader_baseline, convert_nif_file_for_materials,
    set_shader_flag,
};
use nif_core_native::lit_transparency::{self, LitEffectInput};
pub(crate) use nif_core_native::lit_transparency::source_data_root;
use nif_core_native::legacy_terminal;
use nif_core_native::material_swaps::{MaterialSwap, SwapTarget, own_shader, shader_of, swap_targets, target_shapes};
use nif_core_native::model::{NifFile, NifValue};
use nif_core_native::skin_retarget::PowerArmorPiece;
use rayon::prelude::*;
use regen_core::{AssetJob, ItemFailure, JobCx, JobKey, JobKind, JobRef, Jobs, Sink, SinkError};
use serde_json::Value as JsonValue;

use crate::phase::nifs::outputs;
use crate::phase::progress::ProgressReporter;
use crate::phase::destructible::Destructible;
use crate::phase::vehicles::{self, Vehicles};
use crate::phase::{EventSender, LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

const ERROR_EXAMPLE_LIMIT: usize = 25;

#[derive(Clone)]
struct GamebryoNifEntry {
    source_path: String,
    resolved_path: String,
    output_subpath: Option<String>,
    weapon_role: Option<String>,
    oblivion_ground_model: bool,
    power_armor_piece: Option<PowerArmorPiece>,
    female_refit: bool,
}

/// Written by the record pass that emits the alternate-texture MSWPs, read here and by the Skyrim NIF stage: the NIF stages are
/// the ones that can write the materials.
pub const LEGACY_MATERIAL_SWAPS_FILE: &str = "debug/legacy_material_swaps.json";

/// Written by the same record pass: every ARMA biped model of a legacy armour, for the NIF stage.
pub const LEGACY_WORN_MODELS_FILE: &str = "debug/legacy_worn_models.json";

/// Written by the frame power armor record pass: each legacy power armor model and the frame pieces its add-ons name.
pub const LEGACY_POWER_ARMOR_MODELS_FILE: &str = "debug/legacy_power_armor_models.json";

#[derive(serde::Deserialize)]
struct PowerArmorModelRow {
    model: String,
    pieces: Vec<String>,
}

fn load_power_armor_models(mod_path: &Path) -> Result<HashMap<String, Vec<PowerArmorPiece>>, PhaseError> {
    let path = mod_path.join(LEGACY_POWER_ARMOR_MODELS_FILE);
    let bytes = match source_vfs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(PhaseError::BadParams(format!("read {}: {error}", path.display()))),
    };
    let rows: Vec<PowerArmorModelRow> =
        serde_json::from_slice(&bytes).map_err(|error| PhaseError::BadParams(format!("{}: {error}", path.display())))?;
    Ok(rows.into_iter().map(|row| (model_key(&row.model), row.pieces.iter().filter_map(|piece| PowerArmorPiece::parse(piece)).collect())).collect())
}

/// The entries, then each listed model's entry once more per frame piece.
fn with_power_armor_pieces(entries: Vec<GamebryoNifEntry>, models: &HashMap<String, Vec<PowerArmorPiece>>) -> Vec<GamebryoNifEntry> {
    let pieces: Vec<GamebryoNifEntry> = entries
        .iter()
        .flat_map(|entry| {
            let model = model_key(entry.output_subpath.as_deref().unwrap_or(&entry.source_path));
            models.get(&model).into_iter().flatten().map(move |&piece| GamebryoNifEntry { power_armor_piece: Some(piece), ..entry.clone() })
        })
        .collect();
    entries.into_iter().chain(pieces).collect()
}

/// `<stem>_pa_<piece>.nif` beside the model; the record pass names it by the same rule (`frame_power_armor::power_armor_model_path`).
fn power_armor_model_path(output: &Path, piece: PowerArmorPiece) -> PathBuf {
    let stem = output.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    output.with_file_name(format!("{stem}_pa_{}.nif", piece.name()))
}

/// The entries, then once more, as its female refit, each whole model some add-on wears male only.
fn with_female_refits(entries: Vec<GamebryoNifEntry>, worn_models: &HashMap<String, LegacyWornModel>) -> Vec<GamebryoNifEntry> {
    let refits: Vec<GamebryoNifEntry> = entries
        .iter()
        .filter(|entry| entry.power_armor_piece.is_none() && worn_of(worn_models, entry).female_refit)
        .map(|entry| GamebryoNifEntry { female_refit: true, ..entry.clone() })
        .collect();
    entries.into_iter().chain(refits).collect()
}

/// `<stem>_femalefit.nif` beside the model; the record pass names it by the same rule (`armor_hand_slots::female_refit_model_path`).
fn female_refit_model_path(output: &Path) -> PathBuf {
    let stem = output.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    output.with_file_name(format!("{stem}_femalefit.nif"))
}

fn power_armor_skeleton(human: &Path) -> Option<PathBuf> {
    Some(human.parent()?.parent()?.parent()?.join("powerarmor").join("characterassets").join("skeleton.nif"))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct LegacyWornModel {
    /// Worn in a head slot: a rigid one is hung on the head.
    pub head: bool,
    pub female: bool,
    /// Some add-on wears it as its male model only: it is also fitted to the female FO4 body and head as `<stem>_femalefit.nif`.
    pub female_refit: bool,
    /// Worn only by children: its head share takes the child head's frame, and it is fitted to FO4's child body and neck.
    pub child: bool,
    /// Worn only by converted creatures: it stays skinned to their own skeleton. Read by the Skyrim stage only.
    pub creature: bool,
}

#[derive(serde::Deserialize)]
struct LegacyWornModelRow {
    model: String,
    #[serde(flatten)]
    worn: LegacyWornModel,
}

/// `Meshes\`-relative, lowercase, backslashes, without the per-game asset root: how a model path
/// (a record names the rooted output) and a NIF entry (the source path) are matched.
pub(crate) fn model_key(path: &str) -> String {
    let mut path = path.trim_end_matches('\0').trim().replace('/', "\\").to_ascii_lowercase().trim_start_matches('\\').to_string();
    for prefix in ["data\\", "meshes\\"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            path = rest.to_string();
        }
    }
    strip_legacy_asset_root(&path).to_string()
}

pub(crate) fn load_worn_models(mod_path: &Path) -> Result<HashMap<String, LegacyWornModel>, PhaseError> {
    let path = mod_path.join(LEGACY_WORN_MODELS_FILE);
    let bytes = match source_vfs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(PhaseError::BadParams(format!("read {}: {error}", path.display()))),
    };
    let rows: Vec<LegacyWornModelRow> =
        serde_json::from_slice(&bytes).map_err(|error| PhaseError::BadParams(format!("{}: {error}", path.display())))?;
    Ok(rows.into_iter().map(|row| (model_key(&row.model), row.worn)).collect())
}

pub(crate) fn load_material_swaps(mod_path: &Path) -> Result<HashMap<String, Vec<MaterialSwap>>, PhaseError> {
    let path = mod_path.join(LEGACY_MATERIAL_SWAPS_FILE);
    let bytes = match source_vfs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(PhaseError::BadParams(format!("read {}: {error}", path.display()))),
    };
    let swaps: Vec<MaterialSwap> =
        serde_json::from_slice(&bytes).map_err(|error| PhaseError::BadParams(format!("{}: {error}", path.display())))?;
    let mut by_model: HashMap<String, Vec<MaterialSwap>> = HashMap::new();
    for swap in swaps {
        by_model.entry(model_key(&swap.model)).or_default().push(swap);
    }
    Ok(by_model)
}

#[derive(Default)]
struct GamebryoNifAgg {
    assets_written: u32,
    items_failed: u32,
    report_warnings: u32,
    error_messages: Vec<String>,
    warning_messages: Vec<String>,
    stairs_meshes: u32,
    stairs_missing: u32,
    collision_oversized: u32,
    cancelled: bool,
    /// Milliseconds by step, summed over the stage's NIFs (worker time).
    step_ms: BTreeMap<String, f64>,
    slowest: Option<(f64, String, Vec<(String, f64)>)>,
}

impl GamebryoNifAgg {
    fn add(&mut self, source_path: &str, result: Result<ConvertFileReport, ConversionError>) {
        match result {
            Ok(report) => {
                self.assets_written += 1;
                self.stairs_meshes += u32::from(report.legacy_source_stairs);
                self.stairs_missing += u32::from(report.legacy_stairs_missing);
                self.collision_oversized += u32::from(report.legacy_collision_oversized);
                for (step, ms) in &report.timings_ms {
                    *self.step_ms.entry(step.clone()).or_default() += ms;
                }
                let job_ms = report.timings_ms.iter().find(|(step, _)| step == "job").map_or(0.0, |(_, ms)| *ms);
                if self.slowest.as_ref().is_none_or(|(slowest, ..)| job_ms > *slowest) {
                    self.slowest = Some((job_ms, source_path.to_string(), report.timings_ms.clone()));
                }
                self.report_warnings += report.warnings.len() as u32;
                self.warning_messages.extend(
                    report
                        .warnings
                        .into_iter()
                        .map(|warning| format!("Gamebryo NIF warning {source_path}: {warning}")),
                );
            }
            Err(error) => {
                self.items_failed += 1;
                self.error_messages
                    .push(format!("Gamebryo NIF failed {source_path}: {error}"));
            }
        }
    }

    /// The stage's steps as timing rows, in worker seconds like `:budget` (so they sum past the stage's wall time), and its slowest NIF.
    /// A step `a:b` hangs under `a`; steps under 0.1 s are left out.
    fn record_step_times(&self, ctx: &PhaseCtx<'_>) {
        const STAGE: &str = "convert_gamebryo_nifs";
        let row = |step: &str, ms: f64, mut fields: Vec<(String, JsonValue)>| {
            let parent = step.rsplit_once(':').map_or_else(|| STAGE.to_string(), |(parent, _)| format!("{STAGE}:{parent}"));
            fields.push(("parent".into(), JsonValue::from(parent)));
            fields.push(("unit".into(), JsonValue::from("worker_seconds")));
            ctx.run.event_tx.timing(format!("{STAGE}:{step}"), ms / 1000.0, fields);
        };
        for (step, ms) in self.step_ms.iter().filter(|(_, ms)| **ms >= 100.0) {
            row(step, *ms, Vec::new());
        }
        let Some((job_ms, path, steps)) = &self.slowest else { return };
        let mut steps: Vec<&(String, f64)> = steps.iter().filter(|(step, ms)| step != "job" && *ms >= 0.05 * job_ms).collect();
        steps.sort_by(|left, right| right.1.total_cmp(&left.1));
        let steps: serde_json::Map<String, JsonValue> =
            steps.into_iter().map(|(step, ms)| (step.clone(), JsonValue::from(ms / 1000.0))).collect();
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: STAGE,
            level: LogLevel::Info,
            message: format!("{STAGE}: slowest NIF {path}: {:.1} s, steps {}", job_ms / 1000.0, JsonValue::Object(steps.clone())),
        });
        row("slowest_nif", *job_ms, vec![("path".into(), JsonValue::from(path.as_str())), ("step_seconds".into(), JsonValue::Object(steps))]);
    }
}

#[derive(Default)]
struct MaterialOwners([Mutex<HashMap<String, usize>>; 32]);

impl MaterialOwners {
    // Sink writes and texture encodes must serialize for a shared output, case aliases included.
    fn lock_path(&self, key: &str) -> MutexGuard<'_, HashMap<String, usize>> {
        let shard = rustc_hash::FxBuildHasher.hash_one(key) as usize % self.0.len();
        self.0[shard].lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct GamebryoStage<'s> {
    mod_path: &'s Path,
    source_game: &'s str,
    target_game: &'s str,
    material_root: &'s str,
    convert_options: ConvertFileOptions,
    /// blake3 of the stage params without the entry list.
    stage_key: [u8; 32],
    reporter: &'s ProgressReporter,
    /// Synthesized BGSM path key -> plan index of the entry whose bytes it holds.
    material_owners: MaterialOwners,
    material_swaps: HashMap<String, Vec<MaterialSwap>>,
    source_textures: SourceTextures,
    worn_models: HashMap<String, LegacyWornModel>,
    additive_copies: AdditiveCopies,
    vehicles: Option<Vehicles>,
    destructible: Option<Destructible>,
}

/// Lowercase `_fo4additive` copy path -> whether that copy exists, or why it could not be written.
type AdditiveCopies = Mutex<HashMap<String, Arc<OnceLock<Result<bool, String>>>>>;

/// Where one job writes: the sink, as `by`; `rank` decides which entry's bytes a shared material keeps.
struct JobOutputs<'a> {
    sink: &'a Sink,
    by: JobRef,
    material_owners: &'a MaterialOwners,
    rank: usize,
    /// None leaves additive textures alone: only FO3/FNV are approved for the gamma-alpha copies.
    additive_copies: Option<&'a AdditiveCopies>,
    steps: RefCell<BTreeMap<&'static str, f64>>,
    /// The stage's vehicle cuts and this mesh's [`vehicles::mesh_key`]: keeps it if a cut reads it.
    vehicle: Option<(&'a Vehicles, String)>,
    destructible: Option<(&'a Destructible, String)>,
}

impl JobOutputs<'_> {
    fn step(&self, step: &'static str) -> StepClock<'_> {
        StepClock { steps: &self.steps, step, started: Instant::now() }
    }
}

struct StepClock<'a> {
    steps: &'a RefCell<BTreeMap<&'static str, f64>>,
    step: &'static str,
    started: Instant,
}

impl Drop for StepClock<'_> {
    fn drop(&mut self) {
        *self.steps.borrow_mut().entry(self.step).or_default() += self.started.elapsed().as_secs_f64() * 1000.0;
    }
}

/// One `nif_paths` entry: convert, synthesize its BGSMs (each written once per run), publish the NIF and hand it to the sink.
struct GamebryoNifJob<'s> {
    stage: &'s GamebryoStage<'s>,
    entry: GamebryoNifEntry,
    input_bytes: u64,
    plan_index: usize,
}

impl GamebryoNifJob<'_> {
    fn material_swaps(&self) -> &[MaterialSwap] {
        let model = self.entry.output_subpath.as_deref().unwrap_or(&self.entry.source_path);
        self.stage.material_swaps.get(&model_key(model)).map_or(&[], Vec::as_slice)
    }

    fn worn(&self) -> LegacyWornModel {
        worn_of(&self.stage.worn_models, &self.entry)
    }
}

fn worn_of(worn_models: &HashMap<String, LegacyWornModel>, entry: &GamebryoNifEntry) -> LegacyWornModel {
    let model = entry.output_subpath.as_deref().unwrap_or(&entry.source_path);
    worn_models.get(&model_key(model)).or_else(|| worn_models.get(&model_key(&entry.source_path))).copied().unwrap_or_default()
}

type GamebryoNifOut = Result<(ConvertFileReport, (PathBuf, FinalNifDependencies)), ConversionError>;

impl AssetJob for GamebryoNifJob<'_> {
    const KIND: JobKind = JobKind::Nif;
    type Out = GamebryoNifOut;

    fn key(&self) -> JobKey {
        let params = format!(
            "gamebryo|{}|{:?}|{:?}|{}|{:?}|{:?}|{:?}|{}",
            self.entry.source_path,
            self.entry.output_subpath,
            self.entry.weapon_role,
            self.entry.oblivion_ground_model,
            self.material_swaps(),
            self.worn(),
            self.entry.power_armor_piece,
            self.entry.female_refit
        );
        let inputs = [self.stage.stage_key, regen_core::jobs::input_fingerprint(Path::new(&self.entry.resolved_path))];
        JobKey::new(Self::KIND, params.as_bytes(), &inputs)
    }

    fn estimate(&self) -> u64 {
        Self::KIND.estimate(self.input_bytes)
    }

    fn run(&self, cx: &JobCx<'_>) -> Result<GamebryoNifOut, ItemFailure> {
        let stage = self.stage;
        stage.reporter.set_item(self.entry.source_path.clone());
        Ok(convert_entry(
            &self.entry,
            stage.mod_path,
            stage.source_game,
            stage.target_game,
            stage.material_root,
            &JobOutputs {
                sink: cx.sink(),
                by: cx.by(),
                material_owners: &stage.material_owners,
                rank: self.plan_index,
                additive_copies: matches!(stage.source_game, "fnv" | "fo3").then_some(&stage.additive_copies),
                steps: RefCell::default(),
                vehicle: stage.vehicles.as_ref().map(|cuts| (cuts, vehicles::mesh_key(&self.entry.source_path))),
                destructible: stage.destructible.as_ref().map(|cuts| (cuts, vehicles::mesh_key(&self.entry.source_path))),
            },
            &stage.convert_options,
            self.material_swaps(),
            &stage.source_textures,
            self.worn(),
        ))
    }
}

pub struct ConvertGamebryoNifsPhase;

impl Phase for ConvertGamebryoNifsPhase {
    fn name(&self) -> &'static str {
        "convert_gamebryo_nifs"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let worn_models = load_worn_models(ctx.mod_path)?;
        let entries = with_female_refits(with_power_armor_pieces(parse_nif_entries(ctx.params)?, &load_power_armor_models(ctx.mod_path)?), &worn_models);
        let asset_root = legacy_asset_root(ctx.run.source.as_str());
        let material_root = normalize_material_root(
            ctx.params
                .get("material_out_rel")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| PhaseError::BadParams("missing material_out_rel".into()))?,
        )?;
        let material_root = match asset_root {
            Some(root) => rooted_data_path(&material_root, root).into_owned(),
            None => material_root,
        };
        let total = entries.len() as u32;
        let jobs_core = outputs::job_core(ctx);
        let reporter = ProgressReporter::new("convert_gamebryo_nifs", total, ctx.run.event_tx.clone());
        let mut stage_params = ctx.params.clone();
        if let Some(map) = stage_params.as_object_mut() {
            map.remove("nif_paths");
            // The handoff leaves mesh and material job keys stable.
            map.remove("capture_source_texture_refs");
        }
        let stage = GamebryoStage {
            mod_path: ctx.mod_path,
            source_game: ctx.run.source.as_str(),
            target_game: ctx.run.target.as_str(),
            material_root: &material_root,
            convert_options: ConvertFileOptions {
                capture_source_texture_refs: matches!(ctx.run.source.as_str(), "fnv" | "fo3")
                    && ctx.params["capture_source_texture_refs"].as_bool().unwrap_or(false)
                    && ctx.run.asset_jobs.is_some()
                    && jobs_core.source_nif_texture_refs.lock().unwrap().is_some(),
                ..parse_convert_options(ctx.params)?
            },
            stage_key: *blake3::hash(stage_params.to_string().as_bytes()).as_bytes(),
            reporter: &reporter,
            material_owners: MaterialOwners::default(),
            material_swaps: load_material_swaps(ctx.mod_path)?,
            source_textures: SourceTextures {
                // Every legacy texture moves under the run's root (one pass at the end), relocated or not.
                relocated: if asset_root.is_some() { HashSet::new() } else { ctx.run.relocation_members.clone() },
                namespace: crate::run::base_asset_namespace_for_run(ctx.run),
                root: asset_root,
                ..SourceTextures::of_run(ctx, entries.iter().map(|entry| entry.resolved_path.as_str()))
            },
            worn_models,
            additive_copies: Mutex::default(),
            vehicles: match ctx.run.target.as_str().eq_ignore_ascii_case("fo4").then(|| Vehicles::load(ctx.run.source.as_str())).flatten().transpose() {
                Ok(cuts) => cuts,
                Err(error) => {
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: "convert_gamebryo_nifs",
                        level: LogLevel::Warn,
                        message: format!("convert_gamebryo_nifs: {} vehicles skipped: {error}", ctx.run.source.as_str()),
                    });
                    None
                }
            },
            destructible: match ctx.run.target.as_str().eq_ignore_ascii_case("fo4").then(|| Destructible::load(ctx.run.source.as_str())).flatten().transpose() {
                Ok(cuts) => cuts,
                Err(error) => {
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: "convert_gamebryo_nifs",
                        level: LogLevel::Warn,
                        message: format!("convert_gamebryo_nifs: {} destructibles skipped: {error}", ctx.run.source.as_str()),
                    });
                    None
                }
            },
        };
        let workers = ctx.run.config.conversion_workers;
        let jobs: Vec<GamebryoNifJob<'_>> = crate::worker_pool::install(workers, || {
            entries
                .into_par_iter()
                .enumerate()
                .map(|(plan_index, entry)| {
                    let input_bytes = source_vfs::len(&entry.resolved_path).unwrap_or(0);
                    GamebryoNifJob { stage: &stage, entry, input_bytes, plan_index }
                })
                .collect()
        })
        .map_err(|err| PhaseError::Internal(format!("rayon pool error: {err}")))?;
        let runner = Jobs { workers, budget: &jobs_core.budget, sink: &jobs_core.sink, gpu: None, cancel: ctx.cancel };
        let results = runner.run_with(&jobs, || reporter.inc(1));
        reporter.finish();
        let mut agg = GamebryoNifAgg::default();
        let mut source_texture_refs = crate::phase::nif_texture_discovery::SourceNifTextureRefs::new();
        for (job, result) in jobs.iter().zip(results) {
            match result {
                Ok(Ok((mut report, (path, dependencies)))) => {
                    if let Some(mut refs) = report.source_texture_refs.take() {
                        stage.source_textures.extend_with_relocated(&mut refs);
                        source_texture_refs.insert(job.entry.resolved_path.clone(), refs);
                    }
                    ctx.run.output_nif_dependencies.insert(&path, dependencies);
                    agg.add(&job.entry.source_path, Ok(report));
                }
                Ok(Err(error)) => agg.add(&job.entry.source_path, Err(error)),
                Err(ItemFailure::Failed(error)) => agg.add(&job.entry.source_path, Err(error.into())),
                Err(ItemFailure::Cancelled) => agg.cancelled = true,
            }
        }
        drop(jobs);
        if let Some(cuts) = &stage.vehicles
            && !agg.cancelled
        {
            for (warning, message) in cuts.cut_all(&jobs_core.sink, workers) {
                let level = if warning { LogLevel::Warn } else { LogLevel::Info };
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: "convert_gamebryo_nifs", level, message: format!("convert_gamebryo_nifs: {message}") });
            }
        }
        if let Some(cuts) = &stage.destructible
            && !agg.cancelled
        {
            for (warning, message) in cuts.cut_all(&jobs_core.sink, workers, &ctx.run.config.output_plugin_name) {
                let level = if warning { LogLevel::Warn } else { LogLevel::Info };
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: "convert_gamebryo_nifs", level, message: format!("convert_gamebryo_nifs: {message}") });
            }
        }
        if let Err(error) = regen_core::sink::store_receipts(ctx.mod_path, &jobs_core.sink.receipts()) {
            agg.items_failed += 1;
            agg.error_messages.push(format!("convert_gamebryo_nifs: receipt store: {error}"));
        }

        if agg.cancelled {
            return Err(PhaseError::Cancelled);
        }
        if !source_texture_refs.is_empty()
            && let Some(pending) = jobs_core.source_nif_texture_refs.lock().unwrap().as_mut()
        {
            pending.extend(source_texture_refs);
        }
        agg.record_step_times(ctx);
        emit_messages(
            &ctx.run.event_tx,
            LogLevel::Warn,
            agg.warning_messages,
            "additional Gamebryo NIF warnings",
        );
        emit_messages(
            &ctx.run.event_tx,
            LogLevel::Error,
            agg.error_messages,
            "additional Gamebryo NIF failures",
        );
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "convert_gamebryo_nifs",
            level: LogLevel::Info,
            message: format!(
                "convert_gamebryo_nifs: converted={}, failed={}, stairs meshes={} (unclimbable={}), oversized collision={}",
                agg.assets_written,
                agg.items_failed,
                agg.stairs_meshes,
                agg.stairs_missing,
                agg.collision_oversized
            ),
        });

        Ok(PhaseReport {
            assets_written: agg.assets_written,
            warnings: agg.report_warnings + agg.items_failed,
            items_failed: agg.items_failed,
            ..Default::default()
        })
    }
}

fn parse_nif_entries(params: &JsonValue) -> Result<Vec<GamebryoNifEntry>, PhaseError> {
    let entries = params
        .get("nif_paths")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| PhaseError::BadParams("missing nif_paths".into()))?;
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let source_path = entry
                .get("source_path")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| {
                    PhaseError::BadParams(format!(
                        "nif_paths[{index}].source_path missing or not a string"
                    ))
                })?
                .to_string();
            let resolved_path = entry
                .get("resolved_path")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let output_subpath = entry
                .get("output_subpath")
                .and_then(JsonValue::as_str)
                .map(str::to_string);
            let weapon_role = entry
                .get("weapon_role")
                .and_then(JsonValue::as_str)
                .map(str::to_string);
            Ok(GamebryoNifEntry {
                source_path,
                resolved_path,
                output_subpath,
                weapon_role,
                oblivion_ground_model: entry.get("oblivion_ground_model").and_then(JsonValue::as_bool).unwrap_or(false),
                power_armor_piece: None,
                female_refit: false,
            })
        })
        .collect()
}

fn convert_entry(
    entry: &GamebryoNifEntry,
    mod_path: &Path,
    source_game: &str,
    target_game: &str,
    material_root: &str,
    outputs: &JobOutputs<'_>,
    convert_options: &ConvertFileOptions,
    material_swaps: &[MaterialSwap],
    source_textures: &SourceTextures,
    worn: LegacyWornModel,
) -> GamebryoNifOut {
    let source = Path::new(&entry.resolved_path);
    if !source_vfs::is_file(&source) {
        return Err(ConversionError::InvalidData(format!("NIF not found: {}", entry.resolved_path)));
    }
    let mut output = nif_output_path(mod_path, &entry.source_path, entry.output_subpath.as_deref(), source_textures.root)?;
    if entry.oblivion_ground_model {
        output.set_file_name(format!("{}_ground.nif", output.file_stem().unwrap().to_string_lossy()));
    }
    let piece = entry.power_armor_piece;
    if let Some(piece) = piece {
        output = power_armor_model_path(&output, piece);
    }
    if entry.female_refit {
        output = female_refit_model_path(&output);
    }
    // A frame piece is skinned whole onto the power armor skeleton; an arm piece also gets a first-person model on its skeleton.
    let convert_options = ConvertFileOptions {
        weapon_role: entry.weapon_role.clone(),
        oblivion_ground_model: entry.oblivion_ground_model,
        rigid_headgear: worn.head && piece.is_none(),
        female_model: (worn.female || entry.female_refit) && piece.is_none(),
        child_model: worn.child && piece.is_none(),
        emit_first_person: convert_options.emit_first_person
            && !entry.oblivion_ground_model
            && piece.is_none_or(|piece| matches!(piece, PowerArmorPiece::LeftArm | PowerArmorPiece::RightArm)),
        power_armor_piece: piece,
        target_skeleton: match piece {
            Some(_) => convert_options.target_skeleton.as_deref().and_then(power_armor_skeleton),
            None => convert_options.target_skeleton.clone(),
        },
        ..convert_options.clone()
    };
    let started = Instant::now();
    let mut result = convert_entry_staged(
        source,
        &output,
        mod_path,
        source_game,
        target_game,
        material_root,
        outputs,
        &convert_options,
        material_swaps,
        source_textures,
    );
    match &mut result {
        Ok((report, _)) => {
            // The converter's steps hang under `convert`; its `save` spans three of them.
            report.timings_ms.retain(|(step, _)| step != "save");
            for (step, _) in &mut report.timings_ms {
                *step = if step == "total" { "convert".to_string() } else { format!("convert:{step}") };
            }
            report.timings_ms.extend(outputs.steps.take().into_iter().map(|(step, ms)| (step.to_string(), ms)));
            report.timings_ms.push(("job".to_string(), started.elapsed().as_secs_f64() * 1000.0));
        }
        Err(_) => {
            let _ = std::fs::remove_file(&output);
        }
    }
    result
}

fn convert_entry_staged(
    source: &Path,
    output: &Path,
    mod_path: &Path,
    source_game: &str,
    target_game: &str,
    material_root: &str,
    outputs: &JobOutputs<'_>,
    convert_options: &ConvertFileOptions,
    material_swaps: &[MaterialSwap],
    source_textures: &SourceTextures,
) -> GamebryoNifOut {
    let parent = output
        .parent()
        .ok_or_else(|| ConversionError::Missing(format!("NIF output has no parent: {}", output.display())))?;
    std::fs::create_dir_all(parent)
        .map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    let prefix = format!(
        ".{}.",
        output
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("gamebryo_nif")
    );
    let staged = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|error| ConversionError::context(format!("stage {}: {error}", output.display()), error))?
        .into_temp_path();
    let (report, converted) = convert_nif_file_for_materials(
        source,
        staged.as_ref(),
        source_game,
        target_game,
        &ConvertFileOptions { emit_first_person: false, ..convert_options.clone() },
    )
    .map_err(ConversionError::external)?;
    if !report.supported || !report.errors.is_empty() {
        let message = if report.errors.is_empty() {
            format!("unsupported {source_game} -> {target_game} conversion")
        } else {
            report.errors.join("; ")
        };
        return Err(if report.supported { ConversionError::InvalidData(message) } else { ConversionError::Unsupported(message) });
    }
    let source_root = source_data_root(source);
    let materials = outputs.step("materials");
    let load = outputs.step("materials:load");
    let mut nif = converted.ok_or_else(|| ConversionError::Missing("converted NIF".to_string()))?;
    let source_nif = if material_swaps.is_empty() { None } else { Some(NifFile::load(source.to_path_buf()).map_err(ConversionError::external)?) };
    drop(load);
    bake_dark_layers(&mut nif, &report.dark_bakes, source_root.as_deref(), mod_path, outputs, source_textures)?;
    let swaps = source_nif.as_ref().map(|source| swap_targets(source, material_swaps)).unwrap_or_default();
    let dependencies = synthesize_nif_materials(
        &mut nif,
        staged.as_ref(),
        mod_path,
        material_root,
        outputs,
        source_root.as_deref(),
        &swaps,
        source_textures,
    )?;
    drop(materials);
    let publish = outputs.step("publish");
    staged
        .persist(output)
        .map_err(|error| ConversionError::context(format!("publish staged NIF {}: {}", output.display(), error.error), error.error))?;
    let captured = outputs.vehicle.as_ref().map_or(Ok(()), |(cuts, key)| cuts.capture(key, output));
    let captured = captured.and(outputs.destructible.as_ref().map_or(Ok(()), |(cuts, key)| cuts.capture(key, output)));
    if let Err(error) = crate::phase::nifs::outputs::adopt(outputs.sink, output, outputs.by) {
        let _ = std::fs::remove_file(output);
        return Err(ConversionError::context(format!("register {}: {error}", output.display()), error));
    }
    drop(publish);
    let mut report = report;
    if let Err(error) = captured {
        report.warnings.push(error);
    }
    let _first_person = outputs.step("first_person");
    // The first-person model is cut from the published file, not from `nif`: the cut must start from values at the stored precision.
    let has_arm_bones = first_person_requested(convert_options) && nif_core_native::skin::first_person::has_arm_bones(&nif);
    drop(nif);
    if report.rigid_shield {
        let nif = NifFile::load(output.to_path_buf()).map_err(ConversionError::external)?;
        if let Some(path) = nif_core_native::skin::first_person::emit(&nif, output, None).map_err(ConversionError::external)? {
            crate::phase::nifs::outputs::adopt(outputs.sink, Path::new(&path), outputs.by)?;
            report.emitted_first_person = Some(path);
        }
    } else if first_person_requested(convert_options) {
        emit_first_person_outfit(output, has_arm_bones, convert_options, outputs, &mut report)?;
    }
    if convert_options.power_armor_piece.is_some_and(|piece| piece != PowerArmorPiece::Helmet) {
        emit_power_armor_ground_model(output, outputs, &mut report)?;
    }
    Ok((report, (output.to_path_buf(), dependencies)))
}

/// `<piece>_go.nif` beside a published frame body piece: the piece armor's world model, named by the same rule as `frame_power_armor`.
/// The helmet keeps its legacy one.
fn emit_power_armor_ground_model(output: &Path, outputs: &JobOutputs<'_>, report: &mut ConvertFileReport) -> Result<(), ConversionError> {
    let worn = NifFile::load(output.to_path_buf()).map_err(ConversionError::external)?;
    let name = format!("{}_go", output.file_stem().unwrap_or_default().to_string_lossy());
    let mut ground = nif_core_native::skin_retarget::power_armor_ground_model(&worn, &name)
        .map_err(|error| ConversionError::InvalidData(format!("{}: ground model: {error}", output.display())))?;
    let path = output.with_file_name(format!("{name}.nif"));
    outputs::save_nif(&mut ground, &path)?;
    crate::phase::nifs::outputs::adopt(outputs.sink, &path, outputs.by)?;
    report.changes.push("Emitted power armor piece ground model".to_string());
    Ok(())
}

/// FNV/FO3 have no first-person armour meshes; FO4 needs one per ARMA (`MOD4`/`MOD5`). Requested for translated human skins only;
/// creatures keep their own rig.
fn first_person_requested(options: &ConvertFileOptions) -> bool {
    options.emit_first_person
        && matches!(options.skin_policy, nif_core_native::skin::LegacySkinPolicy::TranslateSkeleton)
        && options.target_skeleton.is_some()
}

fn first_person_skeleton_path(third_person: &Path) -> Option<PathBuf> {
    Some(third_person.parent()?.parent()?.join("_1stperson").join("characterassets").join("skeleton.nif"))
}

/// Writes `<stem>_1stPerson.nif` (a power armor arm piece's `<stem>_1st.nif`) beside the published outfit when it has arm geometry;
/// the legacy ARMA's `MOD4`/`MOD5` name that path.
fn emit_first_person_outfit(
    output: &Path,
    has_arm_bones: bool,
    options: &ConvertFileOptions,
    outputs: &JobOutputs<'_>,
    report: &mut ConvertFileReport,
) -> Result<(), ConversionError> {
    let Some(skeleton_path) = options.target_skeleton.as_deref().and_then(first_person_skeleton_path) else { return Ok(()) };
    // One parse per stage: every model of it asks for the same skeleton.
    let skeleton = match options.reference_nifs.load(&skeleton_path) {
        Ok(skeleton) => skeleton,
        Err(error) => {
            report.warnings.push(format!("first-person outfit skipped: load {}: {error}", skeleton_path.display()));
            return Ok(());
        }
    };
    if !has_arm_bones {
        return Ok(());
    }
    let third_person = NifFile::load(output.to_path_buf()).map_err(ConversionError::external)?;
    let first_person = match options.power_armor_piece {
        Some(_) => nif_core_native::skin::first_person::power_armor_arm_first_person(&third_person, &skeleton),
        None => nif_core_native::skin::first_person::outfit_first_person(&third_person, &skeleton),
    };
    let Some(mut first_person) = first_person else { return Ok(()) };
    let file = output.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let path = output.with_file_name(match options.power_armor_piece {
        // A power armor piece's model rides its object mod, whose first-person model the engine finds by the `_1st` suffix.
        Some(_) => format!("{}_1st.nif", output.file_stem().unwrap_or_default().to_string_lossy()),
        None => nif_core_native::skin::first_person::first_person_model_path(&file),
    });
    outputs::save_nif(&mut first_person, &path)?;
    crate::phase::nifs::outputs::adopt(outputs.sink, &path, outputs.by)?;
    report.emitted_first_person = Some(path.to_string_lossy().into_owned());
    report.changes.push("Emitted first-person outfit model".to_string());
    Ok(())
}

fn parse_convert_options(params: &JsonValue) -> Result<ConvertFileOptions, PhaseError> {
    let optional_path = |key: &str| {
        params
            .get(key)
            .and_then(JsonValue::as_str)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    Ok(ConvertFileOptions {
        skin_policy: crate::api::skin_policy_from_phase_params(params)
            .map_err(|error| PhaseError::BadParams(error.to_string()))?,
        translation_maps_dir: optional_path("translation_maps_dir"),
        target_skeleton: optional_path("target_skeleton"),
        auto_skin_reference_body: optional_path("auto_skin_reference_body"),
        emit_first_person: params
            .get("emit_first_person")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
        first_person_reference: optional_path("first_person_reference"),
        morph_weight_cap: params
            .get("morph_weight_cap")
            .and_then(JsonValue::as_f64)
            .map(|value| value as f32)
            .unwrap_or(0.5),
        addon_index_map: crate::phase::nifs::parse_addon_index_map(params)?,
        ..ConvertFileOptions::default()
    })
}

// Shader flag bits, as in nif_core's Skyrim/FO4 BSLightingShaderProperty.
pub(crate) const SLSF1_SPECULAR: u64 = 1 << 0;
pub(crate) const SLSF1_ENVIRONMENT_MAPPING: u64 = 1 << 7;
const SLSF1_CAST_SHADOWS: u64 = 1 << 9;
pub(crate) const SLSF1_OWN_EMIT: u64 = 1 << 22;
pub(crate) const SLSF1_DECAL: u64 = 1 << 26;
pub(crate) const SLSF1_DYNAMIC_DECAL: u64 = 1 << 27;
pub(crate) const SLSF1_SKIN_TINT: u64 = 1 << 21;
pub(crate) const SLSF1_FACE: u64 = 1 << 10;
pub(crate) const SLSF1_EYE_ENVIRONMENT: u64 = 1 << 17;
pub(crate) const SLSF1_HAIR: u64 = 1 << 18;
const BSLSP_SHADER_TYPE_GLOW: u64 = 2;
pub(crate) const SLSF2_NO_FADE: u64 = 1 << 3;
pub(crate) const SLSF2_DOUBLE_SIDED: u64 = 1 << 4;
pub(crate) const SLSF2_GLOW_MAP: u64 = 1 << 6;
pub(crate) const SLSF2_TREE_ANIM: u64 = 1 << 29;

/// Everything about one BSLightingShaderProperty that affects the FO4 material: specs that differ in flags or scalars must hash differently.
#[derive(Debug, Clone, Default)]
pub(crate) struct GamebryoMaterialSpec {
    pub(crate) textures: Vec<String>,
    pub(crate) flags_1: u64,
    pub(crate) flags_2: u64,
    pub(crate) specular_color: Option<[f32; 3]>,
    pub(crate) specular_strength: f32,
    pub(crate) smoothness: f32,
    pub(crate) environment_map_scale: f32,
    pub(crate) texture_clamp_mode: u64,
    pub(crate) alpha_test_ref: u8,
    pub(crate) alpha_test: bool,
    /// `NiAlphaProperty` source and destination blend factors; None keeps opaque materials' names.
    pub(crate) alpha_blend: Option<(u32, u32)>,
    pub(crate) two_sided: bool,
    pub(crate) tree: bool,
    /// `[u offset, v offset, u scale, v scale]`; None is the identity and stays out of the hash so untransformed materials keep their names.
    pub(crate) uv_transform: Option<[f32; 4]>,
    pub(crate) emissive_color: Option<[f32; 3]>,
    pub(crate) emissive_mult: f32,
    pub(crate) emissive_animated: bool,
    /// `NiMaterialProperty` alpha; only a BGEM reads it, the opaque BGSM path ignores it.
    pub(crate) material_alpha: Option<f32>,
}

pub(crate) fn material_spec_hash(spec: &GamebryoMaterialSpec) -> u64 {
    let mut hash = texture_set_hash(&spec.textures);
    let specular_color = spec.specular_color.unwrap_or([1.0; 3]);
    for value in [
        spec.flags_1,
        spec.flags_2,
        u64::from(specular_color[0].to_bits()),
        u64::from(specular_color[1].to_bits()),
        u64::from(specular_color[2].to_bits()),
        u64::from(spec.specular_strength.to_bits()),
        u64::from(spec.smoothness.to_bits()),
        u64::from(spec.environment_map_scale.to_bits()),
        spec.texture_clamp_mode,
        u64::from(spec.alpha_test_ref),
        spec.alpha_test as u64,
        spec.two_sided as u64,
        spec.tree as u64,
    ]
    .into_iter()
    .chain(spec.uv_transform.into_iter().flatten().map(|value| u64::from(value.to_bits())))
    .chain(bgsm_alpha_blend(spec).into_iter().flat_map(|(source, destination)| [u64::from(source), u64::from(destination)]))
    .chain(legacy_emission(spec).into_iter().flat_map(|emission| {
        emission.color.into_iter().chain([emission.mult]).map(|value| u64::from(value.to_bits())).collect::<Vec<_>>()
    }))
    {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    hash
}

fn slot(spec: &GamebryoMaterialSpec, index: usize) -> String {
    spec.textures
        .get(index)
        .map(|path| normalize_texture_slot(path))
        .unwrap_or_default()
}

fn nonempty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

/// The texture engine keys the `_s` output off the `_n` in the normal's stem, so a normal without `_n` yields no `_s` and the slot stays empty.
pub(crate) fn smooth_spec_path(normal: &str) -> String {
    if normal.is_empty() {
        return String::new();
    }
    let Some(stem_end) = normal.rfind('.') else {
        return String::new();
    };
    let (stem, ext) = normal.split_at(stem_end);
    let Some(base) = stem.to_ascii_lowercase().strip_suffix("_n").map(str::len) else {
        return String::new();
    };
    format!("{}_s{ext}", &stem[..base])
}

/// FO4 renders a missing diffuse purple, and some shipped FNV/FO3 meshes name textures no archive has.
const DANGLING_DIFFUSE_FALLBACK: &str = "shared/flatgray01_d.dds";

/// Every source texture of the run, keyed by lowercase file name. Shipped FNV/FO3 meshes name DLC textures at the wrong depth, or drop the
/// `1stperson` prefix of the only copy the DLC packed.
#[derive(Default)]
pub(crate) struct SourceTextures {
    paths: HashSet<String>,
    by_name: HashMap<String, Vec<String>>,
    /// The folders `paths` were found under.
    roots: BTreeSet<PathBuf>,
    /// The run's relocation members and namespace: these textures never ship at their FO4 path.
    relocated: HashSet<String>,
    namespace: String,
    /// The run's per-game asset root (FNV/FO3): every texture the stage names or writes moves under it.
    root: Option<&'static str>,
    /// Fallout 3 only: the textures of the New Vegas conversion it builds on.
    /// shortcut: loose files only; with Delete While Packing a missing glow map is dropped. Read its archive if players miss it.
    new_vegas: Option<PathBuf>,
}

/// Where New Vegas's converted textures sit, relative to `textures`.
const NEW_VEGAS_ROOT: &str = "fnv/";

/// FO4 files the stage names on purpose: the dangling-diffuse fallback and the env-map cubemaps.
fn is_vanilla_texture(relative: &str) -> bool {
    relative.eq_ignore_ascii_case(DANGLING_DIFFUSE_FALLBACK)
        || relative.get(..16).is_some_and(|prefix| prefix.eq_ignore_ascii_case("shared/cubemaps/"))
}

fn is_dds(path: &str) -> bool {
    path.get(path.len().saturating_sub(4)..).is_some_and(|extension| extension.eq_ignore_ascii_case(".dds"))
}

impl SourceTextures {
    fn relocated_path(&self, path: &str) -> Option<String> {
        let relative = normalize_texture_slot(path);
        let key = format!("textures/{}", relative.to_ascii_lowercase());
        // `_s` is written beside its relocated normal and has no source file of its own.
        let relocated = self.relocated.contains(&key)
            || key.strip_suffix("_s.dds").is_some_and(|stem| self.relocated.contains(&format!("{stem}_n.dds")));
        (relocated && !self.namespace.is_empty()).then(|| format!("{}/{relative}", self.namespace))
    }

    /// A texture reference (`textures\x.dds` in a NIF, `x.dds` in a material) under the run's root, in the same form; `None` when it stays.
    fn rooted(&self, path: &str) -> Option<String> {
        let root = self.root?;
        let trimmed = path.trim_end_matches('\0').trim();
        let relative = normalize_texture_slot(trimmed);
        if trimmed.is_empty() || is_vanilla_texture(&relative) || self.new_vegas.is_some() && relative.starts_with(NEW_VEGAS_ROOT) {
            return None;
        }
        let platform = match pc_platform_path(trimmed) {
            // Without a `pc` copy the file the mesh names is the one that ships.
            Cow::Owned(pc) if self.is_dangling(&normalize_texture_slot(&pc)) => Cow::Borrowed(trimmed),
            platform => platform,
        };
        match rooted_relative_path(&platform, "textures", root) {
            Cow::Owned(rooted) => Some(rooted),
            Cow::Borrowed(_) => matches!(platform, Cow::Owned(_)).then(|| platform.to_string()),
        }
    }

    fn root_in_place(&self, path: &mut String) {
        if let Some(rooted) = self.rooted(path) {
            *path = rooted;
        }
    }

    fn output_path(&self, mod_path: &Path, relative: &str) -> PathBuf {
        let textures = mod_path.join("data").join("textures");
        match self.root {
            Some(root) => textures.join(rooted_relative_path(relative, "textures", root).as_ref()),
            None => textures.join(relative),
        }
    }

    fn root_bgsm(&self, material: &mut bgsm::BgsmData) {
        if self.root.is_none() {
            return;
        }
        for path in [&mut material.DiffuseTexture, &mut material.NormalTexture, &mut material.SmoothSpecTexture, &mut material.GreyscaleTexture] {
            self.root_in_place(path);
        }
        for path in [
            &mut material.EnvmapTexture,
            &mut material.GlowTexture,
            &mut material.InnerLayerTexture,
            &mut material.WrinklesTexture,
            &mut material.DisplacementTexture,
            &mut material.SpecularTexture,
            &mut material.LightingTexture,
            &mut material.FlowTexture,
            &mut material.DistanceFieldAlphaTexture,
        ]
        .into_iter()
        .flatten()
        {
            self.root_in_place(path);
        }
    }

    fn root_bgem(&self, material: &mut bgem::BgemData) {
        if self.root.is_none() {
            return;
        }
        for path in [
            &mut material.BaseTexture,
            &mut material.GrayscaleTexture,
            &mut material.EnvmapTexture,
            &mut material.NormalTexture,
            &mut material.EnvmapMaskTexture,
        ] {
            self.root_in_place(path);
        }
        for path in [&mut material.SpecularTexture, &mut material.LightingTexture, &mut material.GlowTexture].into_iter().flatten() {
            self.root_in_place(path);
        }
    }

    fn root_nif(&self, nif: &mut NifFile) {
        if self.root.is_none() {
            return;
        }
        for block in nif.blocks.iter_mut() {
            for value in block.fields.values_mut() {
                self.root_nif_value(value);
            }
        }
    }

    fn root_nif_value(&self, value: &mut NifValue) {
        match value {
            NifValue::String(path) if is_dds(path.trim_end_matches('\0').trim()) => self.root_in_place(path),
            NifValue::Array(values) => values.iter_mut().for_each(|value| self.root_nif_value(value)),
            NifValue::Struct(fields) => fields.values_mut().for_each(|value| self.root_nif_value(value)),
            _ => {}
        }
    }

    /// Every texture the run can read: beside its `models`, in the source and in the extra source folders.
    pub(crate) fn of_run<'a>(ctx: &PhaseCtx<'_>, models: impl Iterator<Item = &'a str>) -> Self {
        Self {
            new_vegas: (ctx.run.source.as_str() == "fo3").then(|| ctx.mod_path.with_file_name("FNV").join("data").join("Textures")),
            ..Self::scan(
                models
                    .filter_map(|model| source_data_root(Path::new(model)))
                    .chain(std::iter::once(ctx.source_extracted_dir.to_path_buf()))
                    .chain(ctx.run.config.additional_source_asset_roots.iter().cloned()),
            )
        }
    }

    fn scan(roots: impl Iterator<Item = PathBuf>) -> Self {
        let mut index = Self { roots: roots.collect(), ..Self::default() };
        for root in index.roots.clone() {
            let textures = root.join("textures");
            for entry in source_vfs::walk_files(&textures) {
                let Ok(relative) = entry.strip_prefix(&textures) else { continue };
                let path = relative.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
                index.add(path);
            }
        }
        index.by_name.values_mut().for_each(|paths| paths.sort_unstable());
        index
    }

    fn add(&mut self, path: String) {
        if self.paths.insert(path.clone()) {
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            self.by_name.entry(name).or_default().push(path);
        }
    }

    /// The file at `path`, one of the indexed paths.
    pub(crate) fn file(&self, path: &str) -> Option<PathBuf> {
        self.roots.iter().map(|root| root.join("textures").join(path)).find(|file| source_vfs::is_file(file))
    }

    pub(crate) fn is_dangling(&self, texture: &str) -> bool {
        !texture.is_empty() && !self.paths.is_empty() && !self.contains(texture) && !is_dark_bake(texture)
    }

    fn contains(&self, path: &str) -> bool {
        self.paths.contains(&path.to_ascii_lowercase())
    }

    /// The one file a dangling reference plausibly meant: same name, or the `1stperson` variant, with more of its folders
    /// in common than any other candidate; the same name breaks a tie, any other tie stays unresolved.
    pub(crate) fn relocate(&self, dangling: &str) -> Option<String> {
        let wanted = dangling.to_ascii_lowercase();
        let (folder, name) = wanted.rsplit_once('/').unwrap_or(("", &wanted));
        let first_person = format!("1stperson{name}");
        let alias = name.strip_prefix("1stperson").map(str::to_string);
        let candidates = [name, &first_person]
            .into_iter()
            .chain(alias.as_deref())
            .filter_map(|candidate| self.by_name.get(candidate))
            .flatten()
            .filter(|path| !path.contains("/normals/"))
            .collect::<BTreeSet<_>>();
        let folders: HashSet<&str> = folder.split('/').collect();
        let scored = candidates.into_iter().map(|path| {
            (path.split('/').filter(|part| folders.contains(part)).count(), path.rsplit('/').next() == Some(name), path)
        });
        let mut best: Option<((usize, bool), &String)> = None;
        let mut tied = false;
        for (shared_folders, same_name, path) in scored {
            let score = (shared_folders, same_name);
            match best {
                Some((top, _)) if score < top => {}
                Some((top, _)) if score == top => tied = true,
                _ => {
                    best = Some((score, path));
                    tied = false;
                }
            }
        }
        best.filter(|_| !tied).map(|(_, path)| path.clone())
    }

    /// Some editions of Fallout 3 lack textures that New Vegas ships unchanged.
    pub(crate) fn new_vegas_copy(&self, dangling: &str) -> Option<String> {
        let copy = format!("{NEW_VEGAS_ROOT}{dangling}");
        self.new_vegas.as_ref()?.join(&copy).is_file().then_some(copy)
    }

    pub(crate) fn new_vegas_file(&self, dangling: &str) -> Option<PathBuf> {
        Some(self.new_vegas.as_ref()?.join(self.new_vegas_copy(dangling)?))
    }

    /// The materials name the file a dangling reference was moved to, so that file has to ship as well.
    fn extend_with_relocated(&self, refs: &mut Vec<String>) {
        let moved = refs
            .iter()
            .map(|path| normalize_texture_slot(path))
            .filter(|path| self.is_dangling(path))
            .filter_map(|path| self.relocate(&path))
            .map(|path| format!("textures/{path}"))
            .collect::<Vec<_>>();
        refs.extend(moved);
    }
}

pub(crate) fn root_nif_textures(nif: &mut NifFile, root: &'static str) {
    SourceTextures { root: Some(root), ..SourceTextures::default() }.root_nif(nif);
}

/// A dark-layer bake this stage wrote (`bake_dark_layers` reverts the ones it could not).
fn is_dark_bake(texture: &str) -> bool {
    texture.get(texture.len().saturating_sub(12)..).is_some_and(|suffix| suffix.eq_ignore_ascii_case("_fo4dark.dds"))
}

fn relocate_dangling_textures(spec: &mut GamebryoMaterialSpec, source_textures: &SourceTextures) {
    for index in 0..spec.textures.len() {
        let texture = slot(spec, index);
        if source_textures.is_dangling(&texture) {
            match source_textures.relocate(&texture) {
                Some(found) => spec.textures[index] = found,
                None if index == 0 => {
                    spec.textures[0] = source_textures.new_vegas_copy(&texture).unwrap_or_else(|| DANGLING_DIFFUSE_FALLBACK.to_string());
                }
                // FO4 adds a missing glow map as flat purple light over the whole surface. Without a map the emissive would light it all.
                None if index == 2 && glow_map_slot(spec).is_some() => match source_textures.new_vegas_copy(&texture) {
                    Some(copy) => spec.textures[2] = copy,
                    None => {
                        spec.textures[2].clear();
                        spec.emissive_color = None;
                    }
                },
                None => {}
            }
        }
    }
}

/// Some source meshes use an `effects/*_e` cubemap as the diffuse. FO4 samples it as a 2D slice, so it becomes the environment map.
fn move_cubemap_diffuse_to_env(spec: &mut GamebryoMaterialSpec, source_root: Option<&Path>) {
    let diffuse = slot(spec, 0);
    let is_cube = diffuse.to_ascii_lowercase().ends_with("_e.dds")
        && source_root.is_some_and(|root| {
            directxtex_native::read_dds_probe(&root.join("textures").join(&diffuse)).is_ok_and(|probe| probe.is_cubemap)
        });
    if !is_cube {
        return;
    }
    spec.textures.resize(spec.textures.len().max(5), String::new());
    if slot(spec, 4).is_empty() {
        spec.textures[4] = diffuse;
    }
    spec.textures[0] = DANGLING_DIFFUSE_FALLBACK.to_string();
    if has_flag_information(spec) {
        spec.flags_1 |= SLSF1_ENVIRONMENT_MAPPING;
    }
}

/// `BSEffectShaderProperty` textures bypass the material table: relocate them in the NIF, and only the
/// source texture falls back, FO4 tolerating an empty greyscale ramp.
fn relocate_effect_shader_textures(nif: &mut NifFile, source_textures: &SourceTextures) -> usize {
    let mut changed = 0;
    for block in nif.blocks.iter_mut().filter(|block| block.type_name == "BSEffectShaderProperty") {
        for field in ["Source Texture", "Greyscale Texture"] {
            let Some(NifValue::String(path)) = block.get_field(field) else { continue };
            let texture = normalize_texture_slot(path);
            if !source_textures.is_dangling(&texture) {
                continue;
            }
            let replacement = source_textures
                .relocate(&texture)
                .or_else(|| source_textures.new_vegas_copy(&texture))
                .or_else(|| (field == "Source Texture").then(|| DANGLING_DIFFUSE_FALLBACK.to_string()));
            if let Some(replacement) = replacement {
                block.set_field(field, NifValue::String(format!("textures\\{}", replacement.replace('/', "\\"))));
                changed += 1;
            }
        }
    }
    changed
}

fn follow_relocated_textures(nif: &mut NifFile, source_textures: &SourceTextures) {
    if source_textures.relocated.is_empty() {
        return;
    }
    let slot = |path: &str| source_textures.relocated_path(path).map(|moved| format!("textures\\{}", moved.replace('/', "\\")));
    for block in nif.blocks.iter_mut() {
        match block.type_name.as_str() {
            "BSShaderTextureSet" => {
                let Some(NifValue::Array(values)) = block.get_field("Textures") else { continue };
                let mut values = values.clone();
                let mut changed = false;
                for value in &mut values {
                    if let NifValue::String(path) = value
                        && let Some(moved) = slot(path)
                    {
                        *path = moved;
                        changed = true;
                    }
                }
                if changed {
                    block.set_field("Textures", NifValue::Array(values));
                }
            }
            "BSEffectShaderProperty" => {
                for field in ["Source Texture", "Greyscale Texture", "Normal Texture", "Env Map Texture", "Env Mask Texture"] {
                    if let Some(NifValue::String(path)) = block.get_field(field)
                        && let Some(moved) = slot(path)
                    {
                        block.set_field(field, NifValue::String(moved));
                    }
                }
            }
            _ => {}
        }
    }
}

/// Replaces a non-cube environment map with a vanilla FO4 cubemap, since FO4 binds that slot as a cube. Returns true when it did.
pub(crate) fn substitute_non_cube_envmap(
    spec: &mut GamebryoMaterialSpec,
    source_root: Option<&Path>,
    material_source_path: &str,
) -> bool {
    if has_flag_information(spec) && spec.flags_1 & SLSF1_ENVIRONMENT_MAPPING == 0 {
        return false;
    }
    let slot_four = slot(spec, 4);
    if slot_four.is_empty() {
        return false;
    }
    // Without a resolvable source root a cube cannot be told from a 2D image, so the authored slot stays.
    let Some(source_root) = source_root else {
        return false;
    };

    let on_disk = source_root.join("textures").join(&slot_four);
    let is_cube = directxtex_native::read_dds_probe(&on_disk)
        .map(|probe| probe.is_cubemap)
        .unwrap_or(false);
    if is_cube {
        return false;
    }

    while spec.textures.len() < 5 {
        spec.textures.push(String::new());
    }
    match materials_native::convert::select_fo4_cubemap(material_source_path) {
        Some((cubemap, scale)) => {
            spec.textures[4] = cubemap.to_string();
            spec.environment_map_scale = scale;
        }
        None => {
            spec.flags_1 &= !SLSF1_ENVIRONMENT_MAPPING;
            spec.textures[4] = String::new();
        }
    }
    true
}

/// FNV/FO3 `BSShaderPPLightingProperty` carries no FO4-style SLSF1 bits, so `Shader Flags 1 == 0` means "no flag information", not
/// "every feature off": deriving booleans from the bits would disable specular and env-mapping on every FNV material. An empty word
/// takes its flags from the texture slots instead.
fn has_flag_information(spec: &GamebryoMaterialSpec) -> bool {
    spec.flags_1 != 0
}

fn uses_environment_mapping(spec: &GamebryoMaterialSpec) -> bool {
    let env = if has_flag_information(spec) {
        spec.flags_1 & SLSF1_ENVIRONMENT_MAPPING != 0
    } else {
        !slot(spec, 4).is_empty()
    };
    env && glow_map_slot(spec).is_none()
}

/// Slot 2 as a glow map. Skin and hair use it for their `_sk`/`_hl` layers, and FNV ships a few misfiled normals
/// there (`_n`), which the texture engine won't write as a glow map.
fn glow_map_slot(spec: &GamebryoMaterialSpec) -> Option<String> {
    if spec.tree || spec.flags_1 & (SLSF1_SKIN_TINT | SLSF1_FACE | SLSF1_HAIR | SLSF1_EYE_ENVIRONMENT) != 0 {
        return None;
    }
    nonempty(slot(spec, 2)).filter(|path| {
        let stem = path.rsplit_once('.').map_or(path.as_str(), |(stem, _)| stem).to_ascii_lowercase();
        !["_sk", "_hl", "_n"].iter().any(|suffix| stem.ends_with(suffix))
    })
}

struct LegacyEmission {
    texture: String,
    color: [f32; 3],
    mult: f32,
}

/// The self-illumination of a FO3/FNV lit shader: slot 2 masks it and `NiMaterialProperty` emissive tints it; without a map, emissive
/// lights the surface through its diffuse. FO4's glow map is not modulated by the diffuse, so a map-less emissive (and an authored `_m`,
/// which the texture engine folds into `_s`) uses the diffuse as the glow map. Emissive colours are gamma-space on both sides; the mult
/// stays linear.
fn legacy_emission(spec: &GamebryoMaterialSpec) -> Option<LegacyEmission> {
    // `ensure_glow_map` put the diffuse there. Unlike an authored glow map it must stay dark while the animation rests at black.
    let diffuse_stands_in = spec.emissive_animated && slot(spec, 2).eq_ignore_ascii_case(&slot(spec, 0));
    let emissive = spec
        .emissive_color
        .filter(|color| diffuse_stands_in || spec.emissive_mult > 0.0 && color.iter().any(|channel| *channel > 0.0));
    let (color, mult) = emissive.map_or(([1.0; 3], 1.0), |color| (color, spec.emissive_mult));
    match glow_map_slot(spec) {
        // shortcut: _m slot-2 masks (15 textures in FNV) glow through the diffuse, unmasked, until they ship as glow files.
        Some(path) if path.to_ascii_lowercase().ends_with("_m.dds") => Some(LegacyEmission { texture: slot(spec, 0), color, mult }),
        Some(texture) => Some(LegacyEmission { texture, color, mult }),
        None if emissive.is_some() && !uses_environment_mapping(spec) && !slot(spec, 0).is_empty() => {
            Some(LegacyEmission { texture: slot(spec, 0), color, mult })
        }
        None => None,
    }
}

/// A legacy lit shader with a blend that FO4's lit path cannot draw.
struct BlendedShader {
    blend: (u32, u32),
    diffuse_file: Option<PathBuf>,
    vertex_alpha: bool,
    surface: Vec<lit_transparency::SurfacePoint>,
}

fn blended_shader(nif: &mut NifFile, shader_id: usize, spec: &GamebryoMaterialSpec, source_root: Option<&Path>) -> Option<BlendedShader> {
    let blend = lit_transparency::effect_blend(spec.alpha_blend, spec.alpha_test, spec.flags_1)
        .filter(|blend| !spec.tree && !nif.get_block(shader_id).is_some_and(|shader| lit_transparency::controllers_need_lit(nif, shader, *blend)))?;
    let diffuse = slot(spec, 0);
    // shortcut: a shader with no flag word cannot be told from hair, so character assets stay lit; drop this once a source sets the Hair flag.
    if !has_flag_information(spec) && diffuse.to_ascii_lowercase().starts_with("characters/") {
        return None;
    }
    let diffuse_file = source_root.map(|root| root.join("textures").join(&diffuse));
    let (vertex_alpha, surface) = lit_transparency::with_shape_geometry(nif, shader_id, |nif| {
        (lit_transparency::shape_has_vertex_alpha(nif, shader_id, spec.flags_1), lit_transparency::shape_surface(nif, shader_id))
    });
    Some(BlendedShader { blend, diffuse_file, vertex_alpha, surface })
}

/// The BGEM a blended legacy lit shader becomes when FO4's lit path cannot draw it; None keeps it lit.
fn legacy_effect_material(nif: &mut NifFile, shader_id: usize, spec: &GamebryoMaterialSpec, source_root: Option<&Path>) -> Option<bgem::BgemData> {
    let BlendedShader { blend, diffuse_file, vertex_alpha, surface } = blended_shader(nif, shader_id, spec, source_root)?;
    let opacity = spec.material_alpha.unwrap_or(1.0);
    if !lit_transparency::shows_through(blend, opacity, diffuse_file.as_deref(), vertex_alpha, &surface) {
        return None;
    }
    let (diffuse, normal) = (slot(spec, 0), slot(spec, 1));
    let [u_offset, v_offset, u_scale, v_scale] = spec.uv_transform.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    Some(lit_transparency::effect_material(&LitEffectInput {
        env_map: uses_environment_mapping(spec).then(|| nonempty(slot(spec, 4)).map(|env| (env, spec.environment_map_scale))).flatten(),
        env_mask: smooth_spec_path(&normal),
        emission: legacy_emission(spec).map(|emission| (emission.color, emission.mult)),
        diffuse,
        normal,
        blend,
        alpha: opacity,
        two_sided: spec.two_sided,
        tile_u: spec.texture_clamp_mode & 0x02 != 0,
        tile_v: spec.texture_clamp_mode & 0x01 != 0,
        uv: [u_offset, v_offset, u_scale, v_scale],
    }))
}

/// `material_spec_hash` ignores a non-decal's blend and alpha, which distinguish effect materials.
fn effect_material_hash(spec: &GamebryoMaterialSpec, material: &bgem::BgemData) -> u64 {
    let header = &material.header;
    [u64::from(header.alpha_blend_mode1), u64::from(header.alpha_blend_mode2), u64::from(header.alpha.to_bits())]
        .into_iter()
        .flat_map(u64::to_le_bytes)
        .fold(material_spec_hash(spec), |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3))
}

/// A BGSM with blend or test overwrites the shape's NiAlphaProperty at load, and FO4's GBuffer pass draws no
/// blended lit shape unless it is a decal, so blending on anything else makes the shape invisible in the world.
fn bgsm_alpha_blend(spec: &GamebryoMaterialSpec) -> Option<(u32, u32)> {
    spec.alpha_blend.filter(|_| spec.flags_1 & (SLSF1_DECAL | SLSF1_DYNAMIC_DECAL) != 0)
}

/// FO4 fills an empty smooth-spec slot with its white default texture, a full-strength mask, so no map means no specular.
fn specular_enabled(spec: &GamebryoMaterialSpec, smooth_spec: &str) -> bool {
    !smooth_spec.is_empty() && (!has_flag_information(spec) || spec.flags_1 & SLSF1_SPECULAR != 0)
}

/// Mean gloss of FO4's bare hands; the converted skin's `_s` has none of its own.
const FO4_SKIN_SMOOTHNESS: f32 = 0.3;

pub(crate) fn fo4_bgsm_from_spec(spec: &GamebryoMaterialSpec) -> bgsm::BgsmData {
    let diffuse = slot(spec, 0);
    let normal = slot(spec, 1);
    let mut material = fo4_bgsm_v2(diffuse, normal.clone());

    material.header.tile_u = spec.texture_clamp_mode & 0x02 != 0;
    material.header.tile_v = spec.texture_clamp_mode & 0x01 != 0;
    material.header.alpha_test = spec.alpha_test;
    if spec.alpha_test {
        material.header.alpha_test_ref = spec.alpha_test_ref;
    }
    // FO4 takes blending from the BGSM, so the NIF's NiAlphaProperty alone leaves a decal opaque.
    if let Some((source, destination)) = bgsm_alpha_blend(spec) {
        material.header.alpha_blend_mode0 = 1;
        material.header.alpha_blend_mode1 = source;
        material.header.alpha_blend_mode2 = destination;
    }
    // Previs takes occluders from this bit, not from alpha; without it a cutout hides what is behind it.
    material.header.non_occluder = spec.alpha_test || spec.alpha_blend.is_some();
    material.header.decal = spec.flags_1 & (SLSF1_DECAL | SLSF1_DYNAMIC_DECAL) != 0;
    material.header.decal_nofade = material.header.decal && spec.flags_2 & SLSF2_NO_FADE != 0;
    material.header.two_sided = spec.two_sided;
    if let Some([u_offset, v_offset, u_scale, v_scale]) = spec.uv_transform {
        (material.header.u_offset, material.header.v_offset) = (u_offset, v_offset);
        (material.header.u_scale, material.header.v_scale) = (u_scale, v_scale);
    }
    material.SmoothSpecTexture = smooth_spec_path(&normal);
    material.SpecularEnabled = specular_enabled(spec, &material.SmoothSpecTexture);
    material.SpecularColor = spec.specular_color.unwrap_or([1.0; 3]);
    material.SpecularMult = spec.specular_strength;
    material.Smoothness = spec.smoothness;
    let emission = legacy_emission(spec);
    material.Glowmap = spec.flags_2 & SLSF2_GLOW_MAP != 0 || emission.is_some();
    material.EmitEnabled =
        material.Glowmap || (!spec.tree && spec.flags_1 & SLSF1_OWN_EMIT != 0);
    material.Tree = spec.tree;
    if let Some(LegacyEmission { texture, color, mult }) = emission {
        material.GlowTexture = Some(texture);
        material.EmittanceColor = Some(color);
        material.EmittanceMult = mult;
    } else if material.Glowmap || material.EmitEnabled {
        material.GlowTexture = nonempty(slot(spec, 2));
    }

    let env_mapped = uses_environment_mapping(spec);
    if env_mapped {
        material.header.env_mapping = Some(true);
        material.header.env_mapping_mask_scale = Some(spec.environment_map_scale);
        material.EnvmapTexture = nonempty(slot(spec, 4));
    } else {
        material.header.env_mapping = Some(false);
        // Vanilla FO4 writes 1.0 here even when env mapping is off; 0.0 means "fully masked out".
        material.header.env_mapping_mask_scale = Some(1.0);
    }

    if spec.flags_1 & SLSF1_SKIN_TINT != 0 {
        bgsm::apply_skin_tint(&mut material);
        // It meets FO4's own hands and neck: with the source's highlights, often switched off, the arms look flat beside them.
        material.SpecularEnabled = !material.SmoothSpecTexture.is_empty();
        material.SpecularColor = [1.0; 3];
        material.SpecularMult = 1.0;
        material.Smoothness = FO4_SKIN_SMOOTHNESS;
    }

    // Slot 5 is the environment mask. It has no FO4 BGSM slot: the texture engine already folded it into `_s.R`.
    material
}

fn synchronize_fo4_environment_map_shader(
    block: &mut nif_core_native::model::NifBlock,
    spec: &GamebryoMaterialSpec,
) {
    let enabled = uses_environment_mapping(spec);
    let mut flags = shader_u64(block, "Shader Flags 1");
    if enabled {
        flags |= SLSF1_ENVIRONMENT_MAPPING;
    } else {
        flags &= !SLSF1_ENVIRONMENT_MAPPING;
    }
    block.set_field("Shader Flags 1", NifValue::UInt(flags));
    if block.fields.contains_key("Shader Flags 1:FO4") {
        block.set_field("Shader Flags 1:FO4", NifValue::UInt(flags));
    }

    if enabled {
        // Shader Type selects the runtime material subclass. Keeping Default with Environment_Mapping set makes FO4 read float fields as
        // texture pointers when it validates the cubemap.
        block.set_field("Shader Type", NifValue::UInt(1));
        block.set_field(
            "Environment Map Scale",
            NifValue::Float(spec.environment_map_scale.into()),
        );
        block.set_field("Use Screen Space Reflections", NifValue::Bool(false));
        block.set_field("Wetness Control: Use SSR", NifValue::Bool(false));
    } else {
        if block
            .get_field("Shader Type")
            .is_some_and(|value| value.as_i64() == 1)
        {
            block.set_field("Shader Type", NifValue::UInt(0));
        }
        for field in [
            "Environment Map Scale",
            "Use Screen Space Reflections",
            "Wetness Control: Use SSR",
        ] {
            block.fields.shift_remove(field);
        }
    }
}

/// The NIF half of a legacy emissive material: FO4 selects the glow-map technique from the shader type and
/// flags, not the BGSM.
fn synchronize_fo4_glow_shader(block: &mut nif_core_native::model::NifBlock, spec: &GamebryoMaterialSpec) {
    if legacy_emission(spec).is_none() {
        return;
    }
    for field in ["Shader Flags 1", "Shader Flags 1:FO4"] {
        if block.fields.contains_key(field) {
            let flags = shader_u64(block, field) | SLSF1_OWN_EMIT;
            block.set_field(field, NifValue::UInt(flags));
        }
    }
    for field in ["Shader Flags 2", "Shader Flags 2:FO4"] {
        if block.fields.contains_key(field) {
            let flags = shader_u64(block, field) | SLSF2_GLOW_MAP;
            block.set_field(field, NifValue::UInt(flags));
        }
    }
    block.set_field("Shader Type", NifValue::UInt(BSLSP_SHADER_TYPE_GLOW));
}

/// Reads a shader-flag word. `convert_file` writes both `Shader Flags 1` and the `Shader Flags 1:FO4` alias; the alias
/// wins when present, as in `convert_file::flag_names_to_bits`.
fn shader_u64(block: &nif_core_native::model::NifBlock, field: &str) -> u64 {
    let alias = format!("{field}:FO4");
    block
        .fields
        .get(alias.as_str())
        .or_else(|| block.get_field(field))
        .map(NifValue::as_i64)
        .filter(|value| *value >= 0)
        .map(|value| value as u64)
        .unwrap_or(0)
}

fn shader_f32(block: &nif_core_native::model::NifBlock, field: &str, default: f32) -> f32 {
    match block.get_field(field) {
        Some(NifValue::Float(value)) => *value as f32,
        _ => default,
    }
}

/// The BGSM overrides the NIF's UV fields, so a non-identity transform must reach the material.
fn shader_uv_transform(block: &nif_core_native::model::NifBlock) -> Option<[f32; 4]> {
    let pair = |field: &str, default: f32| match block.get_field(field) {
        Some(NifValue::Struct(fields)) => ["u", "v"].map(|key| match fields.get(key) {
            Some(NifValue::Float(value)) => *value as f32,
            _ => default,
        }),
        _ => [default; 2],
    };
    let ([u_offset, v_offset], [u_scale, v_scale]) = (pair("UV Offset", 0.0), pair("UV Scale", 1.0));
    let transform = [u_offset, v_offset, u_scale, v_scale];
    (transform != [0.0, 0.0, 1.0, 1.0]).then_some(transform)
}

fn shader_color3(value: Option<&NifValue>) -> Option<[f32; 3]> {
    match value {
        Some(NifValue::Color3(color)) => Some(*color),
        Some(NifValue::Struct(fields)) => {
            let channel = |key: &str| match fields.get(key) {
                Some(NifValue::Float(value)) => Some(*value as f32),
                _ => None,
            };
            Some([channel("r")?, channel("g")?, channel("b")?])
        }
        _ => None,
    }
}

fn shader_clamp_mode(block: &nif_core_native::model::NifBlock) -> u64 {
    match block.get_field("Texture Clamp Mode") {
        Some(NifValue::UInt(value)) => *value,
        Some(NifValue::Int(value)) if *value >= 0 => *value as u64,
        Some(NifValue::String(value)) => match value.as_str() {
            "CLAMP_S_WRAP_T" => 1,
            "WRAP_S_CLAMP_T" => 2,
            "WRAP_S_WRAP_T" => 3,
            _ => 0,
        },
        _ => 0,
    }
}

fn alpha_settings_by_shader(nif: &NifFile) -> HashMap<usize, (bool, u8, Option<(u32, u32)>)> {
    let mut settings = HashMap::new();
    for shape in nif.blocks.iter().filter(|block| {
        matches!(
            block.type_name.as_str(),
            "BSTriShape" | "BSSubIndexTriShape"
        )
    }) {
        let Some(shader_id) = shape
            .get_field("Shader Property")
            .map(NifValue::as_i64)
            .filter(|id| *id >= 0)
            .map(|id| id as usize)
        else {
            continue;
        };
        let Some(alpha) = shape
            .get_field("Alpha Property")
            .map(NifValue::as_i64)
            .filter(|id| *id >= 0)
            .and_then(|id| nif.get_block(id as usize))
            .filter(|block| block.type_name == "NiAlphaProperty")
        else {
            continue;
        };
        let flags = alpha.get_field("Flags").map(NifValue::as_i64).filter(|flags| *flags >= 0).unwrap_or(0) as u64;
        let alpha_test = flags & (1 << 9) != 0;
        let alpha_blend = (flags & 1 != 0).then_some((((flags >> 1) & 0xF) as u32, ((flags >> 5) & 0xF) as u32));
        let threshold = alpha
            .get_field("Threshold")
            .map(NifValue::as_i64)
            .filter(|value| *value >= 0)
            .map(|value| value.min(u8::MAX as i64) as u8)
            .unwrap_or(128);
        if alpha_test || !settings.contains_key(&shader_id) {
            settings.insert(shader_id, (alpha_test, threshold, alpha_blend));
        }
    }
    settings
}

#[cfg(test)]
fn synthesize_materials(
    nif_path: &Path,
    mod_path: &Path,
    material_root: &str,
    outputs: &JobOutputs<'_>,
    source_root: Option<&Path>,
    material_swaps: &[MaterialSwap],
    source_textures: &SourceTextures,
) -> Result<FinalNifDependencies, ConversionError> {
    let mut nif = NifFile::load(nif_path.to_path_buf()).map_err(ConversionError::external)?;
    let source = nif.clone();
    let swaps = swap_targets(&source, material_swaps);
    synthesize_nif_materials(&mut nif, nif_path, mod_path, material_root, outputs, source_root, &swaps, source_textures)
}

/// Points every lighting shader of the converted `nif` at its synthesized BGSM, writes it to
/// `nif_path` and returns its final dependencies (from the bytes it wrote).
fn synthesize_nif_materials(
    nif: &mut NifFile,
    nif_path: &Path,
    mod_path: &Path,
    material_root: &str,
    outputs: &JobOutputs<'_>,
    source_root: Option<&Path>,
    material_swaps: &[SwapTarget<'_>],
    source_textures: &SourceTextures,
) -> Result<FinalNifDependencies, ConversionError> {
    relocate_effect_shader_textures(nif, source_textures);
    follow_relocated_textures(nif, source_textures);
    let additive = additive_shaders(nif);
    gamma_correct_additive_effect_shaders(nif, &additive, source_root, mod_path, outputs, source_textures)?;
    let texture_sets = nif
        .blocks
        .iter()
        .filter(|block| block.type_name == "BSShaderTextureSet")
        .filter_map(|block| {
            let Some(NifValue::Array(values)) = block.get_field("Textures") else {
                return None;
            };
            let textures = values
                .iter()
                .map(|value| match value {
                    NifValue::String(path) => path.clone(),
                    _ => String::new(),
                })
                .collect::<Vec<_>>();
            Some((block.block_id, textures))
        })
        .collect::<HashMap<_, _>>();
    let alpha_settings = alpha_settings_by_shader(nif);

    // Block order: two shaders of one NIF can name one material with different texture case.
    let mut specs: BTreeMap<usize, GamebryoMaterialSpec> = BTreeMap::new();
    for block in nif.blocks.iter() {
        if block.type_name != "BSLightingShaderProperty" {
            continue;
        }
        // Terminal screens render through vanilla's material; a synthesized one would show the model's atlas instead.
        if is_terminal_screen(block) {
            continue;
        }
        let Some(texture_set_id) = block
            .get_field("Texture Set")
            .map(NifValue::as_i64)
            .filter(|id| *id >= 0)
            .map(|id| id as usize)
        else {
            continue;
        };
        let Some(textures) = texture_sets.get(&texture_set_id) else {
            continue;
        };
        let flags_2 = shader_u64(block, "Shader Flags 2");
        let (alpha_test, alpha_test_ref, alpha_blend) = alpha_settings
            .get(&block.block_id)
            .copied()
            .unwrap_or((false, 128, None));
        let mut spec = GamebryoMaterialSpec {
            textures: textures.clone(),
            flags_1: shader_u64(block, "Shader Flags 1"),
            flags_2,
            specular_color: shader_color3(block.get_field("Specular Color")),
            specular_strength: shader_f32(block, "Specular Strength", 1.0),
            smoothness: shader_f32(block, "Smoothness", 0.5),
            environment_map_scale: shader_f32(block, "Environment Map Scale", 1.0),
            emissive_color: shader_color3(block.get_field("Emissive Color")),
            emissive_mult: shader_f32(block, "Emissive Multiple", 1.0),
            emissive_animated: lit_transparency::has_animated_emissive_colour(nif, block),
            material_alpha: Some(shader_f32(block, "Alpha", 1.0)),
            texture_clamp_mode: shader_clamp_mode(block),
            alpha_test_ref,
            alpha_test,
            alpha_blend,
            two_sided: flags_2 & SLSF2_DOUBLE_SIDED != 0,
            tree: flags_2 & SLSF2_TREE_ANIM != 0,
            uv_transform: shader_uv_transform(block),
        };
        // Runs before the hash so substituted materials do not collide with unsubstituted ones sharing a texture set.
        move_cubemap_diffuse_to_env(&mut spec, source_root);
        substitute_non_cube_envmap(&mut spec, source_root, material_root);
        relocate_dangling_textures(&mut spec, source_textures);
        retarget_skin_tint_diffuse(&mut spec, source_root, mod_path, outputs, source_textures)?;
        specs.insert(block.block_id, spec);
    }

    // An MSWP names the BGSM it swaps, so a swapped shape stays on that material.
    let targets = target_shapes(nif, material_swaps);
    let swapped: HashSet<usize> = targets.iter().filter_map(|(shape, _)| shader_of(&nif.blocks[*shape])).collect();
    // A swapped shape cannot become an effect shape, so a see-through one blends as a decal: opaque it would show its whole outline.
    for (&shader_id, spec) in specs.iter_mut().filter(|(shader_id, _)| swapped.contains(*shader_id)) {
        if legacy_effect_material(nif, shader_id, spec, source_root).is_some() {
            spec.flags_1 |= SLSF1_DECAL;
            for field in ["Shader Flags 1", "Shader Flags 1:FO4"] {
                set_shader_flag(&mut nif.blocks[shader_id], field, SLSF1_DECAL);
            }
        }
    }
    let mut effects = Vec::new();
    for (&shader_id, spec) in specs.iter().filter(|(shader_id, _)| !swapped.contains(*shader_id)) {
        let Some(mut material) = legacy_effect_material(nif, shader_id, spec, source_root) else { continue };
        if additive.contains(&shader_id)
            && let Some(copy) = additive_glow_texture(&material.BaseTexture, source_root, mod_path, outputs, source_textures)?
        {
            material.BaseTexture = copy;
        }
        source_textures.root_bgem(&mut material);
        let filename = format!("gamebryo_{:016x}.bgem", effect_material_hash(spec, &material));
        let material_ref = format!("{}\\{filename}", material_root.replace('/', "\\"));
        write_bytes_once(&mod_path.join("data").join(material_root).join(&filename), &bgem::write(&material), outputs)?;
        effects.push((shader_id, material_ref, material, spec.flags_1, spec.flags_2));
    }
    for (shader_id, ..) in &effects {
        specs.remove(shader_id);
    }
    for (&shader_id, spec) in &mut specs {
        if blended_shader(nif, shader_id, spec, source_root).is_some_and(|shader| lit_transparency::has_holes(shader.diffuse_file.as_deref(), &shader.surface)) {
            (spec.alpha_test, spec.alpha_test_ref) = (true, 128);
        }
    }

    let mut material_by_shader = HashMap::new();
    for (shader_id, spec) in &specs {
        let filename = format!("gamebryo_{:016x}.bgsm", material_spec_hash(spec));
        let material_ref = format!("{}\\{filename}", material_root.replace('/', "\\"));
        let material_path = mod_path.join("data").join(material_root).join(&filename);
        write_material_once(&material_path, spec, outputs, source_textures)?;
        material_by_shader.insert(*shader_id, material_ref);
    }
    for &(shape_id, swap) in &targets {
        let Some(spec) = shader_of(&nif.blocks[shape_id]).and_then(|id| specs.get(&id)).cloned() else { continue };
        let Some(shader_id) = own_shader(nif, shape_id, swap, &targets) else { continue };
        specs.insert(shader_id, spec.clone());
        let mut material = fo4_bgsm_from_spec(&spec);
        let mut swapped = material.clone();
        let followed = |path: &str| source_textures.relocated_path(path).unwrap_or_else(|| normalize_texture_slot(path));
        let normal = followed(&swap.normal);
        swapped.SmoothSpecTexture =
            if swap.smooth_spec.is_empty() { smooth_spec_path(&normal) } else { followed(&swap.smooth_spec) };
        swapped.SpecularEnabled = specular_enabled(&spec, &swapped.SmoothSpecTexture);
        swapped.DiffuseTexture = followed(&swap.diffuse);
        swapped.NormalTexture = normal;
        source_textures.root_bgsm(&mut material);
        source_textures.root_bgsm(&mut swapped);
        let materials = mod_path.join("data").join("materials");
        write_bytes_once(&materials.join(swap.original.replace('\\', "/")), &bgsm::write(&material), outputs)?;
        write_bytes_once(&materials.join(swap.replacement.replace('\\', "/")), &bgsm::write(&swapped), outputs)?;
        material_by_shader.insert(shader_id, format!("materials\\{}", swap.original));
    }

    // A diffuse-backed glow needs the file in the NIF's own slot 2 too.
    let mut glow_slots: HashMap<usize, String> = HashMap::new();
    for block in nif.blocks.iter_mut() {
        if block.type_name != "BSLightingShaderProperty" {
            continue;
        }
        if is_terminal_screen(block) {
            apply_external_bgsm_shader_baseline(block);
        }
        if let Some(material_ref) = material_by_shader.get(&block.block_id) {
            block.set_field("Name", NifValue::String(material_ref.clone()));
            if let Some(spec) = specs.get(&block.block_id) {
                synchronize_fo4_environment_map_shader(block, spec);
                synchronize_fo4_glow_shader(block, spec);
                if let (Some(emission), Some(set)) =
                    (legacy_emission(spec), block.get_field("Texture Set").map(NifValue::as_i64).filter(|id| *id >= 0))
                {
                    glow_slots.insert(set as usize, format!("textures\\{}", emission.texture.replace('/', "\\")));
                }
            }
            // After the specs are captured: Own_Emit in a spec would turn the BGSM's emittance on.
            apply_external_bgsm_shader_baseline(block);
            // The CK-verified pole carried both flags. Vanilla decals cast only about half the time.
            if shader_u64(block, "Shader Flags 1") & (SLSF1_DECAL | SLSF1_DYNAMIC_DECAL) == 0 {
                for field in ["Shader Flags 1", "Shader Flags 1:FO4"] {
                    set_shader_flag(block, field, SLSF1_CAST_SHADOWS);
                }
            }
        }
    }
    for (set, texture) in glow_slots {
        let Some(NifValue::Array(values)) = nif.blocks[set].get_field("Textures").cloned() else { continue };
        let mut values = values;
        if let Some(value) = values.get_mut(2).filter(|value| matches!(value, NifValue::String(path) if path.trim_matches('\0').is_empty())) {
            *value = NifValue::String(texture);
            nif.blocks[set].set_field("Textures", NifValue::Array(values));
        }
    }
    let blend_dropped: HashSet<usize> = specs
        .iter()
        .filter(|(_, spec)| spec.alpha_blend.is_some() && !spec.alpha_test && bgsm_alpha_blend(spec).is_none())
        .map(|(shader_id, _)| *shader_id)
        .collect();
    let converted_effects = !effects.is_empty();
    for (shader_id, material_ref, material, flags_1, flags_2) in effects {
        lit_transparency::convert_lit_shader_to_effect(nif, shader_id, material_ref, &material, flags_1, flags_2);
    }
    // Removes blocks, so it renumbers the shader ids used above.
    lit_transparency::drop_blend_from_lit_shapes(nif, &blend_dropped);
    if converted_effects {
        lit_transparency::remove_orphaned_texture_sets(nif);
    }
    source_textures.root_nif(nif);
    let _save = outputs.step("materials:save");
    let bytes = outputs::save_nif(nif, nif_path)?;
    Ok(FinalNifDependencies::capture(nif, &bytes))
}

fn is_terminal_screen(block: &nif_core_native::model::NifBlock) -> bool {
    matches!(block.get_field("Name"), Some(NifValue::String(name)) if name.eq_ignore_ascii_case(legacy_terminal::SCREEN_MATERIAL))
}

/// A material is named by its spec hash, which ignores texture-path case, so two entries can name one material with different bytes:
/// the entry first in plan order keeps it, whichever worker is first. A material an earlier stage wrote stays as it is.
fn write_material_once(path: &Path, spec: &GamebryoMaterialSpec, job: &JobOutputs<'_>, source_textures: &SourceTextures) -> Result<(), ConversionError> {
    let mut material = fo4_bgsm_from_spec(spec);
    source_textures.root_bgsm(&mut material);
    write_bytes_once(path, &bgsm::write(&material), job)
}

/// Whole-texture means of FO4's `basemalehands_d.dds` and `basefemalehands_d.dds`.
const FO4_MALE_HANDS_MEAN: [f64; 3] = [107.0, 86.0, 71.0];
const FO4_FEMALE_HANDS_MEAN: [f64; 3] = [109.0, 88.0, 72.0];

/// FO4 skin mean an adult skin diffuse must land on, when `texture` is one: FNV/FO3 `characters/<sex>/`, Oblivion `characters/<race>/<sex>/`.
fn fo4_skin_mean_for(texture: &str) -> Option<[f64; 3]> {
    let lower = texture.to_ascii_lowercase();
    let folders = lower.strip_prefix("characters/")?.split('/');
    let (body, hands) = match folders.take(2).find(|folder| matches!(*folder, "male" | "female"))? {
        "male" => (crate::phase::face::FO4_MALE_BODY_MEAN, FO4_MALE_HANDS_MEAN),
        _ => (crate::phase::face::FO4_FEMALE_BODY_MEAN, FO4_FEMALE_HANDS_MEAN),
    };
    Some(if lower.contains("hand") { hands } else { body })
}

/// Outfit-owned skin (necks, hands, torso segments) still renders the source's diffuses, about 1.6x brighter than FO4's under the same tint,
/// so Skin Tint shapes get a darkened copy; untinted shapes share the original file.
fn retarget_skin_tint_diffuse(
    spec: &mut GamebryoMaterialSpec,
    source_root: Option<&Path>,
    mod_path: &Path,
    outputs: &JobOutputs<'_>,
    source_textures: &SourceTextures,
) -> Result<(), ConversionError> {
    let diffuse = slot(spec, 0);
    if spec.flags_1 & SLSF1_SKIN_TINT == 0 {
        return Ok(());
    }
    let (Some(target), Some(root), Some(stem_end)) = (fo4_skin_mean_for(&diffuse), source_root, diffuse.rfind('.')) else {
        return Ok(());
    };
    let copy = format!("{}_fo4skin{}", &diffuse[..stem_end], &diffuse[stem_end..]);
    let source = root.join("textures").join(&diffuse);
    let output = source_textures.output_path(mod_path, &copy);
    if write_scaled_skin_diffuse_once(&source, &output, target, outputs)? {
        spec.textures[0] = copy;
    }
    Ok(())
}

/// `false` when the source is unreadable: the shape stays on the original texture. The copy is encoded under the owners lock:
/// few files per run, each path written once.
fn write_scaled_skin_diffuse_once(source: &Path, output: &Path, target: [f64; 3], job: &JobOutputs<'_>) -> Result<bool, ConversionError> {
    let at = match outputs::data_path(job.sink, output) {
        Some(at) => at.map_err(ConversionError::external)?,
        None => return Err(ConversionError::InvalidData(format!("output is outside data root: {}", output.display()))),
    };
    let _skin_diffuse = job.step("materials:skin_diffuse");
    let waited = job.step("materials:skin_diffuse:owners_wait");
    let key = at.key();
    let mut owners = job.material_owners.lock_path(&key);
    drop(waited);
    if owners.contains_key(&key) {
        return Ok(true);
    }
    let Ok(mut image) = directxtex_native::read_dds_rgba_image(source) else { return Ok(false) };
    let (mut sum, mut count) = ([0.0f64; 3], 0.0f64);
    for texel in image.rgba.chunks_exact(4) {
        for channel in 0..3 {
            sum[channel] += f64::from(texel[channel]);
        }
        count += 1.0;
    }
    if count == 0.0 || sum.iter().any(|channel| *channel <= 0.0) {
        return Ok(false);
    }
    let scale: [f64; 3] = std::array::from_fn(|channel| target[channel] * count / sum[channel]);
    for texel in image.rgba.chunks_exact_mut(4) {
        for channel in 0..3 {
            texel[channel] = (f64::from(texel[channel]) * scale[channel]).round().clamp(0.0, 255.0) as u8;
        }
    }
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    }
    directxtex_native::write_dds_rgba_image(output, image.width, image.height, &image.rgba, "BC7_UNORM", true)
        .map_err(|error| ConversionError::InvalidData(format!("write {}: {error}", output.display())))?;
    outputs::adopt(job.sink, output, job.by)?;
    owners.insert(key, job.rank);
    Ok(true)
}

/// Writes each texture the converted NIF names for a base layer and its dark map. One whose layers can't be read
/// (a source naming a file no archive has) goes back to the base path, where the dangling checks take it.
fn bake_dark_layers(
    nif: &mut NifFile,
    bakes: &[DarkBake],
    source_root: Option<&Path>,
    mod_path: &Path,
    job: &JobOutputs<'_>,
    source_textures: &SourceTextures,
) -> Result<(), ConversionError> {
    for bake in bakes {
        let written = match source_root {
            Some(root) => {
                let layer = |path: &str| root.join("textures").join(normalize_texture_slot(path));
                let output = source_textures.output_path(mod_path, &normalize_texture_slot(&bake.texture));
                write_dark_bake_once(&layer(&bake.base), &layer(&bake.dark), &output, job)?
            }
            None => false,
        };
        if written {
            continue;
        }
        for value in nif.blocks.iter_mut().flat_map(|block| block.fields.values_mut()) {
            let paths = match value {
                NifValue::Array(values) => values.iter_mut().collect(),
                value => vec![value],
            };
            for path in paths {
                if matches!(path, NifValue::String(named) if named.eq_ignore_ascii_case(&bake.texture)) {
                    *path = NifValue::String(bake.base.clone());
                }
            }
        }
    }
    Ok(())
}

/// Like the skin diffuse: written once per run under the owners lock, `false` when a layer is unreadable.
fn write_dark_bake_once(base: &Path, dark: &Path, output: &Path, job: &JobOutputs<'_>) -> Result<bool, ConversionError> {
    let at = match outputs::data_path(job.sink, output) {
        Some(at) => at.map_err(ConversionError::external)?,
        None => return Err(ConversionError::InvalidData(format!("output is outside data root: {}", output.display()))),
    };
    let _bake = job.step("materials:dark_bake");
    let key = at.key();
    let mut owners = job.material_owners.lock_path(&key);
    if owners.contains_key(&key) {
        return Ok(true);
    }
    let (Ok(mut image), Ok(dark)) = (directxtex_native::read_dds_rgba_image(base), directxtex_native::read_dds_rgba_image(dark)) else {
        return Ok(false);
    };
    multiply_dark_layer(&mut image, &dark);
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    }
    directxtex_native::write_dds_rgba_image(output, image.width, image.height, &image.rgba, "BC3_UNORM", true)
        .map_err(|error| ConversionError::InvalidData(format!("write {}: {error}", output.display())))?;
    outputs::adopt(job.sink, output, job.by)?;
    owners.insert(key, job.rank);
    Ok(true)
}

/// Gamebryo's dark stage: base RGB times the dark map's RGB at the same UV (nearest texel when the sizes differ),
/// base alpha kept. Raw texel values, as both games sample them; a product commutes with an sRGB decode's power.
fn multiply_dark_layer(image: &mut directxtex_native::DdsRgbaImage, dark: &directxtex_native::DdsRgbaImage) {
    let (width, height) = (image.width as usize, image.height as usize);
    let (dark_width, dark_height) = (dark.width as usize, dark.height as usize);
    for (index, texel) in image.rgba.chunks_exact_mut(4).enumerate() {
        let at = ((index / width) * dark_height / height * dark_width + (index % width) * dark_width / width) * 4;
        for channel in 0..3 {
            texel[channel] = ((u16::from(texel[channel]) * u16::from(dark.rgba[at + channel]) + 127) / 255) as u8;
        }
    }
}

/// Shaders every one of whose shapes and particle systems blend SrcAlpha/One without alpha test: raising
/// alpha would move an alpha-test threshold, and a shader shared with another blend keeps its texture.
fn additive_shaders(nif: &NifFile) -> BTreeSet<usize> {
    let reference = |block: &nif_core_native::model::NifBlock, field: &str| {
        block.get_field(field).map(NifValue::as_i64).filter(|id| *id >= 0).map(|id| id as usize)
    };
    let mut additive: BTreeMap<usize, bool> = BTreeMap::new();
    for user in &nif.blocks {
        let Some(shader) = reference(user, "Shader Property") else { continue };
        let flags = reference(user, "Alpha Property")
            .and_then(|id| nif.get_block(id))
            .filter(|alpha| alpha.type_name == "NiAlphaProperty")
            .and_then(|alpha| alpha.get_field("Flags"))
            .map_or(0, |flags| flags.as_i64() as u64);
        let is_additive = flags & 1 != 0 && flags & (1 << 9) == 0 && (flags >> 1) & 0xF == 6 && (flags >> 5) & 0xF == 0;
        *additive.entry(shader).or_insert(true) &= is_additive;
    }
    additive.into_iter().filter_map(|(shader, is_additive)| is_additive.then_some(shader)).collect()
}

fn gamma_correct_additive_effect_shaders(
    nif: &mut NifFile,
    additive: &BTreeSet<usize>,
    source_root: Option<&Path>,
    mod_path: &Path,
    outputs: &JobOutputs<'_>,
    source_textures: &SourceTextures,
) -> Result<(), ConversionError> {
    for &shader_id in additive {
        let block = &nif.blocks[shader_id];
        if block.type_name != "BSEffectShaderProperty" {
            continue;
        }
        let Some(NifValue::String(path)) = block.get_field("Source Texture") else { continue };
        let texture = normalize_texture_slot(path);
        if let Some(copy) = additive_glow_texture(&texture, source_root, mod_path, outputs, source_textures)? {
            nif.blocks[shader_id].set_field("Source Texture", NifValue::String(format!("textures\\{}", copy.replace('/', "\\"))));
        }
    }
    Ok(())
}

/// FO3/FNV add these in gamma space and FO4 in linear HDR, so a glow's soft tail lands about 11x too strong on
/// a dark surface. FO4 reads alpha linearly either way, so alpha^2.2 restores the falloff and leaves the core.
/// Returns the texture to use, or None to keep the original (no source file, or no alpha to correct).
fn additive_glow_texture(
    texture: &str,
    source_root: Option<&Path>,
    mod_path: &Path,
    job: &JobOutputs<'_>,
    source_textures: &SourceTextures,
) -> Result<Option<String>, ConversionError> {
    let (Some(copies), Some(root), Some(stem_end)) = (job.additive_copies, source_root, texture.rfind('.')) else {
        return Ok(None);
    };
    let copy = format!("{}_fo4additive{}", &texture[..stem_end], &texture[stem_end..]);
    let relative = texture.strip_prefix(&format!("{}/", source_textures.namespace)).unwrap_or(texture);
    let cell = copies.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).entry(copy.to_ascii_lowercase()).or_default().clone();
    let _additive_copy = job.step("materials:additive_copy");
    // Per file, not the owners lock: there are hundreds of copies and other materials must not wait on an encode.
    let written = cell.get_or_init(|| {
        write_additive_copy(&root.join("textures").join(relative), &source_textures.output_path(mod_path, &copy), job)
    });
    match written {
        Ok(true) => Ok(Some(copy)),
        Ok(false) => Ok(None),
        Err(error) => Err(ConversionError::InvalidData(error.clone())),
    }
}

fn write_additive_copy(source: &Path, output: &Path, job: &JobOutputs<'_>) -> Result<bool, String> {
    let Ok(mut image) = directxtex_native::read_dds_rgba_image(source) else { return Ok(false) };
    if image.rgba.chunks_exact(4).all(|texel| texel[3] == u8::MAX) {
        return Ok(false);
    }
    let gamma: [u8; 256] = std::array::from_fn(|alpha| ((alpha as f64 / 255.0).powf(2.2) * 255.0).round() as u8);
    for texel in image.rgba.chunks_exact_mut(4) {
        texel[3] = gamma[usize::from(texel[3])];
    }
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    directxtex_native::write_dds_rgba_image(output, image.width, image.height, &image.rgba, "BC3_UNORM", true)
        .map_err(|error| format!("write {}: {error}", output.display()))?;
    outputs::adopt(job.sink, output, job.by).map_err(|error| format!("register {}: {error}", output.display()))?;
    Ok(true)
}

fn write_bytes_once(path: &Path, bytes: &[u8], job: &JobOutputs<'_>) -> Result<(), ConversionError> {
    let at = match outputs::data_path(job.sink, path) {
        Some(at) => at.map_err(ConversionError::external)?,
        None => return Err(ConversionError::InvalidData(format!("output is outside data root: {}", path.display()))),
    };
    let _write = job.step("materials:write_files");
    let waited = job.step("materials:write_files:owners_wait");
    let key = at.key();
    let mut owners = job.material_owners.lock_path(&key);
    drop(waited);
    let written = match owners.get(&key) {
        Some(&owner) if owner <= job.rank => return Ok(()),
        Some(_) => match job.sink.receipt(&at) {
            Some(previous) => job.sink.rewrite(&at, &previous, bytes, job.by).map(|_| ()),
            None => return Err(ConversionError::InvalidData(format!("write {}: the earlier material has no receipt", path.display()))),
        },
        None => match job.sink.put(&at, bytes, job.by) {
            Err(SinkError::Duplicate { .. }) => return Ok(()),
            result => result.map(|_| ()),
        },
    };
    written.map_err(|error| ConversionError::context(format!("write {}: {error}", path.display()), error))?;
    owners.insert(key, job.rank);
    Ok(())
}

fn fo4_bgsm_v2(diffuse: String, normal: String) -> bgsm::BgsmData {
    let mut material = bgsm::BgsmData::default();
    material.header.signature = bgsm::BGSM_SIGNATURE;
    material.header.version = 2;
    material.header.u_scale = 1.0;
    material.header.v_scale = 1.0;
    material.header.alpha = 1.0;
    material.header.alpha_blend_mode1 = 6;
    material.header.alpha_blend_mode2 = 7;
    material.header.alpha_test_ref = 128;
    material.header.zbuffer_write = true;
    material.header.zbuffer_test = true;
    material.header.env_mapping = Some(false);
    material.header.env_mapping_mask_scale = Some(1.0);
    material.DiffuseTexture = diffuse;
    material.NormalTexture = normal;
    material.SpecularEnabled = true;
    material.SpecularColor = [1.0, 1.0, 1.0];
    material.SpecularMult = 1.0;
    material.Smoothness = 0.5;
    material.FresnelPower = 5.0;
    material.WetnessControlSpecScale = -1.0;
    material.WetnessControlSpecPowerScale = -1.0;
    material.WetnessControlSpecMinvar = -1.0;
    material.WetnessControlEnvMapScale = Some(-1.0);
    material.WetnessControlFresnelPower = -1.0;
    material.WetnessControlMetalness = -1.0;
    material.EmittanceMult = 1.0;
    material.BackLighting = Some(false);
    material.ReceiveShadows = true;
    material.CastShadows = true;
    material.GrayscaleToPaletteScale = 1.0;
    material
}

pub(crate) fn normalize_texture_slot(path: &str) -> String {
    let normalized = path
        .trim_end_matches('\0')
        .trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_string();
    if normalized
        .get(..9)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("textures/"))
    {
        normalized[9..].to_string()
    } else {
        normalized
    }
}

fn texture_set_hash(textures: &[String]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for texture in textures {
        for byte in normalize_texture_slot(texture).to_ascii_lowercase().bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn normalize_material_root(path: &str) -> Result<String, PhaseError> {
    let mut parts = safe_relative_parts(path)?;
    if parts
        .first()
        .is_some_and(|part| part.eq_ignore_ascii_case("data"))
    {
        parts.remove(0);
    }
    if parts
        .first()
        .is_some_and(|part| part.eq_ignore_ascii_case("materials"))
    {
        parts[0] = "Materials".to_string();
    } else {
        parts.insert(0, "Materials".to_string());
    }
    if parts.len() == 1 {
        return Err(PhaseError::BadParams("material_out_rel is empty".into()));
    }
    Ok(parts.join("/"))
}

/// `<mod>\data\Meshes\<path>`; a legacy run (`asset_root`) writes under its per-game root, an explicit
/// `output_subpath` included (kept layouts and an already rooted path stay).
fn nif_output_path(mod_path: &Path, source_path: &str, output_subpath: Option<&str>, asset_root: Option<&str>) -> Result<PathBuf, ConversionError> {
    let mut parts = safe_relative_parts(output_subpath.unwrap_or(source_path)).map_err(ConversionError::external)?;
    for root in ["data", "meshes"] {
        if parts
            .first()
            .is_some_and(|part| part.eq_ignore_ascii_case(root))
        {
            parts.remove(0);
        }
    }
    if output_subpath.is_none()
        && parts.first().is_some_and(|part| mk_core::asset_path::is_known_asset_prefix(part) && asset_root.is_none_or(|root| !part.eq_ignore_ascii_case(root)))
    {
        parts.remove(0);
    }
    if parts.is_empty() {
        return Err(ConversionError::InvalidData("source_path does not contain a mesh-relative path".to_string()));
    }
    if let Some(root) = asset_root
        && let Cow::Owned(rooted) = rooted_relative_path(&parts.join("/"), "meshes", root)
    {
        parts = rooted.split('/').map(str::to_string).collect();
    }
    Ok(parts
        .into_iter()
        .fold(mod_path.join("data").join("Meshes"), |path, part| {
            path.join(part)
        }))
}

fn safe_relative_parts(path: &str) -> Result<Vec<String>, PhaseError> {
    let mut parts = Vec::new();
    for part in path.replace('\\', "/").split('/') {
        // Some Oblivion file names start with a space; Windows only drops trailing ones.
        let part = part.trim_end();
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return Err(PhaseError::BadParams(format!(
                "unsafe relative path: {path}"
            )));
        }
        parts.push(part.to_string());
    }
    Ok(parts)
}

fn emit_messages(sender: &EventSender, level: LogLevel, messages: Vec<String>, overflow_label: &str) {
    let overflow = messages.len().saturating_sub(ERROR_EXAMPLE_LIMIT);
    for (i, message) in messages.into_iter().enumerate() {
        let event = PhaseEvent::Log { phase: "convert_gamebryo_nifs", level, message };
        if i < ERROR_EXAMPLE_LIMIT {
            let _ = sender.try_send(event);
        } else if matches!(level, LogLevel::Error) {
            sender.record_failure(&event);
        } else {
            break;
        }
    }
    if overflow > 0 {
        let _ = sender.try_send(PhaseEvent::Log {
            phase: "convert_gamebryo_nifs",
            level,
            message: format!("{overflow} {overflow_label}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nif_core_native::convert_file::convert_nif_file;

    #[test]
    fn gamebryo_worker_failure_report_keeps_paths_beyond_the_log_limit() {
        let messages: Vec<_> = (0..ERROR_EXAMPLE_LIMIT + 3)
            .map(|i| format!("Gamebryo NIF failed mesh{i}.nif: bad header"))
            .collect();
        for capacity in [2, ERROR_EXAMPLE_LIMIT + 10] {
            let (tx, rx) = crossbeam_channel::bounded(capacity);
            let sender = EventSender::new(tx);
            emit_messages(&sender, LogLevel::Error, messages.clone(), "additional Gamebryo NIF failures");
            assert_eq!(rx.len(), capacity.min(ERROR_EXAMPLE_LIMIT + 1));
            let mut logged: Vec<_> = sender.drain_failure_logs().into_iter().map(|log| log.message).collect();
            assert_eq!(logged.pop().as_deref(), Some("3 additional Gamebryo NIF failures"));
            assert_eq!(logged, messages);
        }
    }

    #[test]
    fn listed_power_armor_models_also_convert_once_per_piece() {
        let entry = |source: &str| GamebryoNifEntry {
            source_path: source.to_string(),
            resolved_path: String::new(),
            output_subpath: None,
            weapon_role: None,
            oblivion_ground_model: false,
            power_armor_piece: None,
            female_refit: false,
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("debug")).unwrap();
        let worn = serde_json::json!([{ "model": r"fnv\Armor\T-51bPowerArmor\Outfit.NIF", "head": false, "female": false, "female_refit": true }]);
        std::fs::write(dir.path().join(LEGACY_WORN_MODELS_FILE), worn.to_string()).unwrap();
        let worn = load_worn_models(dir.path()).unwrap();
        let rows = serde_json::json!([{ "model": r"fnv\Armor\T-51bPowerArmor\Outfit.NIF", "pieces": ["torso"] }]);
        std::fs::write(dir.path().join(LEGACY_POWER_ARMOR_MODELS_FILE), rows.to_string()).unwrap();
        let entries = with_female_refits(with_power_armor_pieces(vec![entry(r"Meshes\Armor\T-51bPowerArmor\Outfit.NIF"), entry(r"Meshes\Armor\Leather\Outfit.NIF")], &load_power_armor_models(dir.path()).unwrap()), &worn);
        let refits: Vec<(Option<PowerArmorPiece>, bool)> = entries.iter().map(|e| (e.power_armor_piece, e.female_refit)).collect();
        assert_eq!(refits, [(None, false), (None, false), (Some(PowerArmorPiece::Torso), false), (None, true)]);
        assert_eq!(female_refit_model_path(Path::new("m/fnv/armor/x/outfit.nif")), Path::new("m/fnv/armor/x/outfit_femalefit.nif"));

        let rows = serde_json::json!([{ "model": r"fnv\Armor\T-51bPowerArmor\Outfit.NIF", "pieces": ["torso", "larm", "cape"] }]);
        std::fs::write(dir.path().join(LEGACY_POWER_ARMOR_MODELS_FILE), rows.to_string()).unwrap();
        let models = load_power_armor_models(dir.path()).unwrap();
        let entries = with_power_armor_pieces(vec![entry(r"Meshes\Armor\T-51bPowerArmor\Outfit.NIF"), entry(r"Meshes\Armor\Leather\Outfit.NIF")], &models);
        let pieces: Vec<(&str, Option<PowerArmorPiece>)> = entries.iter().map(|e| (e.source_path.as_str(), e.power_armor_piece)).collect();
        assert_eq!(pieces, [
            (r"Meshes\Armor\T-51bPowerArmor\Outfit.NIF", None),
            (r"Meshes\Armor\Leather\Outfit.NIF", None),
            (r"Meshes\Armor\T-51bPowerArmor\Outfit.NIF", Some(PowerArmorPiece::Torso)),
            (r"Meshes\Armor\T-51bPowerArmor\Outfit.NIF", Some(PowerArmorPiece::LeftArm)),
        ], "an unknown piece name is skipped");
        assert_eq!(power_armor_model_path(Path::new("m/fnv/armor/t-51bpowerarmor/outfit.nif"), PowerArmorPiece::LeftArm), Path::new("m/fnv/armor/t-51bpowerarmor/outfit_pa_larm.nif"));
        assert_eq!(
            power_armor_skeleton(Path::new("x/meshes/actors/character/characterassets/skeleton.nif")),
            Some(Path::new("x/meshes/actors").join("powerarmor").join("characterassets").join("skeleton.nif"))
        );
        assert_eq!(
            first_person_skeleton_path(&Path::new("x/meshes/actors").join("powerarmor").join("characterassets").join("skeleton.nif")),
            Some(Path::new("x/meshes/actors").join("powerarmor").join("_1stperson").join("characterassets").join("skeleton.nif")),
            "an arm piece's first-person model binds to the power armor's first-person skeleton"
        );
        assert!(load_power_armor_models(&dir.path().join("none")).unwrap().is_empty(), "no list, no pieces");
    }
    use crate::run::{RunConfig, RunError, RunParams, create_run};
    use crate::sinks::{Ba2ShardWriter, LooseSink, SinkSet, TerrainSidecarSink};
    use crate::game::Game;
    use materials_native::bgsm;
    use nif_core_native::model::{NifFile, NifValue};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_outputs<'a>(sink: &'a Sink, material_owners: &'a MaterialOwners, rank: usize) -> JobOutputs<'a> {
        let by = JobRef { kind: JobKind::Nif, key: JobKey::new(JobKind::Nif, &rank.to_le_bytes(), &[]) };
        JobOutputs { sink, by, material_owners, rank, additive_copies: Some(Box::leak(Box::default())), steps: RefCell::default(), vehicle: None, destructible: None }
    }

    fn crate_fixture(dir: &Path) -> PathBuf {
        let path = dir.join("fixtures/testcrate01.nif");
        nif_core_native::legacy_samples::write_crate(&path);
        path
    }

    fn grass_fixture(dir: &Path) -> PathBuf {
        let path = dir.join("fixtures/testgrass02.nif");
        nif_core_native::legacy_samples::write_tall_grass(&path);
        path
    }

    #[test]
    fn legacy_nifs_land_under_their_game_root() {
        let root = Path::new("mod");
        assert_eq!(nif_output_path(root, "meshes/architecture/x.nif", None, Some("fnv")).unwrap(), root.join("data/Meshes/fnv/architecture/x.nif"));
        assert_eq!(nif_output_path(root, r"Meshes\Clutter\x.NIF", None, Some("fo3")).unwrap(), root.join("data/Meshes/fo3/Clutter/x.NIF"));
        assert_eq!(nif_output_path(root, "meshes/fnv/x.nif", None, Some("fnv")).unwrap(), root.join("data/Meshes/fnv/x.nif"));
        assert_eq!(nif_output_path(root, "meshes/fnv/x.nif", Some("Meshes/fnv/x_1stPerson.nif"), Some("fnv")).unwrap(), root.join("data/Meshes/fnv/x_1stPerson.nif"));
        let creature = "Meshes/Actors/FnvFo3Creature_0123456789abcdef/CharacterAssets/Skeleton.nif";
        assert_eq!(nif_output_path(root, "meshes/creatures/dog/skeleton.nif", Some(creature), Some("fnv")).unwrap(), root.join("data").join(creature));
    }

    #[test]
    fn legacy_texture_references_take_the_root_once() {
        let textures = SourceTextures { root: Some("fnv"), ..SourceTextures::default() };
        assert_eq!(textures.rooted(r"textures\architecture\wall_d.dds").as_deref(), Some(r"textures\fnv\architecture\wall_d.dds"));
        assert_eq!(textures.rooted("architecture/wall_n.dds").as_deref(), Some("fnv/architecture/wall_n.dds"));
        assert_eq!(textures.rooted(r"textures\fnv\architecture\wall_d.dds"), None, "no double prefix");
        assert_eq!(textures.rooted(r"textures\terminals\xbox\bbltoff.dds").as_deref(), Some(r"textures\fnv\terminals\pc\bbltoff.dds"));
        assert_eq!(textures.rooted(r"textures\fnv\terminals\xbox\bbltoff.dds").as_deref(), Some(r"textures\fnv\terminals\pc\bbltoff.dds"));
        let mut xbox_only = SourceTextures { root: Some("fnv"), ..SourceTextures::default() };
        xbox_only.add("terminals/xbox/bbltoff.dds".into());
        assert_eq!(xbox_only.rooted(r"textures\terminals\xbox\bbltoff.dds").as_deref(), Some(r"textures\fnv\terminals\xbox\bbltoff.dds"));
        assert_eq!(textures.rooted(r"textures\shared\flatgray01_d.dds"), None, "the FO4 fallback stays vanilla");
        assert_eq!(textures.rooted("Shared/Cubemaps/mipblur_DefaultOutside1.dds"), None, "FO4 cubemaps stay vanilla");
        let mut material = fo4_bgsm_v2("clutter/x_d.dds".into(), "clutter/x_n.dds".into());
        material.EnvmapTexture = Some("Shared/Cubemaps/mipblur_DefaultOutside1.dds".into());
        textures.root_bgsm(&mut material);
        assert_eq!((material.DiffuseTexture.as_str(), material.NormalTexture.as_str()), ("fnv/clutter/x_d.dds", "fnv/clutter/x_n.dds"));
        assert_eq!(material.EnvmapTexture.as_deref(), Some("Shared/Cubemaps/mipblur_DefaultOutside1.dds"));
        let mut value = NifValue::Array(vec![NifValue::String(r"textures\clutter\x_d.dds".into()), NifValue::String(String::new())]);
        textures.root_nif_value(&mut value);
        assert_eq!(value, NifValue::Array(vec![NifValue::String(r"textures\fnv\clutter\x_d.dds".into()), NifValue::String(String::new())]));
        assert_eq!(textures.output_path(Path::new("mod"), "clutter/x_fo4additive.dds"), Path::new("mod/data/textures").join("fnv/clutter/x_fo4additive.dds"));
        let oblivion = SourceTextures::default();
        assert_eq!(oblivion.rooted(r"textures\clutter\x_d.dds"), None);
        assert_eq!(model_key(r"Meshes\fnv\Armor\X.nif"), model_key(r"armor\x.nif"));
    }

    #[test]
    fn converts_a_legacy_static_and_synthesizes_bgsm() {
        let temp = std::env::temp_dir().join(format!(
            "conversion_gamebryo_nifs_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let fixture = crate_fixture(&temp);
        let mod_path = temp.join("mod");
        let source = temp.join("source/Meshes/testcrate01.nif");
        let other = temp.join("dlc/Meshes/testcrate01.nif");
        for path in [&source, &other] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            source_vfs::copy(&fixture, path).unwrap();
        }
        let owned = create_run(RunParams {
            source: Game::Fnv,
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
        let sink = Arc::new(SinkSet {
            ba2: Some(Ba2ShardWriter::new(temp.join("spill")).unwrap()),
            loose: LooseSink {
                enabled: false,
                mod_root: mod_path.clone(),
            },
            terrain: TerrainSidecarSink::default(),
        });
        owned.with(|run| -> Result<(), RunError> {
            run.output_sink = Some(Arc::clone(&sink));
            run.asset_jobs = Some(Arc::new(crate::run::AssetJobCore::new(
                &mod_path, Some(sink.clone()), regen_core::CacheMode::Off,
            )));
            Ok(())
        })
        .unwrap();

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = AtomicBool::new(false);
            let params = serde_json::json!({
                "nif_paths": [{
                    "source_path": "Meshes/fnv/clutter/crate/testcrate01.nif",
                    "resolved_path": source.to_string_lossy(),
                }, {
                    "source_path": "Meshes/fnv/weapons/test/gun.nif",
                    "resolved_path": source.to_string_lossy(),
                    "weapon_role": "gun",
                }],
                "material_out_rel": "materials/Test/gamebryo",
                "capture_source_texture_refs": true,
            });
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_path,
                source_extracted_dir: std::path::Path::new(""),
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ConvertGamebryoNifsPhase
                .run(&mut ctx)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 2);
        assert_eq!(report.items_failed, 0);
        let paths = [&source, &other, &source, &temp.join("source/Meshes/missing.nif")]
            .map(|path| serde_json::json!({
                "source_path": "Meshes/testcrate01.nif",
                "resolved_path": path,
            }));
        let discovery_params = serde_json::json!({ "nif_paths": paths });
        let reporter = ProgressReporter::new("convert_textures_v2", 4, owned.event_tx.clone());
        let discover = |refs: &crate::phase::nif_texture_discovery::SourceNifTextureRefs| crate::phase::nif_texture_discovery::discover_nif_texture_dependencies_with_progress(
            &discovery_params, &reporter, Some(2), refs,
        ).unwrap();
        let fallback = discover(&HashMap::new());
        let cached = owned.with(|run| -> Result<_, RunError> {
            let jobs = run.asset_jobs.as_ref().unwrap();
            let refs = jobs.source_nif_texture_refs.lock().unwrap().take().unwrap();
            Ok(discover(&refs))
        }).unwrap();
        assert_eq!(cached.reused, 2);
        assert_eq!(cached.textures, fallback.textures);
        assert!(!cached.textures.is_empty());
        assert_eq!(cached.failures, 1);
        assert_eq!(cached.warnings, fallback.warnings);
        let output_nif = mod_path.join("data/Meshes/fnv/clutter/crate/testcrate01.nif");
        let converted = NifFile::load(output_nif).unwrap();
        let weapon = NifFile::load(mod_path.join("data/Meshes/fnv/weapons/test/gun.nif")).unwrap();
        assert!(converted.blocks.iter().filter(|block| block.type_name == "BSShaderTextureSet").all(|block| matches!(
            block.get_field("Textures"),
            Some(NifValue::Array(textures)) if textures.iter().all(|texture| matches!(texture, NifValue::String(path) if path.trim_end_matches('\0').is_empty() || path.to_ascii_lowercase().starts_with("textures\\fnv\\")))
        )));
        assert_eq!(
            weapon.blocks[0].get_field("Name").and_then(|value| {
                if let NifValue::String(name) = value {
                    Some(name.as_str())
                } else {
                    None
                }
            }),
            Some("Weapon")
        );
        assert_ne!(
            converted.blocks[0].get_field("Name"),
            Some(&NifValue::String("Weapon".into()))
        );
        assert!(converted.find_blocks("BSTriShape").len() >= 1);
        assert!(converted.find_blocks("NiTriStrips").is_empty());
        assert_eq!(converted.find_blocks("bhkNPCollisionObject").len(), 1);
        assert_eq!(converted.find_blocks("bhkPhysicsSystem").len(), 1);
        assert!(converted.find_blocks("bhkCollisionObject").is_empty());
        assert!(converted.find_blocks("bhkRigidBody").is_empty());
        assert!(converted.find_blocks("bhkRigidBodyT").is_empty());
        assert!(converted.find_blocks("bhkBoxShape").is_empty());

        let material_dir = mod_path.join("data/Materials/fnv/Test/gamebryo");
        let materials = std::fs::read_dir(&material_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(materials.len(), 1);
        let material = bgsm::parse(&source_vfs::read(&materials[0]).unwrap()).unwrap();
        assert_eq!(material.DiffuseTexture, "fnv/clutter/testcrate/TestCrate01.dds\0");
        assert_eq!(material.NormalTexture, "fnv/clutter/testcrate/TestCrate01_n.dds\0");
        assert_eq!(material.header.u_scale, 1.0);
        assert_eq!(material.header.v_scale, 1.0);
        assert_eq!(material.header.alpha, 1.0);
        assert!(material.header.zbuffer_write);
        assert!(material.header.zbuffer_test);
        assert_eq!(material.header.alpha_test_ref, 128);
        assert!(material.SpecularEnabled);
        assert_eq!(material.SpecularColor, [1.0, 1.0, 1.0]);
        assert_eq!(material.SpecularMult, 1.0);
        assert!(((10.0 * material.Smoothness * material.Smoothness + 1.0).exp2() - 50.0).abs() < 0.0001);
        assert_eq!(material.FresnelPower, 5.0);
        assert!(material.ReceiveShadows);
        assert!(material.CastShadows);

        let material_names = converted
            .blocks
            .iter()
            .filter(|block| block.type_name == "BSLightingShaderProperty")
            .filter_map(|block| match block.get_field("Name") {
                Some(NifValue::String(name)) => Some(name.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(material_names.len(), 1);
        assert!(material_names[0].starts_with("Materials\\fnv\\Test\\gamebryo\\"));
        assert!(material_names[0].ends_with(".bgsm"));
        let streamed = sink.ba2.as_ref().unwrap().streamed_rel_paths();
        assert_eq!(streamed.len(), 3);
        assert!(streamed.contains(&"meshes/fnv/weapons/test/gun.nif".to_string()));
        assert!(streamed.contains(&"meshes/fnv/clutter/crate/testcrate01.nif".to_string()));
        assert!(
            streamed
                .iter()
                .any(|path| path.starts_with("materials/fnv/test/gamebryo/gamebryo_"))
        );

        drop(owned);
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn a_material_without_a_smooth_spec_map_has_no_specular() {
        let tall_grass = GamebryoMaterialSpec {
            textures: vec!["Textures/Landscape/Grass/GrassWastelandComp01.dds".to_string()],
            flags_1: SLSF1_SPECULAR,
            ..GamebryoMaterialSpec::default()
        };
        let material = fo4_bgsm_from_spec(&tall_grass);
        assert_eq!(material.SmoothSpecTexture, "");
        assert!(!material.SpecularEnabled, "an empty slot is a white specular mask in FO4");

        let normal_without_suffix = GamebryoMaterialSpec {
            textures: vec!["Trees/Frond.dds".to_string(), "Trees/Frond_Normal.dds".to_string()],
            flags_1: SLSF1_SPECULAR,
            ..GamebryoMaterialSpec::default()
        };
        assert!(!fo4_bgsm_from_spec(&normal_without_suffix).SpecularEnabled);

        let mapped = GamebryoMaterialSpec {
            textures: vec!["Rock.dds".to_string(), "Rock_n.dds".to_string()],
            flags_1: SLSF1_SPECULAR,
            ..GamebryoMaterialSpec::default()
        };
        assert!(fo4_bgsm_from_spec(&mapped).SpecularEnabled);
    }

    #[test]
    fn terminal_screen_keeps_the_vanilla_material() {
        let temp = tempfile::tempdir().unwrap();
        let fixture = crate_fixture(temp.path());
        let mod_path = temp.path().join("mod");
        let data_root = mod_path.join("data");
        let nif_path = data_root.join("Meshes/Test/screen.nif");
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();
        convert_nif_file(&fixture, &nif_path, "fnv", "fo4", None, &ConvertFileOptions::default()).unwrap();

        let mut nif = NifFile::load(nif_path.clone()).unwrap();
        let shader_id = nif.blocks.iter().position(|block| block.type_name == "BSLightingShaderProperty").unwrap();
        nif.blocks[shader_id].set_field("Name", NifValue::String(legacy_terminal::SCREEN_MATERIAL.to_string()));
        nif.save(Some(nif_path.clone())).unwrap();

        synthesize_materials(&nif_path, &mod_path, "Materials/Test/gamebryo", &test_outputs(&Sink::loose(data_root.clone()), &MaterialOwners::default(), 0), None, &[], &SourceTextures::default()).unwrap();

        let converted = NifFile::load(nif_path).unwrap();
        assert!(matches!(converted.blocks[shader_id].get_field("Name"), Some(NifValue::String(name)) if name == legacy_terminal::SCREEN_MATERIAL));
        let flags = shader_u64(&converted.blocks[shader_id], "Shader Flags 1");
        assert_eq!(flags & (SLSF1_OWN_EMIT | SLSF1_CAST_SHADOWS), SLSF1_OWN_EMIT);
    }

    #[test]
    fn material_handoff_preserves_mesh_and_material_bytes() {
        let temp = tempfile::tempdir().unwrap();
        for (name, source) in [("testcrate01.nif", crate_fixture(temp.path())), ("testgrass02.nif", grass_fixture(temp.path()))] {
            let staged_mod = temp.path().join(name).join("staged");
            let direct_mod = temp.path().join(name).join("direct");
            let staged_path = staged_mod.join("data/meshes/model.nif");
            let direct_path = direct_mod.join("data/meshes/model.nif");
            let options = ConvertFileOptions::default();
            convert_nif_file(&source, &staged_path, "fnv", "fo4", None, &options).unwrap();
            let staged = synthesize_materials(&staged_path, &staged_mod, "Materials/Test", &test_outputs(&Sink::loose(staged_mod.join("data")), &MaterialOwners::default(), 0), None, &[], &SourceTextures::default()).unwrap();
            let (report, nif) = convert_nif_file_for_materials(&source, &direct_path, "fnv", "fo4", &options).unwrap();
            assert!(report.supported && report.errors.is_empty());
            let direct = synthesize_nif_materials(&mut nif.unwrap(), &direct_path, &direct_mod, "Materials/Test", &test_outputs(&Sink::loose(direct_mod.join("data")), &MaterialOwners::default(), 0), None, &[], &SourceTextures::default()).unwrap();
            assert_eq!(staged.materials, direct.materials);
            assert!(std::fs::read(staged_path).unwrap() == std::fs::read(direct_path).unwrap(), "mesh bytes changed: {name}");
            for material in staged.materials {
                assert_eq!(std::fs::read(staged_mod.join("data").join(&material)).unwrap(), std::fs::read(direct_mod.join("data").join(&material)).unwrap(), "{material}");
            }
        }
    }

    fn synthesized_shader_with_flags(flags: u64) -> (u64, bgsm::BgsmData) {
        let temp = tempfile::tempdir().unwrap();
        let fixture = crate_fixture(temp.path());
        let mod_path = temp.path().join("mod");
        let data_root = mod_path.join("data");
        let nif_path = data_root.join("Meshes/Test/baseline.nif");
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();
        convert_nif_file(&fixture, &nif_path, "fnv", "fo4", None, &ConvertFileOptions::default()).unwrap();

        let mut nif = NifFile::load(nif_path.clone()).unwrap();
        let shader_id = nif.blocks.iter().position(|block| block.type_name == "BSLightingShaderProperty").unwrap();
        for field in ["Shader Flags 1", "Shader Flags 1:FO4"] {
            nif.blocks[shader_id].set_field(field, NifValue::UInt(flags));
        }
        nif.save(Some(nif_path.clone())).unwrap();

        synthesize_materials(&nif_path, &mod_path, "Materials/Test/gamebryo", &test_outputs(&Sink::loose(data_root.clone()), &MaterialOwners::default(), 0), None, &[], &SourceTextures::default()).unwrap();

        let converted = NifFile::load(nif_path).unwrap();
        let Some(NifValue::String(material)) = converted.blocks[shader_id].get_field("Name") else {
            panic!("shader has no material name");
        };
        let material = bgsm::parse(&source_vfs::read(data_root.join(material.replace('\\', "/"))).unwrap()).unwrap();
        (shader_u64(&converted.blocks[shader_id], "Shader Flags 1"), material)
    }

    #[test]
    fn bgsm_shader_carries_the_fo4_external_material_flags() {
        let (flags, material) = synthesized_shader_with_flags(SLSF1_SPECULAR);
        assert_eq!(flags & (SLSF1_OWN_EMIT | SLSF1_CAST_SHADOWS), SLSF1_OWN_EMIT | SLSF1_CAST_SHADOWS);
        assert!(!material.EmitEnabled, "the NIF-side flag must not turn the BGSM's emittance on");
    }

    #[test]
    fn synthesized_envmap_material_uses_fo4_environment_map_shader_contract() {
        let temp = tempfile::tempdir().unwrap();
        let fixture = crate_fixture(temp.path());
        let mod_path = temp.path().join("mod");
        let data_root = mod_path.join("data");
        let nif_path = data_root.join("Meshes/Test/envmapped.nif");
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();

        convert_nif_file(
            &fixture,
            &nif_path,
            "fnv",
            "fo4",
            None,
            &ConvertFileOptions::default(),
        )
        .unwrap();

        let mut nif = NifFile::load(nif_path.clone()).unwrap();
        let shader_id = nif
            .blocks
            .iter()
            .position(|block| block.type_name == "BSLightingShaderProperty")
            .unwrap();
        let texture_set_id = nif.blocks[shader_id]
            .get_field("Texture Set")
            .map(NifValue::as_i64)
            .filter(|id| *id >= 0)
            .unwrap() as usize;
        let textures = match nif.blocks[texture_set_id].fields.get_mut("Textures") {
            Some(NifValue::Array(textures)) => textures,
            other => panic!("expected texture array, got {other:?}"),
        };
        while textures.len() < 10 {
            textures.push(NifValue::String(String::new()));
        }
        textures[4] = NifValue::String("textures\\effects\\ShinyDull_e.dds".to_string());
        let shader = &mut nif.blocks[shader_id];
        shader.set_field(
            "Shader Flags 1",
            NifValue::UInt(SLSF1_SPECULAR | SLSF1_ENVIRONMENT_MAPPING),
        );
        shader.set_field(
            "Shader Flags 1:FO4",
            NifValue::UInt(SLSF1_SPECULAR | SLSF1_ENVIRONMENT_MAPPING),
        );
        shader.set_field("Shader Type", NifValue::UInt(0));
        nif.save(Some(nif_path.clone())).unwrap();

        synthesize_materials(
            &nif_path,
            &mod_path,
            "Materials/Test/gamebryo",
            &test_outputs(&Sink::loose(data_root.clone()), &MaterialOwners::default(), 0),
            None,
            &[],
            &SourceTextures::default(),
        )
        .unwrap();

        let converted = NifFile::load(nif_path).unwrap();
        let shader = converted
            .blocks
            .iter()
            .find(|block| block.type_name == "BSLightingShaderProperty")
            .unwrap();
        assert_eq!(
            shader.get_field("Shader Type").map(NifValue::as_i64),
            Some(1)
        );
        assert!(matches!(
            shader.get_field("Environment Map Scale"),
            Some(NifValue::Float(value)) if (*value - 1.0).abs() < f64::EPSILON
        ));
        assert_eq!(
            shader
                .get_field("Use Screen Space Reflections")
                .map(NifValue::as_i64),
            Some(0)
        );
        assert_eq!(
            shader
                .get_field("Wetness Control: Use SSR")
                .map(NifValue::as_i64),
            Some(0)
        );
    }

    #[test]
    fn envmap_sync_output_is_the_same_for_promoted_and_default_shaders() {
        let temp = tempfile::tempdir().unwrap();
        let fixture = crate_fixture(temp.path());
        let synthesize = |name: &str, cubemap: &str, promoted: bool| {
            let mod_path = temp.path().join(format!("{name}{}", cubemap.len()));
            let data_root = mod_path.join("data");
            let nif_path = data_root.join("Meshes/Test/envmapped.nif");
            std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();
            convert_nif_file(&fixture, &nif_path, "fnv", "fo4", None, &ConvertFileOptions::default())
                .unwrap();
            let mut nif = NifFile::load(nif_path.clone()).unwrap();
            let shader_id = nif
                .blocks
                .iter()
                .position(|block| block.type_name == "BSLightingShaderProperty")
                .unwrap();
            let texture_set_id = nif.blocks[shader_id]
                .get_field("Texture Set")
                .map(NifValue::as_i64)
                .unwrap() as usize;
            let Some(NifValue::Array(textures)) = nif.blocks[texture_set_id].fields.get_mut("Textures")
            else {
                panic!("expected texture array");
            };
            textures.resize(10, NifValue::String(String::new()));
            textures[4] = NifValue::String(cubemap.to_string());
            let shader = &mut nif.blocks[shader_id];
            for field in ["Shader Flags 1", "Shader Flags 1:FO4"] {
                shader.set_field(field, NifValue::UInt(SLSF1_SPECULAR | SLSF1_ENVIRONMENT_MAPPING));
            }
            shader.set_field("Shader Type", NifValue::UInt(u64::from(promoted)));
            if promoted {
                shader.set_field("Environment Map Scale", NifValue::Float(1.0));
                shader.set_field("Use Screen Space Reflections", NifValue::Bool(false));
                shader.set_field("Wetness Control: Use SSR", NifValue::Bool(false));
            }
            nif.save(Some(nif_path.clone())).unwrap();
            synthesize_materials(
                &nif_path,
                &mod_path,
                "Materials/Test/gamebryo",
                &test_outputs(&Sink::loose(data_root.clone()), &MaterialOwners::default(), 0),
                None,
                &[],
            &SourceTextures::default(),
            )
            .unwrap();
            let material_dir = data_root.join("Materials/Test/gamebryo");
            let materials = std::fs::read_dir(&material_dir)
                .unwrap()
                .map(|entry| {
                    let path = entry.unwrap().path();
                    (path.file_name().unwrap().to_owned(), source_vfs::read(&path).unwrap())
                })
                .collect::<Vec<_>>();
            (source_vfs::read(&nif_path).unwrap(), materials)
        };
        for cubemap in ["textures\\effects\\ShinyDull_e.dds", ""] {
            assert_eq!(synthesize("default", cubemap, false), synthesize("promoted", cubemap, true));
        }
    }

    #[test]
    fn shaders_sharing_textures_keep_their_own_specular_materials() {
        let temp = tempfile::tempdir().unwrap();
        let fixture = crate_fixture(temp.path());
        let data_root = temp.path().join("data");
        let nif_path = data_root.join("Meshes/shared_textures.nif");
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();
        convert_nif_file(
            &fixture,
            &nif_path,
            "fnv",
            "fo4",
            None,
            &ConvertFileOptions::default(),
        )
        .unwrap();

        let mut nif = NifFile::load(nif_path.clone()).unwrap();
        let shader_id = nif
            .blocks
            .iter()
            .position(|block| block.type_name == "BSLightingShaderProperty")
            .unwrap();
        nif.blocks[shader_id].set_field("Specular Strength", NifValue::Float(0.25));
        let mut second_shader = nif.blocks[shader_id].clone();
        let second_shader_id = nif.add_block("BSLightingShaderProperty", None);
        second_shader.block_id = second_shader_id;
        second_shader.set_field("Specular Color", NifValue::Color3([0.1, 0.2, 0.3]));
        second_shader.set_field("Specular Strength", NifValue::Float(0.75));
        nif.blocks[second_shader_id] = second_shader;
        nif.save(Some(nif_path.clone())).unwrap();

        synthesize_materials(
            &nif_path,
            temp.path(),
            "Materials/Test/gamebryo",
            &test_outputs(&Sink::loose(data_root.clone()), &MaterialOwners::default(), 0),
            None,
            &[],
            &SourceTextures::default(),
        )
        .unwrap();

        let nif = NifFile::load(nif_path).unwrap();
        let material_paths = nif
            .blocks
            .iter()
            .filter(|block| block.type_name == "BSLightingShaderProperty")
            .map(|block| match block.get_field("Name") {
                Some(NifValue::String(path)) => path.clone(),
                other => panic!("missing synthesized material: {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(material_paths.len(), 2);
        assert_ne!(material_paths[0], material_paths[1]);
        let materials = material_paths
            .iter()
            .map(|path| {
                bgsm::parse(&source_vfs::read(data_root.join(path.replace('\\', "/"))).unwrap())
                    .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(materials[0].SpecularColor, [1.0; 3]);
        assert_eq!(materials[0].SpecularMult, 0.25);
        assert_eq!(materials[1].SpecularColor, [0.1, 0.2, 0.3]);
        assert_eq!(materials[1].SpecularMult, 0.75);
        assert_eq!(materials[0].DiffuseTexture, materials[1].DiffuseTexture);
    }

    #[test]
    fn tall_grass_clamps_uvs_that_overhang_its_atlas_cell() {
        let temp = tempfile::tempdir().unwrap();
        let fixture = grass_fixture(temp.path());
        let data_root = temp.path().join("data");
        let nif_path = data_root.join("Meshes/landscape/grass/testgrass02.nif");
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();
        convert_nif_file(&fixture, &nif_path, "fnv", "fo4", None, &ConvertFileOptions::default()).unwrap();
        synthesize_materials(
            &nif_path,
            temp.path(),
            "Materials/Test/gamebryo",
            &test_outputs(&Sink::loose(data_root.clone()), &MaterialOwners::default(), 0),
            None,
            &[],
            &SourceTextures::default(),
        )
        .unwrap();

        let nif = NifFile::load(nif_path.clone()).unwrap();
        let shape = &nif.blocks[nif.find_blocks("BSTriShape")[0]];
        assert_eq!(shape.get_field("Num Triangles"), Some(&NifValue::UInt(6)));
        assert_eq!(shape.get_field("Num Vertices"), Some(&NifValue::UInt(18)));
        let Some(NifValue::Array(vertices)) = shape.get_field("Vertex Data") else {
            panic!("expected vertex data");
        };
        let NifValue::Struct(vertex) = &vertices[0] else { panic!("expected vertex struct") };
        let Some(NifValue::Struct(uv)) = vertex.get("UV") else { panic!("expected UV") };
        assert!(matches!(uv.get("u"), Some(NifValue::Float(u)) if *u < -0.05), "the overhang is what makes wrapping visible");

        let shader = &nif.blocks[nif.find_blocks("BSLightingShaderProperty")[0]];
        assert_eq!(shader_clamp_mode(shader), 0);
        let Some(NifValue::String(material_path)) = shader.get_field("Name") else {
            panic!("missing synthesized material");
        };
        let material = bgsm::parse(&source_vfs::read(data_root.join(material_path.replace('\\', "/"))).unwrap()).unwrap();
        assert!(!material.header.tile_u);
        assert!(!material.header.tile_v);
    }

    #[test]
    fn concurrent_material_writers_keep_the_first_plan_entry_and_prior_stage_receipt() {
        let temp = tempfile::tempdir().unwrap();
        let sink = Sink::loose(temp.path().to_owned());
        let owners = MaterialOwners::default();
        let external = regen_core::DataPath::new("Materials/existing.bgsm").unwrap();
        let shared = regen_core::DataPath::new("Materials/shared.bgsm").unwrap();
        let existing = sink.put(&external, b"earlier stage", test_outputs(&sink, &owners, 12).by).unwrap();
        let external_path = temp.path().join(external.as_str());
        let shared_path = temp.path().join(shared.as_str());
        write_bytes_once(&shared_path, b"later entry", &test_outputs(&sink, &owners, 9)).unwrap();

        let start = std::sync::Barrier::new(8);
        let publish = |rank| {
            let job = test_outputs(&sink, &owners, rank);
            start.wait();
            write_bytes_once(&shared_path, &[rank as u8], &job).unwrap();
            write_bytes_once(&external_path, &[rank as u8], &job).unwrap();
        };
        std::thread::scope(|scope| {
            for rank in 0..8 {
                let publish = &publish;
                scope.spawn(move || publish(rank));
            }
        });
        assert_eq!(std::fs::read(shared_path).unwrap(), [0]);
        let winner = sink.receipt(&shared).unwrap();
        assert_eq!(winner.by, test_outputs(&sink, &owners, 0).by);
        assert_eq!(winner.blake3, *blake3::hash(&[0]).as_bytes());
        assert_eq!(sink.receipt(&external), Some(existing));
        assert_eq!(std::fs::read(external_path).unwrap(), b"earlier stage");
    }

    #[test]
    fn failed_material_write_or_synthesis_leaves_no_output_or_poisoned_state() {
        let temp = std::env::temp_dir().join(format!(
            "conversion_gamebryo_material_retry_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let data_root = temp.join("data");
        let blocked_parent = data_root.join("Materials/Test");
        std::fs::create_dir_all(blocked_parent.parent().unwrap()).unwrap();
        std::fs::write(&blocked_parent, b"not a directory").unwrap();
        let material_path = blocked_parent.join("retry.bgsm");
        let spec = GamebryoMaterialSpec {
            textures: vec!["Textures/Test/d.dds".to_string()],
            ..GamebryoMaterialSpec::default()
        };
        let written = Sink::loose(data_root.clone());
        let owners = MaterialOwners::default();
        let unrooted = SourceTextures::default();

        assert!(write_material_once(&material_path, &spec, &test_outputs(&written, &owners, 1), &unrooted).is_err());
        std::fs::remove_file(&blocked_parent).unwrap();
        write_material_once(&material_path, &spec, &test_outputs(&written, &owners, 1), &unrooted).unwrap();
        assert!(material_path.is_file());
        assert_eq!(written.receipts().len(), 1);

        let upper = GamebryoMaterialSpec { textures: vec!["Textures/TEST/D.dds".to_string()], ..spec.clone() };
        assert_eq!(material_spec_hash(&upper), material_spec_hash(&spec));
        write_material_once(&material_path, &upper, &test_outputs(&written, &owners, 2), &unrooted).unwrap();
        assert_eq!(source_vfs::read(&material_path).unwrap(), bgsm::write(&fo4_bgsm_from_spec(&spec)));
        let backup = material_path.with_extension("bak");
        std::fs::rename(&material_path, &backup).unwrap();
        std::fs::create_dir(&material_path).unwrap();
        let previous = written.receipts();
        assert!(write_material_once(&material_path, &upper, &test_outputs(&written, &owners, 0), &unrooted).is_err());
        assert_eq!(written.receipts(), previous);
        std::fs::remove_dir(&material_path).unwrap();
        std::fs::rename(backup, &material_path).unwrap();
        write_material_once(&material_path, &upper, &test_outputs(&written, &owners, 0), &unrooted).unwrap();
        assert_eq!(source_vfs::read(&material_path).unwrap(), bgsm::write(&fo4_bgsm_from_spec(&upper)));
        assert_eq!(written.receipts()[0].blake3, *blake3::hash(&source_vfs::read(&material_path).unwrap()).as_bytes());

        let _ = std::fs::remove_dir_all(temp);

        let temp = std::env::temp_dir().join(format!(
            "conversion_gamebryo_nif_failure_cleanup_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let fixture = crate_fixture(&temp);
        let mod_path = temp.join("mod");
        let data_root = mod_path.join("data");
        let blocked_material_root = data_root.join("Materials/Test");
        std::fs::create_dir_all(blocked_material_root.parent().unwrap()).unwrap();
        std::fs::write(&blocked_material_root, b"not a directory").unwrap();
        let sink = Arc::new(SinkSet {
            ba2: Some(Ba2ShardWriter::new(temp.join("spill")).unwrap()),
            loose: LooseSink {
                enabled: false,
                mod_root: mod_path.clone(),
            },
            terrain: TerrainSidecarSink::default(),
        });
        let entry = GamebryoNifEntry {
            source_path: "Meshes/fnv/clutter/crate/testcrate01.nif".to_string(),
            resolved_path: fixture.to_string_lossy().to_string(),
            output_subpath: None,
            weapon_role: None,
            oblivion_ground_model: false,
            power_armor_piece: None,
            female_refit: false,
        };

        let result = convert_entry(
            &entry,
            &mod_path,
            "fnv",
            "fo4",
            "Materials/Test/gamebryo",
            &test_outputs(
                &Sink::new(data_root.clone(), Some(sink.clone() as Arc<dyn regen_core::ArchiveSink>)),
                &MaterialOwners::default(),
                0,
            ),
            &ConvertFileOptions::default(),
            &[],
            &SourceTextures::default(),
            LegacyWornModel::default(),
        );

        assert!(result.is_err());
        let output_dir = data_root.join("Meshes/clutter/crate");
        assert!(!output_dir.join("testcrate01.nif").exists());
        if source_vfs::is_dir(&output_dir) {
            assert_eq!(std::fs::read_dir(&output_dir).unwrap().count(), 0);
        }
        assert!(
            sink.ba2
                .as_ref()
                .unwrap()
                .streamed_rel_paths()
                .iter()
                .all(|path| !path.ends_with(".nif"))
        );

        let _ = std::fs::remove_dir_all(temp);
    }

    fn write_cube_dds(path: &Path) {
        let mut image = directxtex_native::ScratchImage::default();
        image
            .initialize_cube(directxtex_native::DXGI_FORMAT_R8G8B8A8_UNORM, 8, 8, 1, 1, directxtex_native::CP_FLAGS_NONE)
            .unwrap();
        let bytes = image.save_dds(directxtex_native::DDS_FLAGS_NONE).unwrap().buffer().to_vec();
        std::fs::write(path, bytes).unwrap();
    }

    fn write_flat_2d_dds(path: &Path) {
        let mut image = directxtex_native::ScratchImage::default();
        image
            .initialize_2d(
                directxtex_native::DXGI_FORMAT_R8G8B8A8_UNORM,
                8,
                8,
                1,
                1,
                directxtex_native::CP_FLAGS_NONE,
            )
            .unwrap();
        let bytes = image
            .save_dds(directxtex_native::DDS_FLAGS_NONE)
            .unwrap()
            .buffer()
            .to_vec();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn legacy_glow_slot_and_emissive_become_fo4_emittance() {
        let d = "Textures/Sign/Neon.dds".to_string();
        let base = GamebryoMaterialSpec { textures: vec![d.clone(), "Textures/Sign/Neon_n.dds".to_string(), String::new()], ..Default::default() };
        let material = fo4_bgsm_from_spec(&base);
        assert!(!material.EmitEnabled && !material.Glowmap && material.GlowTexture.is_none());
        let black = GamebryoMaterialSpec { emissive_color: Some([0.0; 3]), emissive_mult: 1.0, ..base.clone() };
        assert_eq!(material_spec_hash(&black), material_spec_hash(&base), "non-emitters keep their material names");

        let glow = GamebryoMaterialSpec { textures: vec![d.clone(), base.textures[1].clone(), "Textures/Sign/Neon_g.dds".to_string()], ..base.clone() };
        let material = fo4_bgsm_from_spec(&glow);
        assert!(material.EmitEnabled && material.Glowmap);
        assert_eq!(material.GlowTexture.as_deref(), Some("Sign/Neon_g.dds"));
        assert_eq!((material.EmittanceColor, material.EmittanceMult), (Some([1.0; 3]), 1.0));

        let tinted = GamebryoMaterialSpec { emissive_color: Some([1.0, 0.5, 0.0]), emissive_mult: 7.5, ..glow.clone() };
        let material = fo4_bgsm_from_spec(&tinted);
        assert_eq!((material.EmittanceColor, material.EmittanceMult), (Some([1.0, 0.5, 0.0]), 7.5));
        assert_ne!(material_spec_hash(&tinted), material_spec_hash(&glow));

        let bare = GamebryoMaterialSpec { emissive_color: Some([1.0; 3]), emissive_mult: 2.0, ..base.clone() };
        assert_eq!(fo4_bgsm_from_spec(&bare).GlowTexture.as_deref(), Some("Sign/Neon.dds"));
        let masked = GamebryoMaterialSpec { textures: vec![d.clone(), base.textures[1].clone(), "Textures/Sign/Neon_m.dds".to_string()], ..bare.clone() };
        assert_eq!(fo4_bgsm_from_spec(&masked).GlowTexture.as_deref(), Some("Sign/Neon.dds"));

        let pulsing = GamebryoMaterialSpec {
            textures: vec![d.clone(), base.textures[1].clone(), d.clone()],
            emissive_color: Some([0.0; 3]),
            emissive_mult: 2.0,
            emissive_animated: true,
            ..base.clone()
        };
        let material = fo4_bgsm_from_spec(&pulsing);
        assert_eq!(material.GlowTexture.as_deref(), Some("Sign/Neon.dds"));
        assert_eq!((material.EmittanceColor, material.EmittanceMult), (Some([0.0; 3]), 2.0), "dark until its animation lights it");

        let skin = GamebryoMaterialSpec { textures: vec![d.clone(), base.textures[1].clone(), "Textures/Skin/Arm_sk.dds".to_string()], flags_1: SLSF1_SKIN_TINT, ..base.clone() };
        assert!(fo4_bgsm_from_spec(&skin).GlowTexture.is_none());
        assert!(fo4_bgsm_from_spec(&skin).SpecularEnabled, "FO4's hands beside it shine");
        let hair = GamebryoMaterialSpec { textures: vec![d.clone(), base.textures[1].clone(), "Textures/Hair/H_hl.dds".to_string()], ..base.clone() };
        assert!(fo4_bgsm_from_spec(&hair).GlowTexture.is_none());
        let misfiled = GamebryoMaterialSpec { textures: vec![d.clone(), base.textures[1].clone(), "Textures/Sign/Neon_n.dds".to_string()], ..base.clone() };
        assert!(fo4_bgsm_from_spec(&misfiled).GlowTexture.is_none());
    }

    #[test]
    fn material_spec_carries_slots_flags_scalars_and_hashes_flags() {
        let spec = GamebryoMaterialSpec {
            textures: vec![
                "Textures/Clutter/Crate/CrateLarge01.dds".to_string(),
                "Textures/Clutter/Crate/CrateLarge01_n.dds".to_string(),
                String::new(),
                String::new(),
                "Textures/Cubemaps/MetalChrome01Cube_e.dds".to_string(),
                "Textures/Clutter/Crate/CrateLarge01_m.dds".to_string(),
            ],
            flags_1: SLSF1_SPECULAR | SLSF1_ENVIRONMENT_MAPPING,
            flags_2: 0,
            specular_strength: 0.75,
            smoothness: 0.42,
            environment_map_scale: 0.30,
            ..GamebryoMaterialSpec::default()
        };

        let material = fo4_bgsm_from_spec(&spec);

        assert_eq!(material.DiffuseTexture, "Clutter/Crate/CrateLarge01.dds");
        assert_eq!(material.NormalTexture, "Clutter/Crate/CrateLarge01_n.dds");
        assert_eq!(
            material.SmoothSpecTexture, "Clutter/Crate/CrateLarge01_s.dds",
            "the _s map synthesized by the texture engine"
        );
        assert_eq!(
            material.EnvmapTexture.as_deref(),
            Some("Cubemaps/MetalChrome01Cube_e.dds")
        );
        assert!(material.SpecularEnabled);
        assert!((material.SpecularMult - 0.75).abs() < 1e-6);
        assert!((material.Smoothness - 0.42).abs() < 1e-6);
        assert_eq!(material.header.env_mapping, Some(true));
        assert!((material.header.env_mapping_mask_scale.unwrap() - 0.30).abs() < 1e-6);
        assert!(
            material.GlowTexture.is_none(),
            "slot 5 is the env mask, not glow"
        );

        let spec = GamebryoMaterialSpec {
            textures: vec![
                "Textures/Landscape/Rocks/Rock01.dds".to_string(),
                "Textures/Landscape/Rocks/Rock01_n.dds".to_string(),
            ],
            flags_1: SLSF1_SPECULAR,
            flags_2: 0,
            specular_strength: 1.0,
            smoothness: 0.1,
            environment_map_scale: 1.0,
            ..GamebryoMaterialSpec::default()
        };

        let material = fo4_bgsm_from_spec(&spec);

        assert_eq!(material.header.env_mapping, Some(false));
        assert!(material.EnvmapTexture.is_none());
        assert_eq!(
            material.header.env_mapping_mask_scale,
            Some(1.0),
            "vanilla FO4 writes 1.0 even when env mapping is off"
        );

        let spec = GamebryoMaterialSpec {
            textures: vec![
                "Textures/Signs/NeonSign.dds".to_string(),
                "Textures/Signs/NeonSign_n.dds".to_string(),
                "Textures/Signs/NeonSign_g.dds".to_string(),
            ],
            flags_1: 0,
            flags_2: SLSF2_GLOW_MAP,
            specular_strength: 1.0,
            smoothness: 0.1,
            environment_map_scale: 1.0,
            ..GamebryoMaterialSpec::default()
        };

        let material = fo4_bgsm_from_spec(&spec);

        assert_eq!(
            material.GlowTexture.as_deref(),
            Some("Signs/NeonSign_g.dds")
        );
        assert!(material.Glowmap);

        let base = GamebryoMaterialSpec {
            textures: vec!["Textures/A.dds".to_string(), "Textures/A_n.dds".to_string()],
            flags_1: 0,
            flags_2: 0,
            specular_strength: 1.0,
            smoothness: 0.5,
            environment_map_scale: 1.0,
            ..GamebryoMaterialSpec::default()
        };
        let mut env_mapped = base.clone();
        env_mapped.flags_1 = SLSF1_ENVIRONMENT_MAPPING;

        assert_ne!(
            material_spec_hash(&base),
            material_spec_hash(&env_mapped),
            "two materials sharing a texture set but differing in flags must not collide"
        );
        let mut tinted = base.clone();
        tinted.specular_color = Some([0.1, 0.2, 0.3]);
        assert_eq!(fo4_bgsm_from_spec(&tinted).SpecularColor, [0.1, 0.2, 0.3]);
        assert_ne!(material_spec_hash(&base), material_spec_hash(&tinted));
        tinted.specular_color = Some([1.0; 3]);
        assert_eq!(material_spec_hash(&base), material_spec_hash(&tinted));
    }

    #[test]
    fn relocated_textures_are_followed_by_texture_slots() {
        let source_textures = SourceTextures {
            relocated: HashSet::from(["textures/gore/meat_n.dds".to_string()]),
            namespace: "FalloutNV".to_string(),
            ..SourceTextures::default()
        };
        let mut nif = NifFile::new("fo4");
        let textures = [r"textures\gore\Meat.dds", r"textures\gore\Meat_N.dds", "", "", "", "", "", r"textures\gore\Meat_s.dds"]
            .map(|t| NifValue::String(t.into()))
            .to_vec();
        let set = nif.add_block("BSShaderTextureSet", Some([("Textures".to_string(), NifValue::Array(textures))].into_iter().collect()));

        follow_relocated_textures(&mut nif, &source_textures);

        let Some(NifValue::Array(values)) = nif.blocks[set].get_field("Textures") else { panic!("texture array") };
        let path = |i: usize| match &values[i] {
            NifValue::String(path) => path.as_str(),
            _ => panic!("string slot"),
        };
        assert_eq!(path(0), r"textures\gore\Meat.dds");
        assert_eq!(path(1), r"textures\FalloutNV\gore\Meat_N.dds");
        assert_eq!(path(7), r"textures\FalloutNV\gore\Meat_s.dds");
    }

    #[test]
    fn alternate_texture_set_becomes_a_material_swap() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = dir.path().join("data");
        let mut nif = NifFile::new("fo4");
        let textures = [r"armor\vaultsuit\outfitm.dds", r"armor\vaultsuit\outfitm_n.dds"].map(|t| NifValue::String(t.into())).to_vec();
        let set = nif.add_block("BSShaderTextureSet", Some([("Textures".to_string(), NifValue::Array(textures))].into_iter().collect()));
        let shader = nif.add_block("BSLightingShaderProperty", Some([("Texture Set".to_string(), NifValue::Ref(set as i32))].into_iter().collect()));
        let shapes = ["UpperBody:0", "Arms:0"].map(|name| {
            nif.add_block(
                "BSSubIndexTriShape",
                Some([("Name".to_string(), NifValue::String(name.into())), ("Shader Property".to_string(), NifValue::Ref(shader as i32))].into_iter().collect()),
            )
        });
        let nif_path = data_root.join("Meshes/armor/vaultsuit/outfit.nif");
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();
        nif.save(Some(nif_path.clone())).unwrap();

        let swap = MaterialSwap {
            model: r"armor\vaultsuit\outfit.nif".into(),
            shape: "upperbody".into(),
            original: r"armor\vaultsuit\outfit_UpperBody.bgsm".into(),
            replacement: r"armor\vaultsuit\outfit_UpperBody_104183.bgsm".into(),
            diffuse: r"armor\vaultsuit\outfit21m.dds".into(),
            normal: r"Textures\armor\vaultsuit\outfit21m_n.dds".into(),
            smooth_spec: String::new(),
            index: 0,
        };
        synthesize_materials(&nif_path, dir.path(), "Materials/Test/gamebryo", &test_outputs(&Sink::loose(data_root.clone()), &MaterialOwners::default(), 0), None, &[swap], &SourceTextures::default())
            .unwrap();

        let nif = NifFile::load(nif_path).unwrap();
        let material_of = |shape: usize| {
            let shader = shader_of(&nif.blocks[shape]).unwrap();
            match nif.blocks[shader].get_field("Name") {
                Some(NifValue::String(name)) => (shader, name.trim_end_matches('\0').to_string()),
                other => panic!("{other:?}"),
            }
        };
        let (upper_shader, upper) = material_of(shapes[0]);
        let (arms_shader, arms) = material_of(shapes[1]);
        assert_ne!(upper_shader, arms_shader, "the swapped shape got its own shader block");
        assert_eq!(upper, r"materials\armor\vaultsuit\outfit_UpperBody.bgsm");
        assert!(arms.starts_with(r"Materials\Test\gamebryo\gamebryo_"), "{arms}");
        let read = |rel: &str| bgsm::parse(&source_vfs::read(data_root.join("materials").join(rel)).unwrap()).unwrap();
        let own = read("armor/vaultsuit/outfit_UpperBody.bgsm");
        let swapped = read("armor/vaultsuit/outfit_UpperBody_104183.bgsm");
        assert_eq!(own.DiffuseTexture.trim_end_matches('\0'), "armor/vaultsuit/outfitm.dds");
        assert_eq!(swapped.DiffuseTexture.trim_end_matches('\0'), "armor/vaultsuit/outfit21m.dds");
        assert_eq!(swapped.NormalTexture.trim_end_matches('\0'), "armor/vaultsuit/outfit21m_n.dds");
        assert_eq!(swapped.SmoothSpecTexture.trim_end_matches('\0'), "armor/vaultsuit/outfit21m_s.dds");
        assert_eq!(swapped.SpecularMult, own.SpecularMult, "everything else is the shape's own material");
        assert_eq!(model_key("Meshes/Armor/VaultSuit/Outfit.NIF"), r"armor\vaultsuit\outfit.nif");
    }

    #[test]
    fn a_see_through_swapped_shape_blends_as_a_decal() {
        let dir = tempfile::tempdir().unwrap();
        let data_root = dir.path().join("data");
        let mut nif = NifFile::new("fo4");
        let textures = [r"clutter\blood.dds", r"clutter\blood_n.dds"].map(|t| NifValue::String(t.into())).to_vec();
        let set = nif.add_block("BSShaderTextureSet", Some([("Textures".to_string(), NifValue::Array(textures))].into_iter().collect()));
        let alpha = nif.add_block("NiAlphaProperty", Some([("Flags".to_string(), NifValue::UInt(4333))].into_iter().collect()));
        let shader = nif.add_block(
            "BSLightingShaderProperty",
            Some([("Texture Set".to_string(), NifValue::Ref(set as i32)), ("Alpha".to_string(), NifValue::Float(0.5))].into_iter().collect()),
        );
        let shape = nif.add_block(
            "BSTriShape",
            Some(
                [
                    ("Name".to_string(), NifValue::String("Blood:0".into())),
                    ("Shader Property".to_string(), NifValue::Ref(shader as i32)),
                    ("Alpha Property".to_string(), NifValue::Ref(alpha as i32)),
                ]
                .into_iter()
                .collect(),
            ),
        );
        let nif_path = data_root.join("Meshes/clutter/blood.nif");
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();
        nif.save(Some(nif_path.clone())).unwrap();
        let swap = MaterialSwap {
            model: r"clutter\blood.nif".into(),
            shape: "Blood:0".into(),
            original: r"swaps\blood_0.bgsm".into(),
            replacement: r"swaps\blood_0_90CB8F.bgsm".into(),
            diffuse: r"clutter\splatter.dds".into(),
            normal: r"clutter\splatter_n.dds".into(),
            smooth_spec: String::new(),
            index: 0,
        };
        synthesize_materials(&nif_path, dir.path(), "Materials/Test/gamebryo", &test_outputs(&Sink::loose(data_root.clone()), &MaterialOwners::default(), 0), None, &[swap], &SourceTextures::default())
            .unwrap();

        for name in ["blood_0", "blood_0_90CB8F"] {
            let header = bgsm::parse(&source_vfs::read(data_root.join(format!("materials/swaps/{name}.bgsm"))).unwrap()).unwrap().header;
            assert!(header.decal, "{name}: FO4 draws a blended lit shape only as a decal");
            assert_eq!((header.alpha_blend_mode0, header.alpha_blend_mode1, header.alpha_blend_mode2), (1, 6, 7), "{name}");
        }
        let nif = NifFile::load(nif_path).unwrap();
        assert!(nif.blocks[shape].get_field("Alpha Property").unwrap().as_i64() >= 0);
        let flags = shader_u64(&nif.blocks[shader_of(&nif.blocks[shape]).unwrap()], "Shader Flags 1");
        assert_eq!(flags & (SLSF1_DECAL | SLSF1_CAST_SHADOWS), SLSF1_DECAL);
    }

    #[test]
    fn alternate_textures_pick_their_shape_by_source_index_not_by_name() {
        let mut source = NifFile::new("fo4");
        let source_names =
            ["Arms", "Arms", "MeatCapBody", "MeatCapBody", "MeatCapLimbs", "MeatCapLimbs", "UpperBody", "UpperBody", "meatneck", "meathead", "Upperbody"];
        for name in source_names {
            source.add_block("NiTriShape", Some([("Name".to_string(), NifValue::String(name.into()))].into_iter().collect()));
        }
        let dir = tempfile::tempdir().unwrap();
        let data_root = dir.path().join("data");
        let mut nif = NifFile::new("fo4");
        let shader_for = |nif: &mut NifFile, texture: &str| {
            let textures = vec![NifValue::String(texture.into()), NifValue::String(texture.replace(".dds", "_n.dds"))];
            let set = nif.add_block("BSShaderTextureSet", Some([("Textures".to_string(), NifValue::Array(textures))].into_iter().collect()));
            nif.add_block("BSLightingShaderProperty", Some([("Texture Set".to_string(), NifValue::Ref(set as i32))].into_iter().collect()))
        };
        let armor = shader_for(&mut nif, r"armor\combatarmor\outfitm.dds");
        let skin = shader_for(&mut nif, r"characters\male\headhuman.dds");
        let shapes = [("Arms", armor), ("Arms", armor), ("UpperBody", armor), ("UpperBody", armor), ("Upperbody", skin)].map(|(name, shader)| {
            nif.add_block(
                "BSSubIndexTriShape",
                Some([("Name".to_string(), NifValue::String(name.into())), ("Shader Property".to_string(), NifValue::Ref(shader as i32))].into_iter().collect()),
            )
        });
        let nif_path = data_root.join("Meshes/armor/combatarmor/m/outfitm.nif");
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();
        let row = |shape: &str, index: u32, tag: &str| MaterialSwap {
            model: r"armor\combatarmor\m\outfitm.nif".into(),
            shape: shape.into(),
            original: format!(r"swaps\armor\combatarmor\m\outfitm_{tag}.bgsm"),
            replacement: format!(r"swaps\armor\combatarmor\m\outfitm_{tag}_0615C1.bgsm"),
            diffuse: r"armor\rivetcitysecurity\uniformm.dds".into(),
            normal: r"armor\combatarmor\outfitm_n.dds".into(),
            smooth_spec: String::new(),
            index,
        };
        let swaps = [row("Arms1", 1, "arms1"), row("UpperBody", 7, "upperbody"), row("UpperBody", 6, "upperbody")];
        synthesize_nif_materials(
            &mut nif,
            &nif_path,
            dir.path(),
            "Materials/Test/gamebryo",
            &test_outputs(&Sink::loose(data_root.clone()), &MaterialOwners::default(), 0),
            None,
            &swap_targets(&source, &swaps),
            &SourceTextures::default(),
        )
        .unwrap();

        let nif = NifFile::load(nif_path).unwrap();
        let material_of = |shape: usize| match nif.blocks[shader_of(&nif.blocks[shape]).unwrap()].get_field("Name") {
            Some(NifValue::String(name)) => name.trim_end_matches('\0').to_string(),
            other => panic!("{other:?}"),
        };
        let materials: Vec<String> = shapes.iter().map(|shape| material_of(*shape)).collect();
        assert!(materials[0].starts_with(r"Materials\Test\gamebryo\gamebryo_"), "the first Arms keeps its own material: {materials:?}");
        assert_eq!(materials[1], r"materials\swaps\armor\combatarmor\m\outfitm_arms1.bgsm", "\"Arms1\" is the second Arms");
        assert_eq!(materials[2], r"materials\swaps\armor\combatarmor\m\outfitm_upperbody.bgsm");
        assert_eq!(materials[3], r"materials\swaps\armor\combatarmor\m\outfitm_upperbody.bgsm");
        assert!(materials[4].starts_with(r"Materials\Test\gamebryo\gamebryo_"), "the head skin keeps its material: {materials:?}");
        assert_ne!(materials[4], materials[0], "{materials:?}");
    }

    #[test]
    fn skin_tint_materials_get_a_diffuse_at_the_fo4_skin_mean() {
        let dir = tempfile::tempdir().unwrap();
        let source_root = dir.path().join("source");
        let texture = source_root.join("textures/characters/male/upperbodymale.dds");
        std::fs::create_dir_all(texture.parent().unwrap()).unwrap();
        let mut rgba = [151u8, 119, 93, 255].repeat(16);
        rgba[0..3].copy_from_slice(&[191, 151, 118]);
        rgba[4..7].copy_from_slice(&[111, 87, 68]);
        directxtex_native::write_dds_rgba_image(&texture, 4, 4, &rgba, "R8G8B8A8_UNORM", false).unwrap();
        let mod_path = dir.path().join("mod");
        std::fs::create_dir_all(mod_path.join("data")).unwrap();
        let sink = Sink::loose(mod_path.join("data"));
        let owners = MaterialOwners::default();
        let outputs = test_outputs(&sink, &owners, 0);
        let mut tinted = GamebryoMaterialSpec {
            textures: vec!["textures\\characters\\male\\upperbodymale.dds".into()],
            flags_1: SLSF1_SKIN_TINT,
            ..GamebryoMaterialSpec::default()
        };
        let mut untinted = GamebryoMaterialSpec { flags_1: 0, ..tinted.clone() };
        retarget_skin_tint_diffuse(&mut tinted, Some(&source_root), &mod_path, &outputs, &SourceTextures::default()).unwrap();
        retarget_skin_tint_diffuse(&mut untinted, Some(&source_root), &mod_path, &outputs, &SourceTextures::default()).unwrap();
        assert_eq!(tinted.textures[0], "characters/male/upperbodymale_fo4skin.dds");
        assert_eq!(untinted.textures[0], "textures\\characters\\male\\upperbodymale.dds", "untinted shapes keep FNV's texture");
        let copy = directxtex_native::read_dds_rgba_image(&mod_path.join("data/textures/characters/male/upperbodymale_fo4skin.dds")).unwrap();
        let mean = (0..3).map(|c| copy.rgba.chunks_exact(4).map(|t| f64::from(t[c])).sum::<f64>() / 16.0).collect::<Vec<_>>();
        for c in 0..3 {
            assert!((mean[c] - crate::phase::face::FO4_MALE_BODY_MEAN[c]).abs() < 4.0, "channel {c}: {mean:?}");
        }
        assert!(copy.rgba[0] > copy.rgba[4], "contrast kept");
        assert_eq!(fo4_skin_mean_for("characters/childfemale/upperbodyfemale.dds"), None);
        assert_eq!(fo4_skin_mean_for("Characters/Female/HandFemale.dds"), Some(FO4_FEMALE_HANDS_MEAN));
        assert_eq!(fo4_skin_mean_for("characters/imperial/male/LegMale.dds"), Some(crate::phase::face::FO4_MALE_BODY_MEAN), "Oblivion's skin sits under its race");
        assert_eq!(fo4_skin_mean_for("characters/orc/female/handfemale.dds"), Some(FO4_FEMALE_HANDS_MEAN));
    }

    #[test]
    fn shader_uv_transform_reaches_the_bgsm_and_its_name() {
        let uv = |u: f64, v: f64| NifValue::Struct([("u".into(), NifValue::Float(u)), ("v".into(), NifValue::Float(v))].into_iter().collect());
        let mut shader = nif_core_native::model::NifBlock::new(0, "BSLightingShaderProperty");
        shader.set_field("UV Offset", uv(0.0, 0.0));
        shader.set_field("UV Scale", uv(1.0, 1.0));
        assert_eq!(shader_uv_transform(&shader), None);
        shader.set_field("UV Offset", uv(-0.5, 0.25));
        shader.set_field("UV Scale", uv(2.0, 3.0));
        let spec = GamebryoMaterialSpec { textures: vec!["textures/water.dds".into()], ..GamebryoMaterialSpec::default() };
        let tiled = GamebryoMaterialSpec { uv_transform: shader_uv_transform(&shader), ..spec.clone() };
        assert_ne!(material_spec_hash(&tiled), material_spec_hash(&spec));
        let header = fo4_bgsm_from_spec(&tiled).header;
        assert_eq!([header.u_offset, header.v_offset, header.u_scale, header.v_scale], [-0.5, 0.25, 2.0, 3.0]);
        let header = fo4_bgsm_from_spec(&spec).header;
        assert_eq!([header.u_offset, header.v_offset, header.u_scale, header.v_scale], [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn tall_grass_and_alpha_property_drive_synthesized_render_state() {
        let spec = GamebryoMaterialSpec {
            textures: vec!["Textures/Landscape/Grass/GrassWastelandComp01.dds".to_string()],
            flags_1: SLSF1_OWN_EMIT,
            flags_2: SLSF2_DOUBLE_SIDED | SLSF2_TREE_ANIM,
            smoothness: 0.282,
            texture_clamp_mode: 3,
            alpha_test_ref: 100,
            alpha_test: true,
            two_sided: true,
            tree: true,
            ..GamebryoMaterialSpec::default()
        };

        let material = fo4_bgsm_from_spec(&spec);

        assert!(material.header.tile_u);
        assert!(material.header.tile_v);
        assert!(material.header.alpha_test);
        assert_eq!(material.header.alpha_test_ref, 100);
        assert!(material.header.non_occluder, "cutouts are see-through for previs");
        assert!(material.header.two_sided);
        assert!(material.Tree);
        assert!(!material.EmitEnabled);
        assert!((material.Smoothness - 0.282).abs() < 1e-6);

        let mut nif = NifFile::new("fo4");
        let shader_id = nif.add_block("BSLightingShaderProperty", None);
        let alpha_id = nif.add_block(
            "NiAlphaProperty",
            Some(indexmap::IndexMap::from([
                ("Flags".to_string(), NifValue::UInt(4844)),
                ("Threshold".to_string(), NifValue::UInt(100)),
            ])),
        );
        nif.add_block(
            "BSTriShape",
            Some(indexmap::IndexMap::from([
                (
                    "Shader Property".to_string(),
                    NifValue::Ref(shader_id as i32),
                ),
                ("Alpha Property".to_string(), NifValue::Ref(alpha_id as i32)),
            ])),
        );

        assert_eq!(
            alpha_settings_by_shader(&nif).get(&shader_id),
            Some(&(true, 100, None))
        );
    }

    #[test]
    fn dangling_textures_relocate_then_fall_back_only_when_the_source_tree_lacks_them() {
        let tmp = tempfile::tempdir().unwrap();
        for file in [
            "armor/real.dds",
            "dlc03/creatures/robobrain/robobrain_enclave.dds",
            "weapons/1stpersonrifle.dds",
            "weapons/1stpersonpistol.dds",
            "weapons/pistol.dds",
            "armor/a/outfit.dds",
            "armor/b/outfit.dds",
            "landscape/lod/w/normals/x.n.level4.dds",
        ] {
            let path = tmp.path().join("textures").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"dds").unwrap();
        }
        let textures = SourceTextures::scan(std::iter::once(tmp.path().to_path_buf()));
        let spec_for = |diffuse: &str| GamebryoMaterialSpec { textures: vec![diffuse.to_string()], ..GamebryoMaterialSpec::default() };
        let resolved = |diffuse: &str| {
            let mut spec = spec_for(diffuse);
            relocate_dangling_textures(&mut spec, &textures);
            spec.textures[0].clone()
        };

        assert_eq!(resolved("armor/REAL.dds"), "armor/REAL.dds", "case-insensitive; existing paths keep their case");
        assert_eq!(resolved("creatures/robobrain/robobrain_enclave.dds"), "dlc03/creatures/robobrain/robobrain_enclave.dds");
        assert_eq!(resolved("weapons/rifle.dds"), "weapons/1stpersonrifle.dds");
        assert_eq!(resolved("weapons/pistol/1stpersonpistol.dds"), "weapons/1stpersonpistol.dds");
        assert_eq!(resolved("weapons/pistol/pistol.dds"), "weapons/pistol.dds");
        assert_eq!(resolved("armor/c/outfit.dds"), DANGLING_DIFFUSE_FALLBACK, "several same-named candidates stay ambiguous");
        assert_eq!(resolved("landscape/lod/w/diffuse/x.n.level4.dds"), DANGLING_DIFFUSE_FALLBACK, "LOD normals are not diffuses");
        assert_eq!(resolved("armor/gone.dds"), DANGLING_DIFFUSE_FALLBACK);

        for (glow, kept) in [("armor/gone_g.dds", false), ("armor/real.dds", true)] {
            let mut lit = spec_for("armor/real.dds");
            lit.textures.extend([String::new(), glow.to_string()]);
            lit.emissive_color = Some([0.65; 3]);
            lit.emissive_mult = 1.0;
            relocate_dangling_textures(&mut lit, &textures);
            let material = fo4_bgsm_from_spec(&lit);
            assert_eq!((material.Glowmap, material.EmitEnabled), (kept, kept), "{glow}");
        }

        let new_vegas = tmp.path().join("FNV");
        std::fs::create_dir_all(new_vegas.join("fnv/armor")).unwrap();
        std::fs::write(new_vegas.join("fnv/armor/gone_g.dds"), b"dds").unwrap();
        let on_new_vegas = SourceTextures { root: Some("fo3"), new_vegas: Some(new_vegas), ..SourceTextures::scan(std::iter::once(tmp.path().to_path_buf())) };
        let mut lit = spec_for("armor/real.dds");
        lit.textures.extend([String::new(), "armor/gone_g.dds".to_string()]);
        relocate_dangling_textures(&mut lit, &on_new_vegas);
        let mut material = fo4_bgsm_from_spec(&lit);
        on_new_vegas.root_bgsm(&mut material);
        assert!(material.EmitEnabled);
        assert_eq!(material.GlowTexture.as_deref(), Some("fnv/armor/gone_g.dds"));
        assert_eq!(material.DiffuseTexture, "fo3/armor/real.dds");

        let mut refs = [r"textures\armor\real.dds", r"textures\weapons\rifle.dds", r"textures\armor\gone.dds"].map(str::to_string).to_vec();
        textures.extend_with_relocated(&mut refs);
        assert_eq!(refs[3..], ["textures/weapons/1stpersonrifle.dds"]);

        let mut no_index = spec_for("armor/gone.dds");
        relocate_dangling_textures(&mut no_index, &SourceTextures::default());
        assert_eq!(no_index.textures[0], "armor/gone.dds");
    }

    #[test]
    fn effect_shader_source_texture_relocates_or_falls_back_but_greyscale_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("textures/dlc03/effects/ramp.dds");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"dds").unwrap();
        let textures = SourceTextures::scan(std::iter::once(tmp.path().to_path_buf()));
        let mut nif = NifFile::new("fo4");
        let moved = nif.add_block("BSEffectShaderProperty", None);
        nif.blocks[moved].set_field("Source Texture", NifValue::String("textures\\effects\\ramp.dds".into()));
        let lost = nif.add_block("BSEffectShaderProperty", None);
        nif.blocks[lost].set_field("Source Texture", NifValue::String("effects\\gone.dds".into()));
        nif.blocks[lost].set_field("Greyscale Texture", NifValue::String("effects\\gone_grad.dds".into()));

        assert_eq!(relocate_effect_shader_textures(&mut nif, &textures), 2);
        assert_eq!(nif.blocks[moved].get_field("Source Texture"), Some(&NifValue::String("textures\\dlc03\\effects\\ramp.dds".into())));
        assert_eq!(nif.blocks[lost].get_field("Source Texture"), Some(&NifValue::String("textures\\shared\\flatgray01_d.dds".into())));
        assert_eq!(nif.blocks[lost].get_field("Greyscale Texture"), Some(&NifValue::String("effects\\gone_grad.dds".into())));
    }

    #[test]
    fn cubemap_in_the_diffuse_slot_becomes_the_environment_map() {
        let tmp = tempfile::tempdir().unwrap();
        let cube = tmp.path().join("textures/effects/bronze_e.dds");
        std::fs::create_dir_all(cube.parent().unwrap()).unwrap();
        let flat = tmp.path().join("textures/effects/flat_e.dds");
        write_flat_2d_dds(&flat);
        write_cube_dds(&cube);
        let mut spec = GamebryoMaterialSpec { textures: vec!["effects/bronze_e.dds".into()], ..GamebryoMaterialSpec::default() };
        move_cubemap_diffuse_to_env(&mut spec, Some(tmp.path()));
        assert_eq!(spec.textures[0], DANGLING_DIFFUSE_FALLBACK);
        assert_eq!(spec.textures[4], "effects/bronze_e.dds");

        let mut flat_spec = GamebryoMaterialSpec { textures: vec!["effects/flat_e.dds".into()], ..GamebryoMaterialSpec::default() };
        move_cubemap_diffuse_to_env(&mut flat_spec, Some(tmp.path()));
        assert_eq!(flat_spec.textures[0], "effects/flat_e.dds");
    }

    #[test]
    fn blended_decal_alpha_property_reaches_the_bgsm() {
        let mut nif = NifFile::new("fo4");
        let shader_id = nif.add_block("BSLightingShaderProperty", None);
        let alpha_id = nif.add_block(
            "NiAlphaProperty",
            Some(indexmap::IndexMap::from([
                ("Flags".to_string(), NifValue::UInt(4333)),
                ("Threshold".to_string(), NifValue::UInt(0)),
            ])),
        );
        nif.add_block(
            "BSTriShape",
            Some(indexmap::IndexMap::from([
                ("Shader Property".to_string(), NifValue::Ref(shader_id as i32)),
                ("Alpha Property".to_string(), NifValue::Ref(alpha_id as i32)),
            ])),
        );
        let (alpha_test, _, alpha_blend) = alpha_settings_by_shader(&nif)[&shader_id];
        assert!(!alpha_test);
        assert_eq!(alpha_blend, Some((6, 7)));

        let opaque = GamebryoMaterialSpec {
            textures: vec!["decals/Water_Stain.dds".to_string()],
            flags_1: SLSF1_DECAL | SLSF1_DYNAMIC_DECAL,
            flags_2: SLSF2_NO_FADE,
            ..GamebryoMaterialSpec::default()
        };
        let blended = GamebryoMaterialSpec { alpha_blend, ..opaque.clone() };

        let material = fo4_bgsm_from_spec(&blended);
        assert_eq!((material.header.alpha_blend_mode0, material.header.alpha_blend_mode1, material.header.alpha_blend_mode2), (1, 6, 7));
        assert!(material.header.decal && material.header.decal_nofade);
        assert_eq!(fo4_bgsm_from_spec(&opaque).header.alpha_blend_mode0, 0);
        assert!(material.header.non_occluder, "blended surfaces are see-through for previs");
        assert!(!fo4_bgsm_from_spec(&opaque).header.non_occluder, "solid surfaces keep occluding");
        assert_ne!(material_spec_hash(&blended), material_spec_hash(&opaque));
    }

    #[test]
    fn non_cube_envmap_is_substituted_only_when_source_root_resolves() {
        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path();
        let envmap_dir = source_root.join("textures/architecture/novac");
        std::fs::create_dir_all(&envmap_dir).unwrap();
        write_flat_2d_dds(&envmap_dir.join("motel_window_e.dds"));

        let mut spec = GamebryoMaterialSpec {
            textures: vec![
                "Textures/Architecture/Novac/motel_window.dds".to_string(),
                "Textures/Architecture/Novac/motel_window_n.dds".to_string(),
                String::new(),
                String::new(),
                "Textures/Architecture/Novac/motel_window_e.dds".to_string(),
            ],
            flags_1: SLSF1_ENVIRONMENT_MAPPING,
            flags_2: 0,
            specular_strength: 1.0,
            smoothness: 0.1,
            environment_map_scale: 1.0,
            ..GamebryoMaterialSpec::default()
        };

        let substituted = substitute_non_cube_envmap(
            &mut spec,
            Some(source_root),
            "Materials/Weapons/Novac/motel.bgsm",
        );

        assert!(substituted, "a 2D source must be reported as substituted");
        assert!(
            spec.textures[4].starts_with("Shared/Cubemaps/"),
            "slot 4 must now name a vanilla FO4 cubemap, got {:?}",
            spec.textures[4]
        );

        let mut spec = GamebryoMaterialSpec {
            textures: vec![
                "Textures/Gone/thing.dds".to_string(),
                "Textures/Gone/thing_n.dds".to_string(),
                String::new(),
                String::new(),
                "Textures/Gone/thing_e.dds".to_string(),
            ],
            flags_1: SLSF1_ENVIRONMENT_MAPPING,
            flags_2: 0,
            specular_strength: 1.0,
            smoothness: 0.1,
            environment_map_scale: 1.0,
            ..GamebryoMaterialSpec::default()
        };

        assert!(!substitute_non_cube_envmap(
            &mut spec,
            None,
            "Materials/Gone/thing.bgsm"
        ));
        assert_eq!(spec.textures[4], "Textures/Gone/thing_e.dds");

        let root = source_data_root(Path::new("X:/extracted/fnv/meshes/clutter/crate.nif"));
        assert_eq!(root, Some(PathBuf::from("X:/extracted/fnv")));
        assert_eq!(source_data_root(Path::new("crate.nif")), None);
    }

    #[test]
    fn empty_flag_word_means_unknown_and_honours_authored_env_map() {
        let spec = GamebryoMaterialSpec {
            textures: vec![
                "Textures/Clutter/Crate/CrateLarge01.dds".to_string(),
                "Textures/Clutter/Crate/CrateLarge01_n.dds".to_string(),
            ],
            flags_1: 0,
            flags_2: 0,
            specular_strength: 1.0,
            smoothness: 0.5,
            environment_map_scale: 1.0,
            ..GamebryoMaterialSpec::default()
        };

        let material = fo4_bgsm_from_spec(&spec);

        assert!(
            material.SpecularEnabled,
            "specular must not silently vanish"
        );
        assert_eq!(
            material.SmoothSpecTexture,
            "Clutter/Crate/CrateLarge01_s.dds"
        );
        assert_eq!(
            material.header.env_mapping,
            Some(false),
            "no slot-4 evidence means no env mapping"
        );

        let spec = GamebryoMaterialSpec {
            textures: vec![
                "Textures/Strip/Metal01.dds".to_string(),
                "Textures/Strip/Metal01_n.dds".to_string(),
                String::new(),
                String::new(),
                "Shared/Cubemaps/MetalChrome01Cube_e.dds".to_string(),
            ],
            flags_1: 0,
            flags_2: 0,
            specular_strength: 1.0,
            smoothness: 0.5,
            environment_map_scale: 0.5,
            ..GamebryoMaterialSpec::default()
        };

        let material = fo4_bgsm_from_spec(&spec);

        assert_eq!(material.header.env_mapping, Some(true));
        assert_eq!(
            material.EnvmapTexture.as_deref(),
            Some("Shared/Cubemaps/MetalChrome01Cube_e.dds")
        );
    }

    #[test]
    fn gamebryo_options_enable_legacy_skin_conversion() {
        let params = serde_json::json!({
            "translation_maps_dir": "X:/maps",
            "auto_skin_reference_body": "X:/body.nif",
            "emit_first_person": true,
            "first_person_reference": "X:/arms.nif",
            "morph_weight_cap": 0.25,
            "skin_policy": "preserve_source_rig",
        });

        let options = parse_convert_options(&params).unwrap();

        assert_eq!(options.translation_maps_dir, Some(PathBuf::from("X:/maps")));
        assert_eq!(
            options.auto_skin_reference_body,
            Some(PathBuf::from("X:/body.nif"))
        );
        assert!(options.emit_first_person);
        assert_eq!(
            options.first_person_reference,
            Some(PathBuf::from("X:/arms.nif"))
        );
        assert_eq!(options.morph_weight_cap, 0.25);
        assert_eq!(
            options.skin_policy,
            nif_core_native::skin::LegacySkinPolicy::PreserveSourceRig
        );
    }

    fn additive_fixture(root: &Path, rows: &[(&str, u64, &str)]) -> (PathBuf, PathBuf, Vec<usize>) {
        let mut nif = NifFile::new("fo4");
        let mut shaders = Vec::new();
        for (name, flags, shape_type) in rows {
            let shader = nif.add_block("BSEffectShaderProperty", Some([("Source Texture".to_string(), NifValue::String(r"textures\effects\glow.dds".into()))].into_iter().collect()));
            let alpha = nif.add_block("NiAlphaProperty", Some([("Flags".to_string(), NifValue::UInt(*flags))].into_iter().collect()));
            nif.add_block(*shape_type, Some([
                ("Name".to_string(), NifValue::String((*name).into())),
                ("Shader Property".to_string(), NifValue::Ref(shader as i32)),
                ("Alpha Property".to_string(), NifValue::Ref(alpha as i32)),
            ].into_iter().collect()));
            shaders.push(shader);
        }
        let source_root = root.join("extracted");
        let source = source_root.join("textures/effects/glow.dds");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        let mut rgba = [204u8, 204, 204, 24].repeat(16);
        rgba[3] = 255;
        directxtex_native::write_dds_rgba_image(&source, 4, 4, &rgba, "R8G8B8A8_UNORM", false).unwrap();
        let mod_path = root.join("mod");
        let nif_path = mod_path.join("data/meshes/effects/glow.nif");
        std::fs::create_dir_all(nif_path.parent().unwrap()).unwrap();
        nif.save(Some(nif_path.clone())).unwrap();
        (source_root, nif_path, shaders)
    }

    fn source_texture(nif: &NifFile, shader: usize) -> String {
        match nif.blocks[shader].get_field("Source Texture") {
            Some(NifValue::String(path)) => path.clone(),
            _ => panic!("no source texture"),
        }
    }

    #[test]
    fn additive_effect_shapes_and_particles_get_a_gamma_alpha_copy_and_others_keep_the_original() {
        let dir = tempfile::tempdir().unwrap();
        // flags: blend bit | src << 1 | dst << 5 | test bit 512
        let additive = 1 | 6 << 1;
        let blended = 1 | 6 << 1 | 7 << 5;
        let tested = additive | 1 << 9;
        let (source_root, nif_path, shaders) = additive_fixture(
            dir.path(),
            &[("glow", additive, "BSTriShape"), ("fire", additive, "NiParticleSystem"), ("smoke", blended, "BSTriShape"), ("cutout", tested, "BSTriShape")],
        );
        let mod_path = dir.path().join("mod");
        let sink = Sink::loose(mod_path.join("data"));
        let owners = MaterialOwners::default();
        synthesize_materials(&nif_path, &mod_path, "Materials/Test/gamebryo", &test_outputs(&sink, &owners, 0), Some(&source_root), &[], &SourceTextures::default()).unwrap();

        let nif = NifFile::load(nif_path).unwrap();
        let copy_path = r"textures\effects\glow_fo4additive.dds";
        assert_eq!(source_texture(&nif, shaders[0]), copy_path);
        assert_eq!(source_texture(&nif, shaders[1]), copy_path, "particle systems");
        assert_eq!(source_texture(&nif, shaders[2]), r"textures\effects\glow.dds", "alpha-blended keeps its texture");
        assert_eq!(source_texture(&nif, shaders[3]), r"textures\effects\glow.dds", "alpha test keeps its threshold");

        let source = directxtex_native::read_dds_rgba_image(&source_root.join("textures/effects/glow.dds")).unwrap();
        let copy = directxtex_native::read_dds_rgba_image(&mod_path.join("data/textures/effects/glow_fo4additive.dds")).unwrap();
        assert_eq!(source.rgba[4 * 5 + 3], 24, "the source is never modified");
        assert_eq!(copy.rgba[3], 255, "the core is unchanged");
        let (before, after) = (f64::from(source.rgba[4 * 5 + 3]) / 255.0, f64::from(copy.rgba[4 * 5 + 3]) / 255.0);
        assert!(after <= 2.0 / 255.0, "alpha 24 lands near (24/255)^2.2 = 0.0055, got {after}");
        let added = |alpha: f64| 0.7999 * alpha;
        assert!(added(before) > 0.07, "{}", added(before));
        assert!(added(after) < 0.0065, "added red drops from {} to {}", added(before), added(after));
    }

    #[test]
    fn dark_layer_bakes_into_the_base_and_an_unreadable_one_falls_back_to_the_base() {
        let dir = tempfile::tempdir().unwrap();
        let source_root = dir.path().join("extracted");
        std::fs::create_dir_all(source_root.join("textures/clutter")).unwrap();
        let base = [200u8, 100, 50, 128].repeat(16);
        directxtex_native::write_dds_rgba_image(&source_root.join("textures/clutter/candleevil.dds"), 4, 4, &base, "R8G8B8A8_UNORM", false).unwrap();
        directxtex_native::write_dds_rgba_image(&source_root.join("textures/clutter/candle.dds"), 2, 2, &[128u8, 255, 0, 7].repeat(4), "R8G8B8A8_UNORM", false).unwrap();
        let mut nif = NifFile::new("fo4");
        let effect = nif.add_block("BSEffectShaderProperty", None);
        let baked = r"textures\clutter\CandleEvil_Candle_fo4dark.dds";
        nif.blocks[effect].set_field("Source Texture", NifValue::String(baked.into()));
        let set = nif.add_block("BSShaderTextureSet", None);
        let unreadable = r"textures\clutter\CandleEvil_Missing_fo4dark.dds";
        nif.blocks[set].set_field("Textures", NifValue::Array(vec![NifValue::String(unreadable.into()), NifValue::String(String::new())]));
        let bake = |texture: &str, dark: &str| DarkBake { texture: texture.into(), base: r"textures\clutter\CandleEvil.dds".into(), dark: dark.into() };
        let mod_path = dir.path().join("mod");
        let sink = Sink::loose(mod_path.join("data"));
        let owners = MaterialOwners::default();
        let bakes = [bake(baked, r"textures\clutter\Candle.dds"), bake(unreadable, r"textures\clutter\Missing.dds")];
        bake_dark_layers(&mut nif, &bakes, Some(&source_root), &mod_path, &test_outputs(&sink, &owners, 0), &SourceTextures::default()).unwrap();

        assert_eq!(source_texture(&nif, effect), baked);
        let Some(NifValue::Array(slots)) = nif.blocks[set].get_field("Textures") else { panic!("texture set") };
        assert_eq!(slots[0], NifValue::String(r"textures\clutter\CandleEvil.dds".into()));
        let written = directxtex_native::read_dds_rgba_image(&mod_path.join("data/textures/clutter/candleevil_candle_fo4dark.dds")).unwrap();
        for (channel, expected) in [100, 100, 0, 128].into_iter().enumerate() {
            assert!(written.rgba[channel].abs_diff(expected) <= 4, "channel {channel}: {:?}", &written.rgba[..4]);
        }
        let mut textures = SourceTextures::default();
        textures.add("clutter/candleevil.dds".into());
        assert!(!textures.is_dangling("clutter/CandleEvil_Candle_fo4dark.dds"), "the stage wrote it");
        assert!(textures.is_dangling("clutter/CandleEvil_Candle.dds"));
    }

    #[test]
    fn additive_copy_is_written_once_for_a_texture_many_nifs_share_and_is_skipped_without_alpha() {
        let dir = tempfile::tempdir().unwrap();
        let (source_root, _, _) = additive_fixture(dir.path(), &[]);
        let mod_path = dir.path().join("mod");
        let sink = Sink::loose(mod_path.join("data"));
        let owners = MaterialOwners::default();
        let outputs = test_outputs(&sink, &owners, 0);
        let textures = SourceTextures::default();
        for _ in 0..2 {
            assert_eq!(
                additive_glow_texture("effects/glow.dds", Some(&source_root), &mod_path, &outputs, &textures).unwrap().as_deref(),
                Some("effects/glow_fo4additive.dds")
            );
        }
        let opaque = source_root.join("textures/effects/opaque.dds");
        directxtex_native::write_dds_rgba_image(&opaque, 4, 4, &[9u8, 9, 9, 255].repeat(16), "R8G8B8A8_UNORM", false).unwrap();
        assert_eq!(additive_glow_texture("effects/opaque.dds", Some(&source_root), &mod_path, &outputs, &textures).unwrap(), None);
        assert!(!mod_path.join("data/textures/effects/opaque_fo4additive.dds").exists());
        let namespaced = SourceTextures { namespace: "FNV".into(), ..SourceTextures::default() };
        assert_eq!(
            additive_glow_texture("FNV/effects/glow.dds", Some(&source_root), &mod_path, &outputs, &namespaced).unwrap().as_deref(),
            Some("FNV/effects/glow_fo4additive.dds")
        );
        let unapproved = JobOutputs { additive_copies: None, ..test_outputs(&sink, &owners, 0) };
        assert_eq!(additive_glow_texture("effects/glow.dds", Some(&source_root), &mod_path, &unapproved, &textures).unwrap(), None);
    }

    #[test]
    fn additive_lit_shape_becomes_a_bgem_on_the_gamma_alpha_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (source_root, nif_path, _) = additive_fixture(dir.path(), &[]);
        let mut nif = NifFile::new("fo4");
        let textures = [r"textures\effects\glow.dds", ""].map(|t| NifValue::String(t.into())).to_vec();
        let set = nif.add_block("BSShaderTextureSet", Some([("Textures".to_string(), NifValue::Array(textures))].into_iter().collect()));
        let shader = nif.add_block("BSLightingShaderProperty", Some([("Texture Set".to_string(), NifValue::Ref(set as i32))].into_iter().collect()));
        let alpha = nif.add_block("NiAlphaProperty", Some([("Flags".to_string(), NifValue::UInt(1 | 6 << 1))].into_iter().collect()));
        nif.add_block("BSTriShape", Some([
            ("Shader Property".to_string(), NifValue::Ref(shader as i32)),
            ("Alpha Property".to_string(), NifValue::Ref(alpha as i32)),
        ].into_iter().collect()));
        nif.save(Some(nif_path.clone())).unwrap();
        let mod_path = dir.path().join("mod");
        let sink = Sink::loose(mod_path.join("data"));
        let owners = MaterialOwners::default();
        synthesize_materials(&nif_path, &mod_path, "Materials/Test/gamebryo", &test_outputs(&sink, &owners, 0), Some(&source_root), &[], &SourceTextures::default()).unwrap();

        let nif = NifFile::load(nif_path).unwrap();
        let effect = nif.blocks.iter().find(|block| block.type_name == "BSEffectShaderProperty").expect("additive lit shape converts");
        assert_eq!(source_texture(&nif, effect.block_id).replace('/', "\\"), r"textures\effects\glow_fo4additive.dds");
        let Some(NifValue::String(name)) = effect.get_field("Name") else { panic!("material name") };
        let material = bgem::parse(&source_vfs::read(mod_path.join("data").join(name.replace('\\', "/"))).unwrap()).unwrap();
        assert_eq!(material.BaseTexture.trim_end_matches(char::from(0)), "effects/glow_fo4additive.dds");
        assert_eq!((material.header.alpha_blend_mode1, material.header.alpha_blend_mode2), (6, 0));
    }

    #[test]
    fn a_dropped_blend_does_not_shift_the_glass_conversion_onto_its_neighbour() {
        let dir = tempfile::tempdir().unwrap();
        let mut nif = NifFile::new("fo4");
        let fields = |entries: Vec<(&str, NifValue)>| Some(entries.into_iter().map(|(key, value)| (key.to_string(), value)).collect());
        // Unknown texture alpha: the standard blend stays lit and loses its property, the additive one is glass.
        for (name, flags) in [("opaque", 4333), ("glass", 1 | 6 << 1), ("grate", 0)] {
            let alpha = nif.add_block("NiAlphaProperty", fields(vec![("Flags", NifValue::UInt(flags))]));
            let textures = NifValue::Array(vec![NifValue::String(format!(r"textures\clutter\{name}.dds")), NifValue::String(String::new())]);
            let set = nif.add_block("BSShaderTextureSet", fields(vec![("Textures", textures)]));
            let shader = nif.add_block("BSLightingShaderProperty", fields(vec![("Texture Set", NifValue::Ref(set as i32)), ("Controller", NifValue::Ref(-1))]));
            nif.add_block("BSTriShape", fields(vec![
                ("Name", NifValue::String(name.into())),
                ("Shader Property", NifValue::Ref(shader as i32)),
                ("Alpha Property", NifValue::Ref(alpha as i32)),
            ]));
        }
        let nif_path = dir.path().join("wall.nif");
        nif.save(Some(nif_path.clone())).unwrap();
        let mod_path = dir.path().join("mod");
        let sink = Sink::loose(mod_path.join("data"));
        let owners = MaterialOwners::default();
        synthesize_materials(&nif_path, &mod_path, "Materials/Test/gamebryo", &test_outputs(&sink, &owners, 0), None, &[], &SourceTextures::default()).unwrap();

        let nif = NifFile::load(nif_path).unwrap();
        let shader_of = |name: &str| {
            let shape = nif.blocks.iter().find(|block| matches!(block.get_field("Name"), Some(NifValue::String(value)) if value == name)).unwrap();
            nif.blocks[shape.get_field("Shader Property").unwrap().as_i64() as usize].type_name.as_str()
        };
        assert_eq!(
            ["opaque", "glass", "grate"].map(shader_of),
            ["BSLightingShaderProperty", "BSEffectShaderProperty", "BSLightingShaderProperty"]
        );
    }

    #[test]
    fn material_handoff_reads_vertex_alpha_and_restores_serialized_geometry() {
        let mut nif = NifFile::new("fo4");
        let shader = nif.add_block("BSLightingShaderProperty", None);
        nif.blocks[shader].set_field("Controller", NifValue::Ref(-1));
        let shape = nif.add_block("BSTriShape", None);
        nif.blocks[shape].set_field("Shader Property", NifValue::Ref(shader as i32));
        let colors = NifValue::Bytes(vec![255, 255, 255, 128]);
        nif.blocks[shape].set_field("Vertex Data", colors.clone());
        let layout = nif_core_native::model::RawVertexLayout { sse: false, attributes: 0x20 };
        nif.blocks[shape].raw_vertex_layout = Some(layout);
        let spec = GamebryoMaterialSpec {
            textures: vec!["clutter/missing.dds".into()],
            flags_1: 1 | (1 << 3),
            alpha_blend: Some((6, 7)),
            ..Default::default()
        };
        assert!(legacy_effect_material(&mut nif, shader, &spec, None).is_some());
        assert_eq!(nif.blocks[shape].get_field("Vertex Data"), Some(&colors));
        assert_eq!(nif.blocks[shape].raw_vertex_layout, Some(layout));
    }

    #[test]
    fn blended_cutouts_and_decals_are_not_effect_candidates() {
        let spec = GamebryoMaterialSpec { textures: vec!["clutter/x.dds".into()], flags_1: 1, alpha_blend: Some((6, 7)), ..Default::default() };
        let mut nif = NifFile::new("fo4");
        let opaque_texture = None;
        assert!(legacy_effect_material(&mut nif, 0, &spec, opaque_texture).is_none(), "no readable diffuse: the source alpha is unknown");
        let additive = GamebryoMaterialSpec { alpha_blend: Some((6, 0)), material_alpha: Some(0.5), ..spec.clone() };
        let material = legacy_effect_material(&mut nif, 0, &additive, None).unwrap();
        assert_eq!((material.header.alpha, material.header.alpha_blend_mode2), (0.5, 0));
        assert!(legacy_effect_material(&mut nif, 0, &GamebryoMaterialSpec { alpha_test: true, ..additive.clone() }, None).is_none());
        assert!(legacy_effect_material(&mut nif, 0, &GamebryoMaterialSpec { flags_1: SLSF1_DECAL | 1, ..additive.clone() }, None).is_none());
        assert!(legacy_effect_material(&mut nif, 0, &GamebryoMaterialSpec { flags_1: SLSF1_HAIR | 1, ..additive.clone() }, None).is_none());
        let other_alpha = GamebryoMaterialSpec { material_alpha: Some(0.25), ..additive.clone() };
        assert_ne!(
            effect_material_hash(&additive, &legacy_effect_material(&mut nif, 0, &additive, None).unwrap()),
            effect_material_hash(&other_alpha, &legacy_effect_material(&mut nif, 0, &other_alpha, None).unwrap())
        );
    }
}
