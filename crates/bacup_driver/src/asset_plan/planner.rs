//! `AssetPlanner`: the typed asset plan, built wave by wave as the record track's gates open. Sounds and
//! meshes are here; textures, materials and Havok are a second `impl` in `planner_late.rs`.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde_json::Value;

use super::node::{
    FacegenParams, GamebryoNifParams, NifStageParams, NodeParams, PlanNode, SoundParams, SourceFile, StarfieldAnimationParams,
    StarfieldCreatureParams, StarfieldFacegenParams, StarfieldMaterialEntry, StarfieldMaterialParams, StarfieldMeshEntry, StarfieldMeshParams, StarfieldTextureParams,
};
use super::pair::{AssetWavePlan, AssetWaveToggles, wave_plan_for};
use crate::api::LogLevel;
use conversion_native::phase::PhaseId;
use conversion_native::materialized_npc_facegen::{FacegenAlias, STARFIELD_FACEGEN_ALIAS};
use conversion_native::phase::starfield_materials::TEXTURE_SET_MATERIAL;
use conversion_native::phase::starfield_meshes::{STARFIELD_MATERIAL_BAKE, STARFIELD_WEAPON_BUILD, STARFIELD_WEAPON_PART};
use conversion_native::starfield_doors::DOOR_MODEL;
use conversion_native::starfield_anims::{ADMITTED_CREATURES, Creature};

use crate::asset_phases::input::{AssetPhaseInput, ForcedOutput};
use crate::asset_phases::nif_options::NifSkinInputs;
use crate::asset_phases::nif_params::is_precombined_nif_asset;
use crate::asset_phases::params::nifs::{DecisionView, NifBuildInputs, build_nif_params, starfield_native_creatures};
use crate::asset_phases::target_dedupe::TargetDedupe;
use crate::assets::legacy_music::prepare_legacy_music_assets_parallel;
use crate::assets::normalize_asset_source_path;
use crate::assets::weapon_report::MetadataRow;
use crate::model::models::{AssetRef, ConversionContext, ConversionSummary, DependencyGraph};
use crate::system::target_assets::TargetAssetStore;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;

/// Native run ids of the four asset runs (`AssetRuns`); `None` is a run that was not created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaveRunIds {
    pub textures: Option<u64>,
    pub nifs: Option<u64>,
    pub havok: Option<u64>,
    pub sounds: Option<u64>,
}

/// The pair policy facts waves read from the driver (`pair_policy.rs`). Defaults are "no policy active".
pub trait AssetPolicy {
    fn exclusions_active(&self) -> bool {
        false
    }
    fn is_world_only_audio(&self, _path: &str) -> bool {
        true
    }
    fn is_selected_asset(&self, _asset: &AssetRef) -> bool {
        true
    }
    /// A melee weapon's file: converted even where FO4 ships one at the same path.
    fn closure_allows(&self, _asset: &AssetRef) -> bool {
        false
    }
}

pub struct NoAssetPolicy;
impl AssetPolicy for NoAssetPolicy {}

/// `assets` includes the terrain inputs' grass NIFs once those are published (before the NIF node).
pub struct PlanInputs<'a> {
    pub ctx: &'a ConversionContext,
    pub assets: &'a [AssetRef],
    pub translate_records: bool,
    /// The context's `source_extracted_dir` and `extracted_dir` (material roots).
    pub source_extracted_dir: Option<&'a Path>,
    pub extracted_dir: Option<&'a Path>,
    pub decisions: &'a [DecisionView<'a>],
    pub weapon_metadata_rows: &'a [MetadataRow],
    pub skin: &'a NifSkinInputs,
    pub target_store: Option<&'a dyn TargetAssetStore>,
    pub dedupe: &'a mut TargetDedupe,
    pub forced_output: Option<ForcedOutput<'a>>,
    pub forced_base: Option<&'a dyn Fn(&AssetRef) -> bool>,
    pub policies: &'a dyn AssetPolicy,
}

pub struct WaveShim {
    pub ctx: ConversionContext,
    pub graph: DependencyGraph,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// The target game ships the same path.
    BaseGame,
}

impl SkipReason {
    pub fn strategy(self) -> &'static str {
        match self {
            Self::BaseGame => "base_game_skip",
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::BaseGame => "exists in target game",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanSkip {
    pub asset_type: String,
    pub source_path: String,
    pub reason: SkipReason,
}

pub struct AssetPlanner<'r> {
    pub toggles: AssetWaveToggles,
    pub runs: WaveRunIds,
    pub runner: &'r Runner<'r>,
    pub conversion_workers: Option<usize>,
    pub planning_summary: ConversionSummary,
    pub wave_plan: AssetWavePlan,
    /// Only the mod's own files convert, never the whole source game.
    pub user_mod: bool,
    pub skips: Vec<PlanSkip>,
    /// Timing rows of planning work (the legacy music encode) for the asset track to record.
    pub timing_rows: Vec<conversion_native::phase::TimingRow>,
}

/// `meshes/a/b.nif` -> `a/b.nif` (case-insensitive, `\` tolerated).
pub fn strip_leading_dir(rel: &str, folder: &str) -> String {
    let normalized = rel.replace('\\', "/");
    let normalized = normalized.trim_start_matches('/');
    let prefix = format!("{folder}/");
    match normalized.get(..prefix.len()) {
        Some(head) if head.to_lowercase() == prefix => normalized[prefix.len()..].to_string(),
        _ => normalized.to_string(),
    }
}

fn is_actor_skeleton_nif(source_path: &str) -> bool {
    let lower = source_path.to_lowercase().replace('\\', "/");
    let (dir, file) = lower.rsplit_once('/').unwrap_or(("", &lower));
    file.starts_with("skeleton") || (dir.ends_with("/characterassets") && file.contains("skeleton"))
}

/// `starfield_meshes` rows: `nif_rel` has the graph's `meshes/` prefix removed.
pub fn starfield_mesh_entries(nif_assets: &[&AssetRef]) -> Vec<StarfieldMeshEntry> {
    nif_assets
        .iter()
        .map(|asset| StarfieldMeshEntry {
            nif_rel: strip_leading_dir(&asset.source_path, "meshes"),
            resolved_path: asset.resolved_path.clone().unwrap_or_default(),
            parts: Vec::new(),
            magazine: None,
            door: false,
            material_swaps: Vec::new(),
        })
        .collect()
}

/// Flags the entries of the DOOR models the record stage rebuilt (`starfield_door_model` decisions).
pub fn mark_starfield_doors(entries: &mut [StarfieldMeshEntry], decisions: &[DecisionView]) {
    let key = |path: &str| path.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
    let doors: HashSet<String> = decisions.iter().filter(|d| d.kind == DOOR_MODEL).map(|d| key(d.message)).collect();
    for entry in entries.iter_mut().filter(|e| doors.contains(&key(&e.nif_rel))) {
        entry.door = true;
    }
}

/// `starfield_meshes` rows for the weapons and OMOD part models the record stage rebuilt: written at the model path,
/// read from the FO4 base model plus its default-build parts (source-relative), magazine on the grip's node.
pub fn starfield_weapon_build_entries(decisions: &[DecisionView]) -> Vec<StarfieldMeshEntry> {
    let source = |path: &str| format!("meshes/{}", path.replace('\\', "/"));
    decisions
        .iter()
        .filter(|d| d.kind == STARFIELD_WEAPON_BUILD || d.kind == STARFIELD_WEAPON_PART)
        .filter_map(|d| serde_json::from_str::<serde_json::Value>(d.message).ok())
        .filter_map(|build| {
            let parts = build["parts"].as_array().into_iter().flatten().filter_map(|p| p.as_str()).map(source).collect();
            let model = build["model"].as_str()?;
            let base = build["base"].as_str().unwrap_or(model);
            let magazine = build["magazine"].as_str().map(str::to_string);
            Some(StarfieldMeshEntry { nif_rel: model.replace('\\', "/"), resolved_path: source(base), parts, magazine, door: false, material_swaps: Vec::new() })
        })
        .collect()
}

/// `starfield_meshes` rows for the painted PA models: the baked model path, converted from the FO4
/// base NIF with the paint's material swaps. Every piece wearing a paint announces it; it queues once.
pub fn starfield_material_bake_entries(decisions: &[DecisionView]) -> Vec<StarfieldMeshEntry> {
    let mut seen = HashSet::new();
    decisions
        .iter()
        .filter(|d| d.kind == STARFIELD_MATERIAL_BAKE)
        .filter_map(|d| serde_json::from_str::<serde_json::Value>(d.message).ok())
        .filter_map(|bake| {
            let nif_rel = bake["model"].as_str()?.replace('\\', "/");
            let base = bake["base"].as_str()?.replace('\\', "/");
            let material_swaps = serde_json::from_value(bake["swaps"].clone()).ok()?;
            seen.insert(nif_rel.to_ascii_lowercase()).then(|| StarfieldMeshEntry { nif_rel, resolved_path: format!("meshes/{base}"), parts: Vec::new(), magazine: None, door: false, material_swaps })
        })
        .collect()
}

/// `starfield_materials` rows: `bgsm_rel` KEEPS its `materials/` prefix (the MaterialID CRC input).
pub fn starfield_material_entries(material_assets: &[&AssetRef]) -> Vec<StarfieldMaterialEntry> {
    material_assets
        .iter()
        .map(|asset| StarfieldMaterialEntry {
            bgsm_rel: format!("materials/{}", strip_leading_dir(&asset.source_path, "materials")),
            resolved_path: asset.resolved_path.clone().unwrap_or_default(),
        })
        .collect()
}

/// `TEXTURE_SET_MATERIAL` decisions no planned asset covers, as material assets under `source`. A texture set without a
/// material gets one written under `written`.
pub fn starfield_texture_set_materials(decisions: &[DecisionView], planned: &[&AssetRef], source: &Path, written: &Path) -> std::io::Result<Vec<AssetRef>> {
    let key = |p: &str| strip_leading_dir(&p.replace('\\', "/"), "materials").to_ascii_lowercase();
    let mut seen: HashSet<String> = planned.iter().map(|a| key(&a.source_path)).collect();
    let mut out = Vec::new();
    for decision in decisions.iter().filter(|d| d.kind == TEXTURE_SET_MATERIAL) {
        let Ok(decal) = serde_json::from_str::<Value>(decision.message) else { continue };
        let Some(rel) = decal["material"].as_str().map(key) else { continue };
        if !seen.insert(rel.clone()) {
            continue;
        }
        let file = if decal["textures"].is_array() {
            let slot = |n: usize| decal["textures"][n].as_str().unwrap_or_default();
            let flags = decal["alpha"][0].as_u64().unwrap_or(0);
            let threshold = decal["alpha"][1].as_u64().map_or(128, |t| t.min(255) as u8);
            let bgsm = materials_native::cdb_to_bgsm::fo4_texture_set_bgsm(slot(0), slot(1), slot(7), decal["decal"] == true, (flags & 2 != 0, flags & 4 != 0, threshold));
            let file = written.join(&rel);
            crate::util::named_fs::create_dir_all(file.parent().unwrap())?;
            crate::util::named_fs::write(&file, materials_native::bgsm::write(&bgsm))?;
            file
        } else {
            source.join("materials").join(&rel)
        };
        out.push(AssetRef { asset_type: "material".into(), source_path: format!("materials/{rel}"), resolved_path: Some(path_text(&file)), ..AssetRef::default() });
    }
    Ok(out)
}

pub(super) fn source_file(asset: &AssetRef) -> SourceFile {
    SourceFile { source_path: asset.source_path.clone(), resolved_path: asset.resolved_path.clone().unwrap_or_default() }
}

/// `(source_path, resolved_path)` rows in, `(texture_sets, warnings)` out: the native
/// `conversion_starfield_texture_sets`, which has no Rust entry point.
pub type StarfieldTextureSets<'f> =
    &'f dyn Fn(&[(String, String)], &BTreeMap<String, String>) -> Result<(Vec<Value>, Vec<String>), String>;

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Skyrim armor skin takes FO4's tone per body region from FO4's bodies and hands (and their diffuses) under the NIF
/// stage's target root: the extracted tree, else the store's archive mount (BACUP installs).
pub fn skyrim_skin_tone_root(target_extracted: Option<&Path>, store: Option<&dyn TargetAssetStore>) -> Option<String> {
    if let Some(dir) = target_extracted.filter(|dir| !dir.as_os_str().is_empty()) {
        return Some(path_text(dir));
    }
    Some(path_text(&store?.data_root()))
}

fn native<E: std::fmt::Display>(error: E) -> UnifiedError {
    UnifiedError::Native(error.to_string())
}

impl<'r> AssetPlanner<'r> {
    pub fn new(
        source_game: &str,
        target_game: &str,
        toggles: AssetWaveToggles,
        runs: WaveRunIds,
        runner: &'r Runner,
        conversion_workers: Option<usize>,
        planning_summary: ConversionSummary,
    ) -> Self {
        Self {
            toggles,
            runs,
            runner,
            conversion_workers,
            planning_summary,
            wave_plan: wave_plan_for(source_game, target_game),
            user_mod: false,
            skips: Vec::new(),
            timing_rows: Vec::new(),
        }
    }

    pub fn shim(&self, inputs: &PlanInputs) -> WaveShim {
        let mut ctx = inputs.ctx.clone();
        if let Some(workers) = self.conversion_workers {
            ctx.conversion_workers = Some(workers);
        }
        WaveShim { ctx, graph: DependencyGraph { all_assets: inputs.assets.to_vec(), ..DependencyGraph::default() } }
    }

    pub fn phase_input<'s>(
        shim: &'s mut WaveShim,
        inputs: &'s mut PlanInputs<'_>,
        summary: &'s mut ConversionSummary,
    ) -> AssetPhaseInput<'s> {
        let WaveShim { ctx, graph } = shim;
        let nif = NifBuildInputs { decisions: inputs.decisions, weapon_metadata_rows: inputs.weapon_metadata_rows, skin: inputs.skin };
        let mut input = AssetPhaseInput::new(ctx, graph, &mut *inputs.dedupe, summary, nif);
        input.target_store = inputs.target_store;
        input.forced_output = inputs.forced_output;
        input.forced_base = inputs.forced_base;
        for extra in [inputs.source_extracted_dir, inputs.extracted_dir].into_iter().flatten() {
            if !extra.as_os_str().is_empty() {
                input.source_roots.push(extra.to_path_buf());
            }
        }
        input.source_extracted_dir = inputs.source_extracted_dir.filter(|dir| !dir.as_os_str().is_empty()).map(Path::to_path_buf);
        input
    }

    fn log(&self, level: LogLevel, message: &str) {
        self.runner.emit_log(level, message);
    }

    /// The legacy MP3/OGG -> XWM transcode, shown as its own phase: it runs inside planning, before any asset stage.
    fn encode_legacy_music(&self, assets: Vec<AssetRef>, cache_root: &Path, workers: usize) -> UnifiedResult<Vec<AssetRef>> {
        use crate::api::{PhaseProgress, PhaseStatus};
        let started = std::time::Instant::now();
        let mut progress =
            PhaseProgress { phase_name: "Encode Legacy Music".into(), status: PhaseStatus::Running, ..Default::default() };
        self.runner.plan_phases("legacy_music", 1);
        self.runner.emit_phase_start(&progress);
        let runner = self.runner;
        let report = |done: usize, total: usize, destination: &Path| {
            runner.emit_item_progress(&PhaseProgress {
                completed_items: done as u64,
                total_items: total as u64,
                current_item: destination.display().to_string(),
                ..progress.clone()
            });
        };
        let result = prepare_legacy_music_assets_parallel(assets, cache_root, workers, &report);
        progress.elapsed_seconds = Some(started.elapsed().as_secs_f64());
        match &result {
            Ok(_) => progress.status = PhaseStatus::Completed,
            Err(message) => {
                progress.status = PhaseStatus::Error;
                progress.error = Some(message.clone());
            }
        }
        self.runner.emit_phase_complete(&progress);
        result.map_err(native)
    }


    pub fn build_wave_a1(&mut self, inputs: &mut PlanInputs) -> UnifiedResult<Vec<PlanNode>> {
        let mut stages = Vec::new();
        if self.wave_plan.starfield_target {
            self.log(
                LogLevel::Info,
                "[Sound] fo4:starfield audio is owned by the wwise_audio phase; no loose-sound copy",
            );
            return Ok(stages);
        }
        let policies = inputs.policies;
        let mod_path = inputs.ctx.mod_path.clone();
        let exclusions_active = policies.exclusions_active();
        let (true, Some(sounds_run)) = (self.toggles.sounds, self.runs.sounds) else {
            return Ok(stages);
        };
        // Sound\B21Legacy and Sound\B21Skyrim are written by the Animation Bridge catalog stage (`catalogs::bridge_sounds`).
        let staged_later = |path: &str| {
            let path = path.to_ascii_lowercase().replace('\\', "/");
            path.contains("sound/b21legacy/") || path.contains("sound/b21skyrim/")
        };
        let mut sound_assets: Vec<AssetRef> = inputs
            .assets
            .iter()
            .filter(|a| matches!(a.asset_type.as_str(), "sound" | "audio") && !staged_later(&a.source_path))
            .cloned()
            .collect();
        let legacy_mp3_count = sound_assets
            .iter()
            // FO4 cannot play Ogg Vorbis: an .ogg (FNV/FO3 FX) needs the transcode as much as music .mp3.
            .filter(|a| a.resolved_path.as_deref().is_some_and(|p| Path::new(p).extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3") || e.eq_ignore_ascii_case("ogg"))))
            .count();
        if legacy_mp3_count > 0 {
            self.log(LogLevel::Info, &format!("[Sound] Encoding {legacy_mp3_count} legacy music track(s) to XWM"));
            let workers = crate::regen::options::effective_conversion_workers(self.conversion_workers.or(inputs.ctx.conversion_workers));
            let started = std::time::Instant::now();
            sound_assets = self.encode_legacy_music(sound_assets, &mod_path.join(".regen_music_cache"), workers)?;
            self.timing_rows.push(conversion_native::phase::TimingRow {
                name: "legacy_music_encode".into(),
                elapsed_seconds: started.elapsed().as_secs_f64(),
                fields: vec![
                    ("tracks".into(), serde_json::json!(legacy_mp3_count)),
                    ("workers".into(), serde_json::json!(workers)),
                ],
            });
        }
        if exclusions_active {
            let all_sound_count = sound_assets.len();
            sound_assets.retain(|asset| policies.is_world_only_audio(&asset.source_path));
            self.log(
                LogLevel::Info,
                &format!(
                    "[Sound] {} FX/music filter: kept={} omitted={}",
                    inputs.ctx.source_game.to_uppercase(),
                    sound_assets.len(),
                    all_sound_count - sound_assets.len()
                ),
            );
        }
        self.planning_summary.audio_total = sound_assets.len() as u64;
        let sound_paths = sound_assets.iter().map(source_file).collect();
        let target_extracted = inputs.ctx.target_extracted_dir.as_deref().map(path_text).unwrap_or_default();
        stages.push(
            PlanNode::new(PhaseId::CopySounds, sounds_run, "", NodeParams::Sounds(SoundParams { sound_paths }))
                .with_target_dirs(Some(target_extracted), None),
        );
        Ok(stages)
    }


    pub fn build_wave_a2(&mut self, inputs: &mut PlanInputs) -> UnifiedResult<Vec<PlanNode>> {
        let mut stages = Vec::new();
        let mut shim = self.shim(inputs);
        if self.wave_plan.starfield_target {
            if let (true, Some(run)) = (self.toggles.nifs, self.runs.nifs) {
                let mut meshes = self.build_starfield_meshes_stage(&mut shim, inputs, run);
                if let Some(animations) = starfield_animations_stage(&shim.graph.all_assets, &meshes) {
                    stages.push(animations);
                    // starfield_meshes skins actors/<creature>/ onto the rig this stage writes.
                    meshes = meshes.after(&[PhaseId::StarfieldAnimations]);
                }
                let facegen = starfield_facegen_stage(inputs.decisions, &meshes);
                stages.push(meshes);
                stages.extend(facegen);
            }
            return Ok(stages);
        }
        if let (true, Some(run)) = (self.toggles.nifs, self.runs.nifs) {
            let mut nifs = self.build_nif_stage(&mut shim, inputs, run)?;
            if let Some(creatures) = starfield_creatures_stage(inputs, run) {
                stages.push(creatures);
                // Native creature meshes skin onto the skeletons this stage writes.
                nifs.after.push(PhaseId::StarfieldCreatures);
            }
            let facegen = starfield_fo4_facegen_stage(inputs, &nifs, run);
            stages.push(nifs);
            stages.extend(facegen);
        }
        Ok(stages)
    }


    fn build_starfield_meshes_stage(&mut self, shim: &mut WaveShim, inputs: &PlanInputs, run: u64) -> PlanNode {
        let nif_assets: Vec<&AssetRef> = shim
            .graph
            .all_assets
            .iter()
            .filter(|a| a.asset_type == "nif" && a.source_path.to_lowercase().ends_with(".nif") && a.resolved_path.as_deref().is_some_and(|p| !p.is_empty()))
            // FO4 precombines keep their vertices in shared combined data; Starfield renders the
            // converted cells' original refs instead.
            .filter(|a| !strip_leading_dir(&a.source_path, "meshes").to_lowercase().starts_with("precombined/"))
            // Actor skeleton NIFs (`skeleton*.nif`, and variants such as `characterassets/TurretStandingSkeleton.nif`)
            // carry bones only; `starfield_animations` writes the Starfield ones.
            .filter(|a| !is_actor_skeleton_nif(&a.source_path))
            .collect();
        self.planning_summary.nifs_total = nif_assets.len() as u64;
        let mut entries = starfield_mesh_entries(&nif_assets);
        entries.extend(starfield_weapon_build_entries(inputs.decisions));
        entries.extend(starfield_material_bake_entries(inputs.decisions));
        mark_starfield_doors(&mut entries, inputs.decisions);
        self.log(LogLevel::Info, &format!("[NIF] fo4:starfield queued {} NIF(s) for .mesh conversion (wave A2)", entries.len()));
        let source_extracted = inputs.ctx.source_data_dir.as_deref().map(path_text).unwrap_or_default();
        let target_extracted = inputs.ctx.target_extracted_dir.as_deref().map(path_text);
        PlanNode::new(PhaseId::StarfieldMeshes, run, &source_extracted, NodeParams::StarfieldMeshes(StarfieldMeshParams { nifs: entries }))
            .with_target_dirs(target_extracted, None)
    }

    /// `starfield_materials` then `starfield_textures`, both driven from the FO4 BGSM set.
    pub fn build_starfield_material_and_texture_stages(
        &mut self,
        inputs: &PlanInputs,
        texture_sets: StarfieldTextureSets,
    ) -> UnifiedResult<Vec<PlanNode>> {
        let mut stages = Vec::new();
        let source_extracted = inputs.ctx.source_data_dir.as_deref().map(path_text).unwrap_or_default();
        let resolved = |a: &&AssetRef| a.resolved_path.as_deref().is_some_and(|p| !p.is_empty());
        let mut material_assets: Vec<&AssetRef> = inputs
            .assets
            .iter()
            .filter(|a| a.asset_type == "material" && [".bgsm", ".bgem"].iter().any(|ext| a.source_path.to_lowercase().ends_with(ext)))
            .filter(resolved)
            .collect();
        let (true, Some(run)) = (self.toggles.materials, self.runs.textures) else {
            return Ok(stages);
        };
        let source = inputs.ctx.source_data_dir.clone().unwrap_or_default();
        let written = inputs.ctx.mod_path.join("debug").join("texture_set_materials");
        let decals = starfield_texture_set_materials(inputs.decisions, &material_assets, &source, &written).map_err(native)?;
        material_assets.extend(&decals);
        let materials = StarfieldMaterialParams { materials: starfield_material_entries(&material_assets) };
        stages.push(PlanNode::new(PhaseId::StarfieldMaterials, run, &source_extracted, NodeParams::StarfieldMaterials(materials)));
        if self.toggles.textures {
            let resolved_textures: BTreeMap<String, String> = inputs
                .assets
                .iter()
                .filter(|a| a.asset_type == "texture")
                .filter_map(|a| Some((normalize_asset_source_path(&a.source_path).to_lowercase(), a.resolved_path.clone().filter(|p| !p.is_empty())?)))
                .collect();
            let rows: Vec<(String, String)> =
                material_assets.iter().map(|a| (a.source_path.clone(), a.resolved_path.clone().unwrap_or_default())).collect();
            let (sets, warnings) = texture_sets(&rows, &resolved_textures).map_err(native)?;
            for warning in warnings {
                self.log(LogLevel::Warn, &format!("[Textures] {warning}"));
            }
            self.log(
                LogLevel::Info,
                &format!("[Textures] fo4:starfield built {} PBR texture set(s) from {} BGSM(s) (wave A3)", sets.len(), material_assets.len()),
            );
            let params = NodeParams::StarfieldTextures(StarfieldTextureParams { texture_sets: sets });
            stages.push(PlanNode::new(PhaseId::StarfieldTextures, run, &source_extracted, params));
        }
        Ok(stages)
    }

    fn build_nif_stage(&mut self, shim: &mut WaveShim, inputs: &mut PlanInputs, run: u64) -> UnifiedResult<PlanNode> {
        let policies = inputs.policies;
        let all_assets = shim.graph.all_assets.clone();
        let mut nif_assets: Vec<AssetRef> = all_assets.iter().filter(|a| a.asset_type == "nif").cloned().collect();
        if self.wave_plan.nif_phase == PhaseId::ConvertGamebryoNifs {
            nif_assets.retain(|a| a.source_path.to_lowercase().ends_with(".nif"));
        }
        let exclusions_active = policies.exclusions_active();
        let mod_path = shim.ctx.mod_path.clone();
        if exclusions_active {
            nif_assets.retain(|a| policies.is_selected_asset(a));
        }
        if !shim.ctx.convert_precombined_nifs {
            let before = nif_assets.len();
            nif_assets.retain(|a| !is_precombined_nif_asset(a));
            let skipped = before - nif_assets.len();
            if skipped > 0 {
                self.log(LogLevel::Info, &format!("[NIF] skipped {skipped} precombined NIFs"));
            }
        }
        self.planning_summary.nifs_total = nif_assets.len() as u64;
        let mut convert_assets = Vec::new();
        let (mut base_game_skipped, mut stale_outputs_removed) = (0u64, 0u64);
        for asset in &nif_assets {
            if !policies.closure_allows(asset) && inputs.dedupe.has_asset(asset) {
                base_game_skipped += 1;
                if inputs.dedupe.remove_stale_output(asset)? {
                    stale_outputs_removed += 1;
                }
                self.skips.push(PlanSkip { asset_type: asset.asset_type.clone(), source_path: asset.source_path.clone(), reason: SkipReason::BaseGame });
            } else if asset.resolved_path.as_deref().is_none_or(str::is_empty) {
                self.planning_summary.nifs_failed += 1;
                self.planning_summary.missing_nif_sources.insert(asset.source_path.clone());
                let message = asset.resolution_error.as_deref().filter(|e| !e.is_empty()).unwrap_or("source path did not resolve");
                self.log(LogLevel::Warn, &format!("NIF not found: {}: {message}", asset.source_path));
            } else {
                convert_assets.push(asset.clone());
            }
        }
        if base_game_skipped > 0 {
            self.planning_summary.nifs_base_game_skipped += base_game_skipped;
            self.log(LogLevel::Info, &format!("[NIF] skipped {base_game_skipped} NIFs already present in target game"));
        }
        if stale_outputs_removed > 0 {
            self.log(LogLevel::Info, &format!("[NIF] removed {stale_outputs_removed} stale NIF output(s) for target-game skips"));
        }
        self.log(
            LogLevel::Info,
            &format!(
                "[NIF] total referenced={}, queued={}, target-game skipped={base_game_skipped} (wave A2)",
                nif_assets.len(),
                convert_assets.len()
            ),
        );
        let mut summary = std::mem::take(&mut self.planning_summary);
        let input = Self::phase_input(shim, inputs, &mut summary);
        let nif_params = build_nif_params(&input.env(), &input.nif, &convert_assets);
        drop(input);
        self.planning_summary = summary;
        let nifs = nif_params.map_err(native)?;
        if self.wave_plan.nif_phase == PhaseId::ConvertGamebryoNifs {
            let params = GamebryoNifParams {
                material_out_rel: gamebryo_material_out_rel(&mod_path, &shim.ctx.source_game),
                capture_source_texture_refs: self.toggles.textures && self.runs.textures.is_some(),
                skin: nifs.skin,
                addon_index_map: nifs.addon_index_map,
                nif_paths: nifs.nif_paths,
            };
            return Ok(PlanNode::new(self.wave_plan.nif_phase, run, "", NodeParams::GamebryoNifs(params)));
        }
        let source_extracted_dir = shim.ctx.target_extracted_dir.as_deref().map(path_text).unwrap_or_default();
        let bgsm_output_dir = shim
            .ctx
            .source_game
            .eq_ignore_ascii_case("skyrimse")
            .then(|| path_text(&mod_path.join("data").join("Materials")));
        let params = NodeParams::Nifs(NifStageParams { nifs, bgsm_output_dir });
        let target_root = shim
            .ctx
            .source_game
            .eq_ignore_ascii_case("skyrimse")
            .then(|| skyrim_skin_tone_root(shim.ctx.target_extracted_dir.as_deref(), inputs.target_store))
            .flatten();
        Ok(PlanNode::new(self.wave_plan.nif_phase, run, &source_extracted_dir, params).with_target_dirs(target_root, None))
    }
}

/// `starfield_animations` for the admitted FO4 creatures the asset graph references, on the meshes stage's run and dirs.
fn starfield_animations_stage(assets: &[AssetRef], meshes: &PlanNode) -> Option<PlanNode> {
    let referenced = |dir: &str| {
        let prefix = format!("actors/{dir}/");
        assets.iter().any(|a| strip_leading_dir(&a.source_path, "meshes").to_ascii_lowercase().starts_with(&prefix))
    };
    // An output folder nested in its FO4 project folder (the turret rigs under `turret`) has no
    // assets of its own: its meshes stay in the project folder.
    let wanted = |c: &&Creature| {
        let folder = c.folder.replace('\\', "/").to_ascii_lowercase();
        referenced(&folder) || folder.strip_prefix(c.actor_dir).is_some_and(|rest| rest.starts_with('/')) && referenced(c.actor_dir)
    };
    let mut creatures: Vec<String> = ADMITTED_CREATURES.iter().filter(wanted).map(|c| c.actor_dir.to_string()).collect();
    // A project several output folders use (deathclaw: Deathclaw and the gatorclaw's) converts once.
    let mut seen = std::collections::HashSet::new();
    creatures.retain(|dir| seen.insert(dir.clone()));
    (!creatures.is_empty()).then(|| {
        let params = NodeParams::StarfieldAnimations(StarfieldAnimationParams { creatures });
        PlanNode::new(PhaseId::StarfieldAnimations, meshes.run_id, &meshes.source_extracted_dir, params)
            .with_target_dirs(meshes.target_extracted_dir.clone(), None)
    })
}

/// starfield:fo4 `starfield_creatures` for the native creature families the records announced, on the
/// Starfield extracted dir.
fn starfield_creatures_stage(inputs: &PlanInputs, run: u64) -> Option<PlanNode> {
    if !(inputs.ctx.source_game.eq_ignore_ascii_case("starfield") && inputs.ctx.target_game.eq_ignore_ascii_case("fo4")) {
        return None;
    }
    let families = starfield_native_creatures(inputs.decisions);
    let source = inputs.source_extracted_dir.or(inputs.ctx.source_data_dir.as_deref())?;
    let creatures: Vec<Value> =
        families.into_iter().map(|(actor_dir, attack_events)| serde_json::json!({"actor_dir": actor_dir, "attack_events": attack_events})).collect();
    (!creatures.is_empty())
        .then(|| PlanNode::new(PhaseId::StarfieldCreatures, run, &path_text(source), NodeParams::StarfieldCreatures(StarfieldCreatureParams { creatures })))
}

/// starfield:fo4 `starfield_facegen` for the baked faces and head parts the records announced, after the
/// NIF stage and with its skin options.
fn starfield_fo4_facegen_stage(inputs: &PlanInputs, nifs: &PlanNode, run: u64) -> Option<PlanNode> {
    use conversion_native::phase::starfield_facegen::{FACE_DECISION, PART_DECISION};
    if !(inputs.ctx.source_game.eq_ignore_ascii_case("starfield") && inputs.ctx.target_game.eq_ignore_ascii_case("fo4")) {
        return None;
    }
    let rows = |kind: &str| -> Vec<Value> {
        inputs.decisions.iter().filter(|d| d.kind == kind).filter_map(|d| serde_json::from_str(d.message).ok()).collect()
    };
    let faces = rows(FACE_DECISION);
    if faces.is_empty() {
        return None;
    }
    let source = inputs.source_extracted_dir.or(inputs.ctx.source_data_dir.as_deref())?;
    let skin = match &nifs.params {
        NodeParams::Nifs(p) => p.nifs.skin.clone(),
        _ => None,
    };
    let params = StarfieldFacegenParams {
        faces,
        parts: rows(PART_DECISION),
        target_skeleton: skin.as_ref().and_then(|s| s.target_skeleton.clone()),
        translation_maps_dir: skin.map(|s| s.translation_maps_dir),
    };
    Some(PlanNode::new(PhaseId::StarfieldFacegen, run, &path_text(source), NodeParams::StarfieldFacegen(params)).after(&[nifs.phase]))
}

/// `copy_materialized_facegen` for the vanilla Starfield faces the record stage gave converted NPCs.
fn starfield_facegen_stage(decisions: &[DecisionView], meshes: &PlanNode) -> Option<PlanNode> {
    let aliases: Vec<FacegenAlias> =
        decisions.iter().filter(|d| d.kind == STARFIELD_FACEGEN_ALIAS).filter_map(|d| serde_json::from_str(d.message).ok()).collect();
    (!aliases.is_empty()).then(|| {
        PlanNode::new(PhaseId::CopyMaterializedFacegen, meshes.run_id, &meshes.source_extracted_dir, NodeParams::Facegen(FacegenParams { aliases }))
            .with_target_dirs(meshes.target_extracted_dir.clone(), None)
    })
}

/// Where the Gamebryo NIF stage writes its synthesized materials: FNV/FO3 under the source game's
/// asset root (`materials/fnv/gamebryo`), every other Gamebryo source under the mod's folder.
fn gamebryo_material_out_rel(mod_path: &Path, source_game: &str) -> String {
    match conv_core::legacy_assets::legacy_asset_root(source_game) {
        Some(root) => format!("materials/{root}/gamebryo"),
        None => format!("materials/{}/gamebryo", mod_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::{FinalReport, PhaseProgress};

    #[test]
    fn actor_skeleton_nifs_are_routed_away_from_starfield_meshes() {
        assert!(is_actor_skeleton_nif(r"meshes\Actors\Deathclaw\CharacterAssets\skeleton.nif"));
        assert!(is_actor_skeleton_nif("meshes/Actors/Turret/CharacterAssets/TurretStandingSkeleton.nif"));
        assert!(!is_actor_skeleton_nif("meshes/SetDressing/Bones/HumanSkeleton01.nif"), "a prop skeleton is a mesh");
    }
    use crate::system::run_diagnostics::RunnerSink;

    struct Silent;
    impl RunnerSink for Silent {
        fn is_cancelled(&self) -> bool {
            false
        }
        fn emit_log(&self, _: LogLevel, _: &str) {}
        fn emit_status(&self, _: &str) {}
        fn emit_phase_start(&self, _: &PhaseProgress) {}
        fn emit_item_progress(&self, _: &PhaseProgress) {}
        fn emit_phase_complete(&self, _: &PhaseProgress) {}
        fn emit_complete(&self, _: &str, _: &FinalReport) {}
    }

    #[test]
    fn fnv_and_fo3_a4_copy_materialized_facegen_other_legacy_sources_do_not() {
        let plan = |source: &str, weapon_profiles: bool| {
            let ctx = ConversionContext { source_game: source.into(), target_game: "fo4".into(), ..ConversionContext::default() };
            let skin = NifSkinInputs::new(PathBuf::new());
            let mut dedupe = TargetDedupe::default();
            let runs = WaveRunIds { nifs: Some(2), ..WaveRunIds::default() };
            let mut planner = AssetPlanner::new(source, "fo4", AssetWaveToggles::default(), runs, &Silent, None, ConversionSummary::default());
            let mut inputs = PlanInputs {
                ctx: &ctx,
                assets: &[],
                translate_records: true,
                source_extracted_dir: None,
                extracted_dir: None,
                decisions: &[],
                weapon_metadata_rows: &[],
                skin: &skin,
                target_store: None,
                dedupe: &mut dedupe,
                forced_output: None,
                forced_base: None,
                policies: &NoAssetPolicy,
            };
            let corpus = crate::asset_plan::planner_late::WaveA4Inputs { creature_corpus_policy_present: true, creature_corpus_executed: true, fnv_weapon_animation_profiles: weapon_profiles, ..Default::default() };
            planner.build_wave_a4(&mut inputs, &corpus).unwrap().iter().map(|s| s.phase).collect::<Vec<_>>()
        };
        assert_eq!(plan("fnv", false), [PhaseId::CopyMaterializedFacegen], "the FNV creature corpus run still copies clone FaceGen");
        assert_eq!(plan("fo3", false), [PhaseId::CopyMaterializedFacegen]);
        assert!(plan("skyrimse", false).is_empty() && plan("oblivion", false).is_empty() && plan("starfield", false).is_empty());
        assert_eq!(plan("fnv", true), [PhaseId::ConvertLegacyWeaponParts, PhaseId::CopyMaterializedFacegen], "a corpus run still writes the WEAP MODL/MOD4 NIFs");
        assert_eq!(plan("skyrimse", true), [PhaseId::ConvertLegacyWeaponParts], "Skyrim weapon sets write their WEAP NIFs too");
    }

    #[test]
    fn a_user_mod_converts_its_own_files_not_the_whole_game() {
        let asset = |kind: &str, path: &str| AssetRef {
            asset_type: kind.into(),
            source_path: path.into(),
            resolved_path: Some(format!("C:/mod/{path}")),
            ..AssetRef::default()
        };
        let map = AssetRef { output_subpath: Some("textures/map_d.dds".into()), ..asset("texture", "Interface/map_d.dds") };
        let assets = [asset("texture", "textures/a_d.dds"), map, asset("material", "materials/a.bgsm")];
        let plan = |user_mod: bool| {
            let ctx = ConversionContext { source_game: "fo76".into(), target_game: "fo4".into(), ..ConversionContext::default() };
            let skin = NifSkinInputs::new(PathBuf::new());
            let mut dedupe = TargetDedupe::default();
            let runs = WaveRunIds { textures: Some(1), ..WaveRunIds::default() };
            let toggles = AssetWaveToggles { textures: true, materials: true, ..AssetWaveToggles::default() };
            let mut planner = AssetPlanner::new("fo76", "fo4", toggles, runs, &Silent, None, ConversionSummary::default());
            planner.user_mod = user_mod;
            let mut inputs = PlanInputs {
                ctx: &ctx,
                assets: &assets,
                translate_records: false,
                source_extracted_dir: None,
                extracted_dir: None,
                decisions: &[],
                weapon_metadata_rows: &[],
                skin: &skin,
                target_store: None,
                dedupe: &mut dedupe,
                forced_output: None,
                forced_base: None,
                policies: &NoAssetPolicy,
            };
            let stages = planner.build_wave_a3(&mut inputs, &[]).unwrap();
            stages
                .iter()
                .map(|stage| match &stage.params {
                    NodeParams::Textures(p) => (p.convert_all, p.textures.textures.len()),
                    NodeParams::Materials(p) => (p.convert_all, p.materials.materials.len()),
                    other => panic!("{other:?}"),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(plan(false), [(true, 0), (true, 0)]);
        assert_eq!(plan(true), [(false, 1), (false, 1)]);
    }

    #[test]
    fn textures_the_legacy_game_lacks_go_to_the_texture_phase() {
        let asset = |path: &str, record: &str, field: &str, resolved: Option<&str>| AssetRef {
            asset_type: "texture".into(),
            source_path: path.into(),
            resolved_path: resolved.map(str::to_owned),
            provenance: Some(crate::model::models::AssetProvenance { added_by_record_sig: record.into(), added_by_field: field.into(), ..Default::default() }),
            ..AssetRef::default()
        };
        let assets = [
            asset("textures/landscape/dirt01.dds", "TXST", "TX00", Some("C:/fo3/textures/landscape/dirt01.dds")),
            asset("textures/landscape/dirt02.dds", "TXST", "TX00", None),
            asset("textures/effects/holes.dds", "EFSH", "NAM7", None),
        ];
        let missing = |source: &str, user_mod: bool| {
            let ctx = ConversionContext { source_game: source.into(), target_game: "fo4".into(), ..ConversionContext::default() };
            let skin = NifSkinInputs::new(PathBuf::new());
            let mut dedupe = TargetDedupe::default();
            let runs = WaveRunIds { textures: Some(1), ..WaveRunIds::default() };
            let toggles = AssetWaveToggles { textures: true, ..AssetWaveToggles::default() };
            let mut planner = AssetPlanner::new(source, "fo4", toggles, runs, &Silent, None, ConversionSummary::default());
            planner.user_mod = user_mod;
            let mut inputs = PlanInputs {
                ctx: &ctx,
                assets: &assets,
                translate_records: false,
                source_extracted_dir: None,
                extracted_dir: None,
                decisions: &[],
                weapon_metadata_rows: &[],
                skin: &skin,
                target_store: None,
                dedupe: &mut dedupe,
                forced_output: None,
                forced_base: None,
                policies: &NoAssetPolicy,
            };
            match &planner.build_wave_a3(&mut inputs, &[]).unwrap()[0].params {
                NodeParams::Textures(p) => {
                    assert_eq!(p.textures.textures.len(), 1);
                    p.missing.clone()
                }
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(missing("fo3", false), ["textures/landscape/dirt02.dds"], "a flat hole map would hide the body it is drawn on");
        assert!(missing("fo3", true).is_empty(), "another converted mod may ship what a user mod names");
        assert!(missing("skyrimse", false).is_empty());
    }

    #[test]
    fn fo4_starfield_a2_runs_starfield_animations_before_starfield_meshes() {
        let ctx = ConversionContext { source_game: "fo4".into(), target_game: "starfield".into(), ..ConversionContext::default() };
        let nif = |rel: &str| AssetRef { asset_type: "nif".into(), source_path: rel.into(), resolved_path: Some(format!("X/{rel}")), ..AssetRef::default() };
        let assets = [nif("Meshes/Actors/RadRoach/Characterassets/radroach.nif"), nif("Meshes/Clutter/cup.nif")];
        let skin = NifSkinInputs::new(PathBuf::new());
        let mut dedupe = TargetDedupe::default();
        let toggles = AssetWaveToggles { nifs: true, ..AssetWaveToggles::default() };
        let runs = WaveRunIds { nifs: Some(2), ..WaveRunIds::default() };
        let mut planner = AssetPlanner::new("fo4", "starfield", toggles, runs, &Silent, None, ConversionSummary::default());
        let mut inputs = PlanInputs {
            ctx: &ctx,
            assets: &assets,
            translate_records: true,
            source_extracted_dir: None,
            extracted_dir: None,
            decisions: &[],
            weapon_metadata_rows: &[],
            skin: &skin,
            target_store: None,
            dedupe: &mut dedupe,
            forced_output: None,
            forced_base: None,
            policies: &NoAssetPolicy,
        };
        let stages = planner.build_wave_a2(&mut inputs).unwrap();
        let phases: Vec<PhaseId> = stages.iter().map(|s| s.phase).collect();
        assert_eq!(phases, [PhaseId::StarfieldAnimations, PhaseId::StarfieldMeshes]);
        assert_eq!(stages[1].after, [PhaseId::StarfieldAnimations], "an edge, not only list order");
        assert_eq!(serde_json::to_value(&stages[0].params).unwrap(), serde_json::json!({"creatures": ["radroach"]}));

        let turret = [nif("Meshes/Actors/Turret/CharacterAssets/TurretMounted.nif")];
        inputs.assets = &turret;
        let stages = planner.build_wave_a2(&mut inputs).unwrap();
        assert_eq!(serde_json::to_value(&stages[0].params).unwrap(), serde_json::json!({"creatures": ["turret"]}), "the turret rigs' folders nest in the FO4 project folder");

        inputs.assets = &assets[1..];
        let phases: Vec<PhaseId> = planner.build_wave_a2(&mut inputs).unwrap().iter().map(|s| s.phase).collect();
        assert_eq!(phases, [PhaseId::StarfieldMeshes], "no creature referenced, no animation stage");

        let alias = r#"{"source_plugin":"Starfield.esm","source_local":22915,"target_plugin":"Humans.esm","target_local":203834}"#;
        let decisions = [DecisionView { kind: STARFIELD_FACEGEN_ALIAS, message: alias }];
        inputs.decisions = &decisions;
        let stages = planner.build_wave_a2(&mut inputs).unwrap();
        assert_eq!(stages.iter().map(|s| s.phase).collect::<Vec<_>>(), [PhaseId::StarfieldMeshes, PhaseId::CopyMaterializedFacegen]);
        assert_eq!(serde_json::to_value(&stages[1].params).unwrap(), serde_json::json!({"aliases": [serde_json::from_str::<Value>(alias).unwrap()]}));

        let build = r#"{"model":"Weapons\\PipeGun\\DummyReciever.nif","base":"Weapons\\PipeGun\\DummyReciever.nif","parts":["Weapons\\PipeGun\\Grip.nif"],"magazine":"Magazine"}"#;
        let part = r#"{"model":"Weapons\\PipeGun\\Grip.nif","magazine":"Magazine"}"#;
        let decisions = [DecisionView { kind: STARFIELD_WEAPON_BUILD, message: build }, DecisionView { kind: STARFIELD_WEAPON_PART, message: part }];
        inputs.decisions = &decisions;
        let stages = planner.build_wave_a2(&mut inputs).unwrap();
        let nifs = serde_json::to_value(&stages[0].params).unwrap()["nifs"].clone();
        let nifs = nifs.as_array().unwrap();
        assert_eq!(
            nifs[nifs.len() - 2..],
            [
                serde_json::json!({"nif_rel": "Weapons/PipeGun/DummyReciever.nif", "resolved_path": "meshes/Weapons/PipeGun/DummyReciever.nif", "parts": ["meshes/Weapons/PipeGun/Grip.nif"], "magazine": "Magazine"}),
                serde_json::json!({"nif_rel": "Weapons/PipeGun/Grip.nif", "resolved_path": "meshes/Weapons/PipeGun/Grip.nif", "magazine": "Magazine"}),
            ],
            "the weapon base and its OMOD part are queued for starfield_meshes"
        );

        let mut entries = starfield_mesh_entries(&[]);
        entries.push(StarfieldMeshEntry { nif_rel: "SetDressing/Doors/PaintedWoodDoor01.nif".into(), resolved_path: String::new(), parts: Vec::new(), magazine: None, door: false, material_swaps: Vec::new() });
        entries.push(StarfieldMeshEntry { nif_rel: "SetDressing/Chair01.nif".into(), resolved_path: String::new(), parts: Vec::new(), magazine: None, door: false, material_swaps: Vec::new() });
        mark_starfield_doors(&mut entries, &[DecisionView { kind: DOOR_MODEL, message: "SetDressing\\Doors\\PaintedWoodDoor01.nif" }]);
        assert_eq!(entries.iter().map(|e| e.door).collect::<Vec<_>>(), [true, false], "DOOR models take the door conversion");

        let bake = r#"{"model":"Actors\\PA\\Body_000801.nif","base":"Actors\\PA\\Body.nif","swaps":[["actors\\pa\\body.mat","actors\\pa\\raw.mat"]]}"#;
        let entries = starfield_material_bake_entries(&[DecisionView { kind: STARFIELD_MATERIAL_BAKE, message: bake }, DecisionView { kind: STARFIELD_MATERIAL_BAKE, message: bake }]);
        assert_eq!(
            serde_json::to_value(&entries).unwrap(),
            serde_json::json!([{"nif_rel": "Actors/PA/Body_000801.nif", "resolved_path": "meshes/Actors/PA/Body.nif", "material_swaps": [["actors\\pa\\body.mat", "actors\\pa\\raw.mat"]]}]),
            "a paint every piece announces is queued once, from its FO4 base NIF"
        );
    }

    #[test]
    fn a_texture_set_without_a_material_gets_one() {
        let dir = tempfile::tempdir().unwrap();
        let loose = r#"{"material":"fo4texturesets\\stain.bgsm","decal":true,"textures":["Decals\\Stain_d.dds","Decals\\Stain_n.dds","","","","","","Decals\\Stain_s.dds"],"alpha":[4,96]}"#;
        let own = r#"{"material":"Decals\\Moss.BGSM"}"#;
        let planned = AssetRef { asset_type: "material".into(), source_path: "Materials\\decals\\moss.bgsm".into(), ..AssetRef::default() };
        let decisions = [loose, own, loose].map(|message| DecisionView { kind: TEXTURE_SET_MATERIAL, message });
        let out = starfield_texture_set_materials(&decisions, &[&planned], Path::new("src"), dir.path()).unwrap();
        assert_eq!(out.iter().map(|a| a.source_path.as_str()).collect::<Vec<_>>(), ["materials/fo4texturesets/stain.bgsm"]);
        let bgsm = materials_native::bgsm::parse(&std::fs::read(out[0].resolved_path.as_deref().unwrap()).unwrap()).unwrap();
        assert_eq!((bgsm.DiffuseTexture.trim_end_matches('\0'), bgsm.header.decal, bgsm.header.alpha_test_ref), ("Decals\\Stain_d.dds", true, 96));
    }
}
