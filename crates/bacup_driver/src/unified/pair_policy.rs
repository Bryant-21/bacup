//! `PairPolicyDriver` owns the active policies, weapon receipt plan and creature-corpus progress flags, and implements `AssetPolicy`.

use conversion_native::phase::PhaseId;
use std::collections::BTreeSet;
use std::path::Path;

use conversion_native::api::run as native_run;
use conversion_native::phase::{DispatchParams, PhaseReport};
use conversion_native::game::Game;
use serde_json::{Value, json};

use crate::api::{LogLevel, PairId};
use crate::asset_phases::havok_contracts::fo4_behavior_contracts_root;
use crate::assets::melee_assets::{AssetKey, MeleeAssets, melee_asset_key};
use crate::assets::weapon_report::{MetadataRow, order_weapon_metadata_rows};
use crate::model::models::{AssetRef, PluginPortRequest};
use crate::model::source_pairs::{CreatureCorpusPolicyPayload, pair_exclude_signatures};
use crate::system::target_assets::TargetAssetStore;
use crate::unified::context::ActivePolicies;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::run_handle::RecordRun;
use crate::asset_plan::planner::AssetPolicy;

fn invalid(message: impl Into<String>) -> UnifiedError {
    UnifiedError::Invalid(message.into())
}

fn native_err(err: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(err.to_string())
}

/// The two native calls the policy phases make on the record run; `RecordRun` is the production impl.
pub trait PolicyRun {
    fn run_phase(&self, phase: PhaseId, dispatch: DispatchParams) -> UnifiedResult<PhaseReport>;
    fn weapon_metadata(&self) -> UnifiedResult<Vec<MetadataRow>>;
}

impl PolicyRun for RecordRun {
    fn run_phase(&self, phase: PhaseId, dispatch: DispatchParams) -> UnifiedResult<PhaseReport> {
        native_run::run_phase(self.owned(), phase, dispatch).map_err(native_err)
    }

    fn weapon_metadata(&self) -> UnifiedResult<Vec<MetadataRow>> {
        let rows = native_run::weapon_metadata(self.owned()).map_err(native_err)?;
        let rows = rows.into_iter().filter_map(|row| match serde_json::to_value(row) {
            Ok(Value::Object(row)) => Some(row),
            _ => None,
        });
        Ok(order_weapon_metadata_rows(rows.collect()))
    }
}

pub struct PolicyPhaseInputs<'a> {
    pub source_game: &'a str,
    pub target_game: &'a str,
    pub mod_path: &'a Path,
    pub assets: &'a [AssetRef],
    /// `ctx.source_data_dir or request.source_data_dir`.
    pub source_data_dir: Option<&'a Path>,
    /// `ctx.target_extracted_dir or request.target_extracted_dir`.
    pub target_extracted_dir: Option<&'a Path>,
    pub target_store: Option<&'a dyn TargetAssetStore>,
    /// `ctx.target_data_dir or request.target_data_dir`.
    pub target_data_dir: Option<&'a Path>,
}

#[derive(Clone, Copy, Debug, Default)]
struct CorpusProgress {
    discovered: bool,
    has_jobs: bool,
    executed: bool,
}

pub struct PairPolicyDriver {
    pub creature_corpus_policy: Option<CreatureCorpusPolicyPayload>,
    converts_weapons: bool,
    melee_assets: BTreeSet<AssetKey>,
    corpus: CorpusProgress,
    /// The Starfield pair's world-only fence; every other pair converts without one.
    fence: BTreeSet<String>,
}

impl PairPolicyDriver {
    pub fn new(request: &PluginPortRequest, policies: &ActivePolicies) -> Self {
        let options = &request.options;
        let (source_game, target_game) = (request.source_game, request.target_game);
        Self {
            creature_corpus_policy: policies.creature_corpus_policy.clone(),
            // A folder of loose assets has no weapon records.
            converts_weapons: !request.user_mod_assets_only
                && target_game == Game::Fo4
                && matches!(source_game, Game::Skyrim | Game::SkyrimSe | Game::Fnv | Game::Fo3),
            melee_assets: BTreeSet::new(),
            corpus: CorpusProgress::default(),
            fence: if (source_game, target_game) == (Game::Starfield, Game::Fo4) {
                pair_exclude_signatures(PairId::StarfieldFo4).unwrap_or_default().iter().map(|s| s.to_string()).collect()
            } else {
                BTreeSet::new()
            },
        }
    }

    pub fn creature_corpus_discovered(&self) -> bool {
        self.corpus.discovered
    }

    pub fn creature_corpus_has_jobs(&self) -> bool {
        self.corpus.has_jobs
    }

    pub fn creature_corpus_executed(&self) -> bool {
        self.corpus.executed
    }

    /// The source's weapon rows for the asset waves, and the melee files [`AssetPolicy::closure_allows`] answers from.
    pub fn plan_weapon_assets(&mut self, run: &dyn PolicyRun, assets: &[AssetRef]) -> UnifiedResult<Vec<MetadataRow>> {
        if !self.converts_weapons {
            return Ok(Vec::new());
        }
        let rows = run.weapon_metadata()?;
        self.melee_assets = MeleeAssets::build(assets, &rows).assets;
        Ok(rows)
    }

    fn checked_corpus_policy(&self) -> UnifiedResult<Option<&CreatureCorpusPolicyPayload>> {
        let Some(policy) = self.creature_corpus_policy.as_ref() else { return Ok(None) };
        if policy.policy_id != "all_creatures_v1" {
            return Err(invalid("unsupported creature corpus policy"));
        }
        let missing: Vec<&str> = [
            ("source_games", policy.source_games.is_empty()),
            ("source_plugins", policy.source_plugins.is_empty()),
            ("execution_mode", policy.execution_mode.is_empty()),
            ("debug_dir", policy.debug_dir.is_empty()),
        ]
        .into_iter()
        .filter_map(|(field, absent)| absent.then_some(field))
        .collect();
        if !missing.is_empty() {
            return Err(invalid(format!("all_creatures_v1 policy is missing required fields: {}", missing.join(", "))));
        }
        if policy.execution_mode != "strict" {
            return Err(invalid("all_creatures_v1 requires strict execution"));
        }
        if policy.debug_dir != "debug/creature_corpus" {
            return Err(invalid("all_creatures_v1 has an invalid debug directory"));
        }
        Ok(Some(policy))
    }

    fn corpus_dispatch(inputs: &PolicyPhaseInputs, runner: &Runner, params: Value) -> UnifiedResult<DispatchParams> {
        let mut log = |level: LogLevel, message: &str| runner.emit_log(level, message);
        let target_extracted = fo4_behavior_contracts_root(inputs.target_extracted_dir, inputs.target_store, &mut log)
            .map_err(|e| invalid(e.to_string()))?;
        Ok(DispatchParams {
            mod_path: inputs.mod_path.to_path_buf(),
            source_extracted_dir: inputs.source_data_dir.map(Path::to_path_buf).unwrap_or_default(),
            target_extracted_dir: target_extracted,
            target_data_dir: inputs.target_data_dir.map(Path::to_path_buf),
            params,
        })
    }
    pub fn run_creature_dependency_plan(
        &mut self,
        run: &dyn PolicyRun,
        runner: &Runner,
        inputs: &PolicyPhaseInputs,
    ) -> UnifiedResult<Option<PhaseReport>> {
        let Some(policy) = self.checked_corpus_policy()? else { return Ok(None) };
        // The FO4 human skeletons the scripted human idles and kNVSE clips retarget onto. A BACUP run without an
        // extracted tree reads them from the archive mount; otherwise every such IDLE is dropped.
        let mut log = |level: LogLevel, message: &str| runner.emit_log(level, message);
        let target_extracted = fo4_behavior_contracts_root(inputs.target_extracted_dir, inputs.target_store, &mut log)
            .map_err(|e| invalid(e.to_string()))?;
        let dispatch = DispatchParams {
            mod_path: inputs.mod_path.to_path_buf(),
            source_extracted_dir: inputs.source_data_dir.map(Path::to_path_buf).unwrap_or_default(),
            target_extracted_dir: target_extracted,
            target_data_dir: None,
            params: json!({ "debug_dir": policy.debug_dir }),
        };
        let report = run.run_phase(conversion_native::phase::PhaseId::PlanCreatureDependencies, dispatch)?;
        runner.emit_log(
            LogLevel::Info,
            "Native backend: all_creatures_v1 recursive dependency allow-set planned from the retained source run",
        );
        Ok(Some(report))
    }
    pub fn run_creature_corpus_discovery(
        &mut self,
        run: &dyn PolicyRun,
        runner: &Runner,
        inputs: &PolicyPhaseInputs,
    ) -> UnifiedResult<Option<PhaseReport>> {
        let Some(policy) = self.checked_corpus_policy()? else { return Ok(None) };
        let params = json!({ "profile": "all_creatures_v1", "debug_dir": policy.debug_dir });
        let dispatch = Self::corpus_dispatch(inputs, runner, params)?;
        let report = run.run_phase(conversion_native::phase::PhaseId::DiscoverCreatureCorpus, dispatch)?;
        self.corpus.discovered = true;
        let prepared_job_count = report.records_deferred;
        self.corpus.has_jobs = prepared_job_count > 0;
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "Native backend: all_creatures_v1 corpus discovery completed on the retained source run ({prepared_job_count} native prepared jobs)"
            ),
        );
        Ok(Some(report))
    }

    /// `Ok(None)` without a policy. Runs even when discovery prepared no jobs: execution nulls the references to the
    /// creatures it did not write (Oblivion's 992 rejected creatures left every placed creature ref naming an absent
    /// NPC_, and Actor::Revert crashed on the null base).
    pub fn run_creature_corpus_execution(
        &mut self,
        run: &dyn PolicyRun,
        runner: &Runner,
        inputs: &PolicyPhaseInputs,
    ) -> UnifiedResult<Option<PhaseReport>> {
        let Some(policy) = self.creature_corpus_policy.as_ref() else { return Ok(None) };
        if policy.policy_id != "all_creatures_v1" {
            return Err(invalid("unsupported creature corpus policy"));
        }
        if !self.corpus.discovered {
            return Err(invalid("all_creatures_v1 corpus discovery did not complete on the retained source run"));
        }
        if self.corpus.executed {
            return Err(invalid("all_creatures_v1 corpus execution already completed"));
        }
        let params = json!({ "plan_path": format!("{}/plan.json", policy.debug_dir), "mode": policy.execution_mode });
        let dispatch = Self::corpus_dispatch(inputs, runner, params)?;
        let report = run.run_phase(conversion_native::phase::PhaseId::ExecuteCreatureCorpus, dispatch).map_err(explain_missing_file)?;
        self.corpus.executed = true;
        runner.emit_log(LogLevel::Info, "Native backend: all_creatures_v1 corpus executed on the retained record run");
        Ok(Some(report))
    }
}

/// The step mostly reads what this run wrote minutes earlier, so the missing file is rarely the player's or the game's.
fn explain_missing_file(error: UnifiedError) -> UnifiedError {
    let message = error.message();
    if !message.contains("(os error 2)") && !message.contains("(os error 3)") {
        return error;
    }
    UnifiedError::Native(format!(
        "{message}. If the missing file is inside the BACUP folder, BACUP wrote it itself and something removed or blocked it, usually an \
         antivirus. Exclude the whole BACUP folder from it, then convert again."
    ))
}

fn path_parts(path: &str) -> Vec<String> {
    let lowered = path.replace('\\', "/").to_lowercase();
    let mut parts: Vec<String> = lowered.split('/').filter(|part| !part.is_empty()).map(str::to_string).collect();
    if parts.first().is_some_and(|first| first == "data") {
        parts.remove(0);
    }
    parts
}
pub fn is_world_only_audio_path(path: &str) -> bool {
    let mut parts = path_parts(path);
    let Some(first) = parts.first() else { return false };
    if first != "music" && first != "sound" {
        parts.insert(0, "sound".into());
    }
    if parts[0] == "music" {
        return true;
    }
    parts.len() >= 3 && parts[0] == "sound" && parts[1] == "fx"
}

/// `None` exclusions mean every known namespace.
pub fn is_world_only_asset_path(path: &str, asset_type: &str, exclude_signatures: Option<&BTreeSet<String>>) -> bool {
    let mut parts = path_parts(path);
    let inferred_root = match asset_type.to_lowercase().as_str() {
        "nif" => Some("meshes"),
        "texture" => Some("textures"),
        _ => None,
    };
    if let Some(root) = inferred_root.filter(|_| parts.first().is_some_and(|f| f != "meshes" && f != "textures")) {
        parts.insert(0, root.to_string());
    }
    if parts.len() < 2 || (parts[0] != "meshes" && parts[0] != "textures") {
        return true;
    }
    let mut semantic = &parts[1..];
    while let Some(namespace) = semantic.first() {
        if namespace == "creationclub" {
            semantic = semantic.get(2..).unwrap_or_default();
        } else if matches!(namespace.as_str(), "dlc01" | "dlc02" | "_byoh" | "_shared") {
            semantic = &semantic[1..];
        } else {
            break;
        }
    }
    let has = |signature: &str| exclude_signatures.is_none_or(|set| set.contains(signature));
    let mut excluded = vec!["actors", "characters", "creatures"];
    if has("ARMA") || has("ARMO") {
        excluded.extend(["armor", "clothes"]);
    }
    if has("WEAP") {
        excluded.push("weapons");
    }
    semantic.first().is_none_or(|first| !excluded.contains(&first.as_str()))
}

fn asset_owner_signature(asset: &AssetRef) -> String {
    asset.provenance.as_ref().map(|p| p.added_by_record_sig.trim().to_uppercase()).unwrap_or_default()
}

/// A record outside the fence keeps its model wherever it lives (FURN and creature skins sit under `actors/`); the
/// namespace rule only judges files no record references.
pub fn is_world_only_asset(asset: &AssetRef, exclude_signatures: &BTreeSet<String>, closure_allows: bool) -> bool {
    if closure_allows {
        return true;
    }
    let owner = asset_owner_signature(asset);
    if owner.is_empty() {
        return is_world_only_asset_path(&asset.source_path, &asset.asset_type, Some(exclude_signatures));
    }
    !exclude_signatures.contains(&owner)
}

impl AssetPolicy for PairPolicyDriver {
    fn exclusions_active(&self) -> bool {
        !self.fence.is_empty()
    }

    fn is_world_only_audio(&self, path: &str) -> bool {
        is_world_only_audio_path(path)
    }

    fn is_selected_asset(&self, asset: &AssetRef) -> bool {
        is_world_only_asset(asset, &self.fence, self.closure_allows(asset))
    }

    fn closure_allows(&self, asset: &AssetRef) -> bool {
        !self.melee_assets.is_empty() && self.melee_assets.contains(&melee_asset_key(&asset.asset_type, &asset.source_path))
    }
}
