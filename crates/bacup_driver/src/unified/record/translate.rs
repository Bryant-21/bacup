use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use conversion_native::api::run as native_run;
use conversion_native::phase::{DispatchParams, PhaseId, PhaseReport};
use conversion_native::run::OwnedRun;
use serde_json::{Value, json};

use crate::LogLevel;
use crate::model::models::{ConversionSummary, ConvertedPluginRegistry};
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;

const CONDITION_CATALOG_DIR: &str = "F4SE/Plugins/B21_CND/Condition";

/// Phase calls on the record track's native run. `NativeRun` is the production impl; tests supply fakes.
pub trait TranslateRun {
    fn run_phase(
        &self,
        phase: PhaseId,
        mod_path: &Path,
        source_extracted_dir: Option<&Path>,
        params: Value,
    ) -> UnifiedResult<PhaseReport>;

    fn apply_registry_mappings(&self, mappings: &HashMap<String, String>) -> UnifiedResult<usize>;

    fn id(&self) -> u64;
}

#[derive(Clone, Copy)]
pub struct NativeRun<'a> {
    pub owned: &'a OwnedRun,
}

impl TranslateRun for NativeRun<'_> {
    fn run_phase(
        &self,
        phase: PhaseId,
        mod_path: &Path,
        source_extracted_dir: Option<&Path>,
        params: Value,
    ) -> UnifiedResult<PhaseReport> {
        let dispatch = DispatchParams {
            mod_path: mod_path.to_path_buf(),
            source_extracted_dir: source_extracted_dir.map(Path::to_path_buf).unwrap_or_default(),
            target_extracted_dir: None,
            target_data_dir: None,
            params,
        };
        native_run::run_phase(self.owned, phase, dispatch).map_err(|e| UnifiedError::Native(e.to_string()))
    }

    fn apply_registry_mappings(&self, mappings: &HashMap<String, String>) -> UnifiedResult<usize> {
        native_run::apply_registry_mappings(self.owned, mappings).map_err(|e| UnifiedError::Native(e.to_string()))
    }

    fn id(&self) -> u64 {
        self.owned.id()
    }
}

/// Steps of the translate phase that live elsewhere (skyrim quests, FNV legacy, pair policies, placed offsets, the warning drain).
pub trait TranslateHooks {
    fn prepare_skyrim_minimal_quest_actions(&self) -> UnifiedResult<()>;
    fn run_creature_dependency_plan(&self) -> UnifiedResult<()>;
    fn compile_and_attach_skyrim_minimal_quests(&self) -> UnifiedResult<()>;
    fn copy_skyrim_quest_runtime_assets(&self) -> UnifiedResult<()>;
    fn run_fnv_legacy_phase(&self) -> UnifiedResult<()>;
    fn plan_weapon_assets(&self) -> UnifiedResult<()>;
    fn run_creature_corpus_discovery(&self) -> UnifiedResult<()>;
    fn apply_placed_record_position_offset(&self) -> UnifiedResult<()>;
    fn emit_run_warnings_inline(&self);
}

pub struct TranslateInput<'a> {
    pub source_game: &'a str,
    pub target_game: &'a str,
    pub mod_path: &'a Path,
    pub source_extracted_dir: Option<&'a Path>,
    pub terrain_graft_source: Option<&'a Path>,
    /// The source game's real `Data` folders (never the merged copy under the run's logs).
    pub source_archive_dirs: &'a [std::path::PathBuf],
    pub user_mod: bool,
}

/// Wwise Vorbis decoding needs the codebook table inside the game executable beside `Data\`.
pub(crate) fn starfield_codebook_executable(source_archive_dirs: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    source_archive_dirs.iter().filter_map(|dir| dir.parent()).map(|game| game.join("Starfield.exe")).find(|exe| source_vfs::is_file(&exe))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TranslateStats {
    pub records_translated: u64,
    pub records_vanilla_remapped: u64,
    pub records_dropped: u64,
    pub records_deferred: u64,
    pub records_failed: u64,
}

impl TranslateStats {
    pub fn total(&self) -> u64 {
        self.records_translated
            + self.records_vanilla_remapped
            + self.records_dropped
            + self.records_deferred
            + self.records_failed
    }

    pub fn to_json(&self) -> Value {
        json!({
            "records_translated": self.records_translated,
            "records_vanilla_remapped": self.records_vanilla_remapped,
            "records_dropped": self.records_dropped,
            "records_deferred": self.records_deferred,
            "records_failed": self.records_failed,
        })
    }
}

/// One `TimingReport.record` call the caller replays against the context's timing report.
#[derive(Clone, Debug, PartialEq)]
pub struct TimingEntry {
    pub name: String,
    pub elapsed_seconds: f64,
    pub fields: Vec<(String, Value)>,
}

#[derive(Debug, Default)]
pub struct TranslateOutcome {
    pub stats: TranslateStats,
    pub story_manager_report: PhaseReport,
    pub fnv_legacy_completed: bool,
    pub timings: Vec<TimingEntry>,
}

pub fn translate_stats_from_report(report: &PhaseReport) -> TranslateStats {
    TranslateStats {
        records_translated: u64::from(report.records_changed),
        records_vanilla_remapped: u64::from(report.records_vanilla_remapped),
        records_dropped: u64::from(report.records_dropped),
        records_deferred: u64::from(report.records_deferred),
        records_failed: u64::from(report.warnings),
    }
}

fn entry(name: &str, started: Instant, fields: &[(&str, u64)]) -> TimingEntry {
    TimingEntry {
        name: name.to_owned(),
        elapsed_seconds: started.elapsed().as_secs_f64(),
        fields: fields.iter().map(|(k, v)| ((*k).to_owned(), json!(v))).collect(),
    }
}

fn is_pair(input: &TranslateInput<'_>, source: &str, target: &str) -> bool {
    input.source_game.eq_ignore_ascii_case(source) && input.target_game.eq_ignore_ascii_case(target)
}

fn count(report: &PhaseReport, field: fn(&PhaseReport) -> u32) -> u64 {
    u64::from(field(report))
}

/// The translate-records phase body on an already created native run: map building, `translate_v2`, Story Manager
/// subset, `fixups_v2` and the FO76 catalog emitters. Run creation and event draining belong to the run handle. Folds
/// the stats into `summary`.
pub fn translate_records(
    input: &TranslateInput<'_>,
    run: &dyn TranslateRun,
    hooks: &dyn TranslateHooks,
    runner: &Runner,
    summary: &Mutex<ConversionSummary>,
) -> UnifiedResult<TranslateOutcome> {
    let mod_path = input.mod_path;
    let no_path = Path::new("");
    let mut outcome = TranslateOutcome::default();

    if let Some(graft) = input.terrain_graft_source {
        let report = run.run_phase(
            conversion_native::phase::PhaseId::PrepareGraftTerrain,
            no_path,
            None,
            json!({"prior_plugin_path": graft.to_string_lossy()}),
        )?;
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "Reserved {} reused terrain/navmesh FormIDs from generated allocation",
                report.records_deferred
            ),
        );
    }
    let maps_started = Instant::now();
    run.run_phase(conversion_native::phase::PhaseId::RecordTranslationMaps, no_path, None, json!({"validate_only": false}))?;
    outcome.timings.push(entry("record_translation_maps", maps_started, &[]));
    hooks.prepare_skyrim_minimal_quest_actions()?;

    if is_pair(input, "starfield", "fo4") {
        let Some(terrain_dir) = input.source_extracted_dir.filter(|p| !p.as_os_str().is_empty()) else {
            return Err(UnifiedError::Invalid(
                "starfield:fo4 requires a resolved source_extracted_dir to run the starfield_worldspace_gate phase"
                    .into(),
            ));
        };
        let gate_started = Instant::now();
        let gate = run.run_phase(
            conversion_native::phase::PhaseId::StarfieldWorldspaceGate,
            no_path,
            None,
            json!({"terrain_dir": terrain_dir.join("terrain").to_string_lossy()}),
        )?;
        outcome.timings.push(entry("starfield_worldspace_gate", gate_started, &[]));
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "Native backend: starfield_worldspace_gate dropped {} record(s) \
                 (worldspace without baked terrain); calling translate_all",
                gate.records_dropped
            ),
        );
    } else {
        runner.emit_log(LogLevel::Info, &format!("Native backend: ConversionRun created (id={}); calling translate_all", run.id()));
    }
    let plan_started = Instant::now();
    hooks.run_creature_dependency_plan()?;
    outcome.timings.push(entry("plan_creature_dependencies", plan_started, &[]));

    let translate_started = Instant::now();
    let report = run.run_phase(conversion_native::phase::PhaseId::TranslateV2, no_path, None, json!({}))?;
    let mut stats = translate_stats_from_report(&report);
    let translate_elapsed = translate_started.elapsed().as_secs_f64();
    outcome.timings.push(TimingEntry {
        name: "translate_all".into(),
        elapsed_seconds: translate_elapsed,
        fields: vec![
            ("translated".into(), json!(stats.records_translated)),
            ("dropped".into(), json!(stats.records_dropped)),
            ("deferred".into(), json!(stats.records_deferred)),
            ("failed".into(), json!(stats.records_failed)),
        ],
    });
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "Native backend: translate_all done; translated={}, dropped={}, deferred={}, warnings={}",
            stats.records_translated, stats.records_dropped, stats.records_deferred, stats.records_failed
        ),
    );
    hooks.compile_and_attach_skyrim_minimal_quests()?;
    hooks.copy_skyrim_quest_runtime_assets()?;

    if is_pair(input, "starfield", "fo4") {
        let sounds_started = Instant::now();
        let params = starfield_codebook_executable(input.source_archive_dirs).map_or_else(|| json!({}), |exe| json!({"codebook_executable": exe}));
        let sounds = run.run_phase(conversion_native::phase::PhaseId::StarfieldSounds, mod_path, input.source_extracted_dir, params.clone())?;
        outcome.timings.push(entry("starfield_sounds", sounds_started, &[]));
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "Native backend: starfield_sounds added {} SNDR, wired {} record(s), wrote {} audio file(s), {} failed",
                sounds.records_added, sounds.records_changed, sounds.assets_written, sounds.items_failed
            ),
        );
        let voice_started = Instant::now();
        let voice = run.run_phase(conversion_native::phase::PhaseId::StarfieldVoice, mod_path, input.source_extracted_dir, params)?;
        outcome.timings.push(entry("starfield_voice", voice_started, &[("written", voice.assets_written as u64), ("failed", voice.items_failed as u64)]));
        runner.emit_log(
            LogLevel::Info,
            &format!("Native backend: starfield_voice wrote {} voice file(s), {} source(s) failed", voice.assets_written, voice.items_failed),
        );
        let particles_started = Instant::now();
        let particles = run.run_phase(conversion_native::phase::PhaseId::StarfieldParticles, mod_path, input.source_extracted_dir, json!({}))?;
        outcome.timings.push(entry("starfield_particles", particles_started, &[]));
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "Native backend: starfield_particles wrote {} particle NIF(s), wired {} record(s), {} failed",
                particles.assets_written, particles.records_changed, particles.items_failed
            ),
        );
        let decals_started = Instant::now();
        let decals = run.run_phase(conversion_native::phase::PhaseId::StarfieldDecals, mod_path, input.source_extracted_dir, json!({}))?;
        outcome.timings.push(entry("starfield_decals", decals_started, &[]));
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "Native backend: starfield_decals baked {} decal material(s), wired {} texture set(s), {} failed",
                decals.assets_written, decals.records_changed, decals.items_failed
            ),
        );
    }

    if is_pair(input, "fnv", "fo4") || is_pair(input, "fo3", "fo4") || is_pair(input, "oblivion", "fo4") {
        let legacy_started = Instant::now();
        runner.emit_log(
            LogLevel::Info,
            "Native backend: translate_all done; calling FNV legacy scripting before Story Manager and fixups",
        );
        hooks.run_fnv_legacy_phase()?;
        outcome.fnv_legacy_completed = true;
        let mut row = entry("fnv_legacy_scripting", legacy_started, &[]);
        row.fields.push(("phase_order".into(), json!("after_translate_v2_before_story_manager")));
        outcome.timings.push(row);
    }

    runner.emit_log(LogLevel::Info, "Native backend: calling Story Manager subset");
    let story_started = Instant::now();
    let story = run.run_phase(conversion_native::phase::PhaseId::EmitStoryManagerSubset, no_path, None, json!({}))?;
    let added = count(&story, |r| r.records_added);
    let changed = count(&story, |r| r.records_changed);
    let skipped = count(&story, |r| r.records_dropped);
    stats.records_translated += added;
    outcome.timings.push(entry(
        "emit_story_manager_subset",
        story_started,
        &[("added", added), ("changed", changed), ("skipped", skipped)],
    ));
    outcome.story_manager_report = story;
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "Native backend: Story Manager subset done (added={added}, quest_autostarts={changed}, \
             skipped={skipped}); calling apply_fixups"
        ),
    );
    hooks.emit_run_warnings_inline();

    let fixups_started = Instant::now();
    let fixups =
        run.run_phase(conversion_native::phase::PhaseId::FixupsV2, no_path, None, json!({}))?;
    let fixups_elapsed = fixups_started.elapsed().as_secs_f64();
    let (changed, dropped, added, warnings) = (
        count(&fixups, |r| r.records_changed),
        count(&fixups, |r| r.records_dropped),
        count(&fixups, |r| r.records_added),
        count(&fixups, |r| r.warnings),
    );
    outcome.timings.push(entry(
        "apply_fixups",
        fixups_started,
        &[("changed", changed), ("dropped", dropped), ("added", added), ("warnings", warnings)],
    ));
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "Native backend: apply_fixups done (changed={changed}, added={added}, dropped={dropped}, \
             warnings={warnings})"
        ),
    );

    let weapon_assets_started = Instant::now();
    hooks.plan_weapon_assets()?;
    outcome.timings.push(entry("plan_weapon_assets", weapon_assets_started, &[]));
    // Both sets describe the whole game. A mod lacks the lists some need, and its near-empty Starfield files would replace
    // the base's, which have the same names.
    if is_pair(input, "fo76", "fo4") && !input.user_mod {
        emit_fo76_catalogs(run, mod_path, runner, &mut outcome.timings)?;
    }
    if is_pair(input, "starfield", "fo4") && !input.user_mod {
        let data = run.run_phase(conversion_native::phase::PhaseId::EmitStarfieldRuntimeData, mod_path, input.source_extracted_dir, json!({}))?;
        runner.emit_log(
            LogLevel::Info,
            &format!("B21_ToTheStars runtime data: {} weapon/mod row(s), {} unmapped", data.records_changed, data.warnings),
        );
    }
    let discovery_started = Instant::now();
    hooks.run_creature_corpus_discovery()?;
    outcome.timings.push(entry("discover_creature_corpus", discovery_started, &[]));
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "Native backend timing: translate_all={translate_elapsed:.3}s apply_fixups={fixups_elapsed:.3}s"
        ),
    );

    let mswp_started = Instant::now();
    let mswp = run.run_phase(conversion_native::phase::PhaseId::RewriteMswpMaterialPaths, no_path, None, json!({}))?;
    outcome.timings.push(entry(
        "rewrite_mswp_material_paths",
        mswp_started,
        &[("changed", count(&mswp, |r| r.records_changed))],
    ));
    let tail_started = Instant::now();
    hooks.emit_run_warnings_inline();
    hooks.apply_placed_record_position_offset()?;
    outcome.timings.push(entry("translate_tail", tail_started, &[]));

    runner.emit_log(
        LogLevel::Info,
        &format!(
            "Native backend: translated={}, dropped={}, deferred={}, warnings={}",
            stats.records_translated, stats.records_dropped, stats.records_deferred, stats.records_failed
        ),
    );
    {
        let mut summary = summary.lock().unwrap();
        summary.records_translated += stats.records_translated;
        summary.records_vanilla_remapped += stats.records_vanilla_remapped;
        summary.records_warnings += stats.records_failed;
    }
    outcome.stats = stats;
    Ok(outcome)
}

fn emit_fo76_catalogs(
    run: &dyn TranslateRun,
    mod_path: &Path,
    runner: &Runner,
    timings: &mut Vec<TimingEntry>,
) -> UnifiedResult<()> {
    let emit = |phase: PhaseId| run.run_phase(phase, mod_path, None, json!({}));
    let log = |message: String| runner.emit_log(LogLevel::Info, &message);

    let areas = emit(PhaseId::EmitObjectiveAreas)?;
    log(format!(
        "Quest objective areas: {} catalog(s), {} skipped entries",
        areas.assets_written, areas.warnings
    ));
    let fishing_started = Instant::now();
    let fishing = emit(PhaseId::EmitFishingCatalog)?;
    let bullion = emit(PhaseId::EmitGoldBullion)?;
    log(format!("Gold bullion: {} price catalog(s), {} unmapped items", bullion.assets_written, bullion.warnings));
    let imagespace = emit(PhaseId::EmitImagespaceData)?;
    log(format!("Image-space data: {} unmapped image spaces", imagespace.warnings));
    let volume = emit(PhaseId::EmitReflectionVolumeData)?;
    log(format!("Reflection volume data: {} cube-map volume(s)", volume.records_changed));
    timings.push(entry("emit_fishing_catalog", fishing_started, &[]));
    log(format!("Fishing source catalog: {} file(s) preserved", fishing.assets_written));
    let perks = emit(PhaseId::EmitPerkCards)?;
    log(format!(
        "Perk cards: {} catalog(s), {} unresolved bindings/curves",
        perks.assets_written, perks.warnings
    ));
    let swaps = emit(PhaseId::EmitWeaponModelSwaps)?;
    log(format!("Weapon model swaps: {} skin(s), {} unmapped", swaps.records_changed, swaps.warnings));
    let npc_stats = emit(PhaseId::EmitNpcStatsCatalog)?;
    log(format!(
        "NPC stats catalog: {} file(s), {} missing curves/unmapped forms",
        npc_stats.assets_written, npc_stats.warnings
    ));
    let screens = emit(PhaseId::EmitLoadingScreensCatalog)?;
    log(format!("Loading screens catalog: {} screen(s), {} unmapped forms", screens.records_changed, screens.warnings));
    Ok(())
}

/// Emits the equipment-condition catalog and rejects one that has no live source-to-target mappings.
pub fn emit_equipment_condition_catalog(
    run: &dyn TranslateRun,
    mod_path: &Path,
    output_plugin_name: &str,
    runner: &Runner,
) -> UnifiedResult<()> {
    let report = run.run_phase(conversion_native::phase::PhaseId::EmitEquipmentCondition, mod_path, None, json!({}))?;
    let file_name = Path::new(output_plugin_name).file_name().map(|n| n.to_string_lossy().into_owned());
    let catalog_path = mod_path.join(CONDITION_CATALOG_DIR).join(format!("{}.json", file_name.unwrap_or_default()));
    let text = crate::util::named_fs::source::read_to_string(&catalog_path)?;
    let catalog: Value =
        serde_json::from_str(&text).map_err(|e| UnifiedError::Invalid(format!("{}: {e}", catalog_path.display())))?;
    if catalog.pointer("/settings/mapping_available") != Some(&Value::Bool(true)) {
        return Err(UnifiedError::Invalid(
            "Equipment condition catalog has no live source-to-target mappings; conversion cannot publish this catalog"
                .into(),
        ));
    }
    runner.emit_log(
        LogLevel::Info,
        &format!("Equipment condition catalog: {} file(s), {} missing curve(s)", report.assets_written, report.warnings),
    );
    Ok(())
}

/// Copies the finished run's source-to-target formkey mappings (`new_formkey` per source formkey) into the cross-plugin registry.
pub fn update_registry(
    registry: &mut ConvertedPluginRegistry,
    esp_built: bool,
    output_plugin_exists: bool,
    mappings: &HashMap<String, Option<String>>,
) {
    if !esp_built || !output_plugin_exists {
        return;
    }
    for (source, new_formkey) in mappings {
        registry.resolutions.insert(source.clone(), new_formkey.clone());
    }
}

/// Pushes the registry's resolved formkeys into the run; a registry with nothing resolved makes no native call.
pub fn apply_registry_mappings(run: Option<&dyn TranslateRun>, registry: &ConvertedPluginRegistry) -> UnifiedResult<()> {
    let Some(run) = run else { return Ok(()) };
    let mappings: HashMap<String, String> = registry
        .resolutions
        .iter()
        .filter_map(|(source, resolved)| resolved.as_ref().filter(|r| !r.is_empty()).map(|r| (source.clone(), r.clone())))
        .collect();
    if mappings.is_empty() {
        return Ok(());
    }
    run.apply_registry_mappings(&mappings)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codebook_executable_comes_from_the_real_data_folder_not_the_merged_copy() {
        let temp = tempfile::tempdir().unwrap();
        let game = temp.path().join("Starfield");
        std::fs::create_dir_all(game.join("Data")).unwrap();
        std::fs::write(game.join("Starfield.exe"), b"MZ").unwrap();
        let merged = temp.path().join("logs/run/logs/merge");
        std::fs::create_dir_all(&merged).unwrap();
        assert_eq!(starfield_codebook_executable(&[merged.clone(), game.join("Data")]), Some(game.join("Starfield.exe")));
        assert_eq!(starfield_codebook_executable(&[merged]), None);
    }
}
