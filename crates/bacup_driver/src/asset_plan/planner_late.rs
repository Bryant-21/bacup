//! Textures and materials (after terrain) and Havok, drivers and facegen (after the
//! record track) of the asset plan. Second `impl` of [`AssetPlanner`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use conv_core::legacy_assets::legacy_asset_root;
use mk_core::game_profiles::get_profile;
use conversion_native::native_starfield::STARFIELD_MATERIAL_SWAP_TARGETS;
use conversion_native::phase::PhaseId;
use conversion_native::terrain_textures::manifest::TerrainTextureJob;
use serde_json::Value;

use super::node::{
    HavokStageParams, MaterialStageParams, NoParams, NodeParams, PlanNode, TextureStageParams,
};
use super::planner::{AssetPlanner, PlanInputs, PlanSkip, SkipReason, WaveShim, source_file};
use crate::api::LogLevel;
use crate::asset_phases::bgsm_texture_augment::is_bgsm_or_bgem_asset;
use crate::asset_phases::havok_contracts::{fo4_behavior_contracts_root, target_havok_contract_root};
use crate::asset_phases::nif_params::is_precombined_nif_asset;
use crate::asset_phases::params::havok::{HavokInputs, havok_params};
use crate::asset_phases::params::materials::build_material_params;
use crate::asset_phases::params::nifs::DecisionView;
use crate::asset_phases::params::postprocess::PostprocessParams;
use crate::asset_phases::params::textures::{TextureParams, build_texture_params, texture_remix_params};
use crate::model::models::AssetRef;
use crate::unified::error::{UnifiedError, UnifiedResult};

/// Driver state wave A4 reads that is not part of [`PlanInputs`] (`driver.ctx` policy and legacy flags).
#[derive(Clone, Copy, Debug, Default)]
pub struct WaveA4Inputs {
    pub creature_corpus_policy_present: bool,
    pub creature_corpus_executed: bool,
    /// FNV/FO3 or Skyrim weapon animation sets were staged: their WEAPs name per-weapon NIFs that
    /// `ConvertLegacyWeaponParts` writes.
    pub fnv_weapon_animation_profiles: bool,
}

/// An effect shader's hole map: the body is cut away where it is transparent, so a flat stand-in could hide all of it.
fn is_hole_map(asset: &AssetRef) -> bool {
    asset.provenance.as_ref().is_some_and(|p| p.added_by_record_sig == "EFSH" && p.added_by_field == "NAM7")
}

/// The native `conversion_starfield_texture_sets`, for `build_starfield_material_and_texture_stages`.
pub fn native_starfield_texture_sets(
    rows: &[(String, String)],
    resolved_textures: &BTreeMap<String, String>,
) -> Result<(Vec<Value>, Vec<String>), String> {
    let resolved: HashMap<String, String> = resolved_textures.clone().into_iter().collect();
    Ok(conversion_native::phase::starfield_textures::texture_sets_from_materials(rows, &resolved))
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn some_text(path: Option<&Path>) -> Option<String> {
    path.map(path_text).filter(|text| !text.is_empty())
}

fn native<E: std::fmt::Display>(error: E) -> UnifiedError {
    UnifiedError::Native(error.to_string())
}

/// starfield:fo4 material swap overrides (`STARFIELD_MATERIAL_SWAP_TARGETS` decisions) the graph does not
/// list: no NIF names most of them, yet each needs its baked BGSM/BGEM. The stage projects them from the
/// materials database, so they carry no resolved file.
pub fn starfield_swap_targets(decisions: &[DecisionView], planned: &[AssetRef]) -> Vec<AssetRef> {
    let key = |p: &str| p.replace('\\', "/").to_ascii_lowercase();
    let mut seen: HashSet<String> = planned.iter().map(|a| key(&a.source_path)).collect();
    decisions
        .iter()
        .filter(|d| d.kind == STARFIELD_MATERIAL_SWAP_TARGETS)
        .flat_map(|d| d.message.lines())
        .map(|path| format!("Materials/{}", path.replace('\\', "/")))
        .filter(|path| seen.insert(key(path)))
        .map(|source_path| AssetRef { asset_type: "material".into(), source_path, ..AssetRef::default() })
        .collect()
}

fn resolved(asset: &AssetRef) -> &str {
    asset.resolved_path.as_deref().unwrap_or_default()
}

fn target_dirs(node: PlanNode, shim: &WaveShim, target_extracted: Option<String>) -> PlanNode {
    node.with_target_dirs(target_extracted, some_text(shim.ctx.target_data_dir.as_deref()))
}

impl AssetPlanner<'_> {

    /// `terrain_texture_jobs` is the terrain phase's bundle list (convert-all textures).
    pub fn build_wave_a3(&mut self, inputs: &mut PlanInputs, terrain_texture_jobs: &[TerrainTextureJob]) -> UnifiedResult<Vec<PlanNode>> {
        if self.wave_plan.starfield_target {
            return self.build_starfield_material_and_texture_stages(inputs, &native_starfield_texture_sets);
        }
        let mut shim = self.shim(inputs);
        let mut stages = Vec::new();
        let policies = inputs.policies;
        let all_assets = shim.graph.all_assets.clone();
        let exclusions_active = policies.exclusions_active();
        let selected = |asset: &AssetRef| !exclusions_active || policies.is_selected_asset(asset);
        let source_extracted = some_text(shim.ctx.source_data_dir.as_deref()).unwrap_or_default();
        let target_extracted = some_text(shim.ctx.target_extracted_dir.as_deref());

        if let (true, Some(run)) = (self.toggles.textures, self.runs.textures) {
            if self.wave_plan.textures_from_graph {
                let referenced: Vec<&AssetRef> = all_assets
                    .iter()
                    .filter(|a| a.asset_type == "texture" && a.source_path.to_lowercase().ends_with(".dds") && selected(a))
                    .collect();
                let mut texture_assets: Vec<AssetRef> = Vec::new();
                let mut base_game_skipped = 0u64;
                for asset in referenced {
                    if !policies.closure_allows(asset) && inputs.dedupe.has_asset(asset) {
                        base_game_skipped += 1;
                        inputs.dedupe.remove_stale_output(asset)?;
                        self.skips.push(PlanSkip { asset_type: asset.asset_type.clone(), source_path: asset.source_path.clone(), reason: SkipReason::BaseGame });
                    } else {
                        texture_assets.push(asset.clone());
                    }
                }
                if base_game_skipped > 0 {
                    self.planning_summary.textures_total += base_game_skipped;
                    self.planning_summary.textures_base_game_skipped += base_game_skipped;
                }
                let nif_paths = all_assets
                    .iter()
                    .filter(|a| {
                        a.asset_type == "nif"
                            && a.source_path.to_lowercase().ends_with(".nif")
                            && !resolved(a).is_empty()
                            && (policies.closure_allows(a) || !inputs.dedupe.has_asset(a))
                            && (shim.ctx.convert_precombined_nifs || !is_precombined_nif_asset(a))
                            && selected(a)
                    })
                    .map(source_file)
                    .collect();
                let unresolved: Vec<&AssetRef> = texture_assets.iter().filter(|a| resolved(a).is_empty()).collect();
                // What a user mod lacks may be another converted mod's: a stand-in here would hide it.
                let missing = match legacy_asset_root(&shim.ctx.source_game) {
                    Some(_) if !self.user_mod => unresolved.iter().filter(|a| !is_hole_map(a)).map(|a| a.source_path.clone()).collect(),
                    _ => Vec::new(),
                };
                if let Some(first) = unresolved.first().filter(|_| missing.is_empty()) {
                    self.runner.emit_log(
                        LogLevel::Warn,
                        &format!(
                            "[Textures] {} referenced texture(s) did not resolve and were skipped, first: {}",
                            unresolved.len(),
                            first.source_path
                        ),
                    );
                }
                texture_assets.retain(|a| !resolved(a).is_empty());
                let textures = self.texture_params(&mut shim, inputs, &texture_assets);
                let params = TextureStageParams { textures, convert_all: false, nif_paths: Some(nif_paths), missing, terrain_jobs: None };
                let node = PlanNode::new(self.wave_plan.texture_phase, run, &source_extracted, NodeParams::Textures(params));
                stages.push(target_dirs(node, &shim, target_extracted.clone()));
            } else {
                // Routed textures are the ones collection adds from the base game (Appalachia's Pip-Boy map).
                let own: Vec<AssetRef> = all_assets
                    .iter()
                    .filter(|a| self.user_mod && a.asset_type == "texture" && a.output_subpath.is_none() && !resolved(a).is_empty())
                    .cloned()
                    .collect();
                let mut textures = self.texture_params(&mut shim, inputs, &own);
                textures.source_extracted = source_extracted.clone();
                let params = TextureStageParams {
                    textures,
                    convert_all: !self.user_mod,
                    nif_paths: None,
                    missing: Vec::new(),
                    terrain_jobs: Some(terrain_texture_jobs.to_vec()),
                };
                let node = PlanNode::new(PhaseId::ConvertTexturesV2, run, &source_extracted, NodeParams::Textures(params));
                stages.push(target_dirs(node, &shim, target_extracted.clone()));
            }
        }

        if let (Some(material_phase), true, Some(run)) = (self.wave_plan.material_phase, self.toggles.materials, self.runs.textures) {
            let mut cdb_materials: Vec<AssetRef> =
                all_assets.iter().filter(|a| a.asset_type == "material" && (self.user_mod || !is_bgsm_or_bgem_asset(a))).cloned().collect();
            cdb_materials.extend(starfield_swap_targets(inputs.decisions, &cdb_materials));
            let mut summary = std::mem::take(&mut self.planning_summary);
            let input = Self::phase_input(&mut shim, inputs, &mut summary);
            let params = build_material_params(&input.env(), &cdb_materials, &input.material_source_overrides);
            drop(input);
            self.planning_summary = summary;
            let textures_copied = self.toggles.textures && !self.wave_plan.textures_from_graph;
            let params = NodeParams::Materials(MaterialStageParams { materials: params, convert_all: !self.user_mod, textures_copied });
            stages.push(target_dirs(PlanNode::new(material_phase, run, &source_extracted, params), &shim, target_extracted.clone()));
        }
        Ok(stages)
    }
    fn texture_params(&mut self, shim: &mut WaveShim, inputs: &mut PlanInputs, assets: &[AssetRef]) -> TextureParams {
        let mut summary = std::mem::take(&mut self.planning_summary);
        let input = Self::phase_input(shim, inputs, &mut summary);
        let remix = input.source_profile.map(|profile| texture_remix_params(profile.texture_remix.as_ref()));
        let params = build_texture_params(&input.env(), assets, remix);
        drop(input);
        self.planning_summary = summary;
        params
    }


    pub fn build_wave_a4(&mut self, inputs: &mut PlanInputs, a4: &WaveA4Inputs) -> UnifiedResult<Vec<PlanNode>> {
        let mut stages = self.build_wave_a4_stages(inputs, a4)?;
        // FNV/FO3 materialize template actors (target-only `materialize_leveled_template_npcs`) and so
        // write the FaceGen manifest, but skip the full A4 that plans `copy_materialized_facegen` for FO76.
        let ctx = inputs.ctx;
        if !self.wave_plan.wave_a4
            && matches!(ctx.source_game.as_str(), "fnv" | "fo3")
            && ctx.target_game == "fo4"
            && let Some(run) = self.runs.nifs.or(self.runs.textures).or(self.runs.havok)
        {
            let after: Vec<PhaseId> = stages.last().map(|s| s.phase).into_iter().collect();
            let source_extracted = some_text(ctx.source_data_dir.as_deref()).unwrap_or_default();
            let node = PlanNode::new(PhaseId::CopyMaterializedFacegen, run, &source_extracted, NodeParams::None(NoParams {})).after(&after);
            stages.push(node.with_target_dirs(some_text(ctx.target_extracted_dir.as_deref()), some_text(ctx.target_data_dir.as_deref())));
        }
        Ok(stages)
    }

    fn build_wave_a4_stages(&mut self, inputs: &mut PlanInputs, a4: &WaveA4Inputs) -> UnifiedResult<Vec<PlanNode>> {
        if a4.creature_corpus_policy_present {
            if !a4.creature_corpus_executed {
                return Err(UnifiedError::Invalid("all_creatures_v1 corpus execution did not complete on the retained record run".into()));
            }
            // The corpus replaces only the full A4 creature stages; a legacy pair's weapon part NIFs below still ship.
            if self.wave_plan.wave_a4 {
                return Ok(Vec::new());
            }
        }
        let shim = self.shim(inputs);
        let ctx = &shim.ctx;
        let source_extracted = some_text(ctx.source_data_dir.as_deref()).unwrap_or_default();
        let target_extracted = some_text(ctx.target_extracted_dir.as_deref());
        let target_extracted_text = target_extracted.clone().unwrap_or_default();
        let store = inputs.target_store;
        let runner = self.runner;
        let mut log = |level: LogLevel, message: &str| runner.emit_log(level, message);
        if !self.wave_plan.wave_a4 {
            if !a4.fnv_weapon_animation_profiles {
                return Ok(Vec::new());
            }
            let Some(run) = self.runs.nifs.or(self.runs.havok) else {
                return Err(UnifiedError::Invalid("FNV weapon profiles require a weapon asset run".into()));
            };
            let root = fo4_behavior_contracts_root(ctx.target_extracted_dir.as_deref(), store, &mut log).map_err(native)?;
            let node = PlanNode::new(PhaseId::ConvertLegacyWeaponParts, run, &source_extracted, NodeParams::None(NoParams {}));
            return Ok(vec![node.with_target_dirs(some_text(root.as_deref()), None)]);
        }

        let mut stages: Vec<PlanNode> = Vec::new();
        let target_behaviors = inputs.dedupe.target_behavior_paths().clone();
        if let (true, Some(run)) = (self.toggles.havok, self.runs.havok) {
            // Whole-plugin: enumerate-and-convert every source .hkx in Rust; a graph walk silently
            // drops UniqueBehaviors/GenericBehaviors/weapon behaviors.
            let additional_roots: Vec<String> = ctx.additional_source_asset_roots.iter().map(|p| path_text(p)).collect();
            let havok_inputs = HavokInputs {
                source_game: &ctx.source_game,
                target_game: &ctx.target_game,
                asset_prefix: get_profile(&ctx.source_game).map_or("", |p| p.asset_prefix),
                target_havok_version_id: get_profile(&ctx.target_game).and_then(|p| p.havok_version_id),
                additional_source_asset_roots: &additional_roots,
                overwrite_existing: ctx.overwrite_existing,
                assets: &shim.graph.all_assets,
                target_behaviors: &target_behaviors,
            };
            let params = NodeParams::Havok(HavokStageParams { havok: havok_params(&havok_inputs), convert_all: !self.user_mod });
            // FO76 clips are remapped onto the FO4 rig skeletons, which the staged contract tree carries.
            let havok_target = if ctx.source_game == "fo76" {
                let root = fo4_behavior_contracts_root(ctx.target_extracted_dir.as_deref(), store, &mut log).map_err(native)?;
                some_text(root.as_deref())
            } else {
                target_extracted.clone()
            };
            stages.push(target_dirs(PlanNode::new(PhaseId::ConvertHavok, run, &source_extracted, params), &shim, havok_target));
        }
        if let (true, Some(run)) = (self.toggles.havok, self.runs.havok) {
            let contracts = target_havok_contract_root(
                &ctx.source_game,
                &ctx.target_game,
                &ctx.mod_path,
                ctx.target_extracted_dir.as_deref(),
                store,
                &mut log,
            )
            .map_err(native)?;
            let params = PostprocessParams {
                source_archive_dirs: ctx.source_archive_dirs.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
            };
            let node = PlanNode::new(PhaseId::PostprocessHavokAssets, run, &source_extracted, NodeParams::Postprocess(params));
            stages.push(node.with_target_dirs(some_text(contracts.as_deref()), None).after(&[PhaseId::ConvertHavok]));
        }
        if let (true, true, Some(run)) = (self.toggles.drivers, self.toggles.havok, self.runs.havok) {
            stages.push(
                PlanNode::new(PhaseId::SynthesizeDrivers, run, &target_extracted_text, NodeParams::None(NoParams {})).after(&[PhaseId::PostprocessHavokAssets]),
            );
        }
        if let Some(run) = self.runs.nifs.or(self.runs.textures).or(self.runs.havok) {
            let after: Vec<PhaseId> = stages.last().map(|s| s.phase).into_iter().collect();
            let node = PlanNode::new(PhaseId::CopyMaterializedFacegen, run, &source_extracted, NodeParams::None(NoParams {})).after(&after);
            stages.push(target_dirs(node, &shim, target_extracted));
        }
        Ok(stages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_targets_queue_once_beside_the_graph_materials() {
        let graph = [AssetRef { asset_type: "material".into(), source_path: "materials/common/a.mat".into(), ..AssetRef::default() }];
        let decisions = [
            DecisionView { kind: STARFIELD_MATERIAL_SWAP_TARGETS, message: "Common\\A.mat\nCommon\\B.mat" },
            DecisionView { kind: STARFIELD_MATERIAL_SWAP_TARGETS, message: "common\\b.mat" },
            DecisionView { kind: "other", message: "Common\\C.mat" },
        ];
        let paths: Vec<String> = starfield_swap_targets(&decisions, &graph).into_iter().map(|a| a.source_path).collect();
        assert_eq!(paths, ["Materials/Common/B.mat"]);
    }
}
