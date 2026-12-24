use std::path::Path;

use mk_core::game_profiles::get_profile;
use serde::Serialize;

use conversion_native::phase::PhaseId;

use crate::model::models::{ConversionContext, PhaseSelection};

/// User-visible asset phase enables (`AssetWaveToggles`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct AssetWaveToggles {
    pub nifs: bool,
    pub textures: bool,
    pub materials: bool,
    pub havok: bool,
    pub drivers: bool,
    pub sounds: bool,
    pub animations: bool,
}

impl Default for AssetWaveToggles {
    fn default() -> Self {
        Self { nifs: true, textures: true, materials: true, havok: true, drivers: true, sounds: true, animations: true }
    }
}

impl AssetWaveToggles {
    pub fn from_selection(selection: &PhaseSelection) -> Self {
        Self {
            nifs: selection.convert_nifs,
            textures: selection.convert_textures,
            materials: selection.convert_materials,
            havok: selection.convert_havok,
            drivers: selection.synthesize_drivers,
            sounds: selection.copy_sounds,
            animations: selection.convert_animations,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AssetWavePlan {
    pub nif_phase: PhaseId,
    pub texture_phase: PhaseId,
    pub material_phase: Option<PhaseId>,
    pub wave_a4: bool,
    /// Legacy sources have no extracted tree to walk and convert the referenced set instead.
    pub textures_from_graph: bool,
    /// fo4:starfield replaces the FO4-target asset track with the three Starfield writers.
    pub starfield_target: bool,
}

impl Default for AssetWavePlan {
    fn default() -> Self {
        Self {
            nif_phase: PhaseId::ConvertNifsV2,
            texture_phase: PhaseId::ConvertTexturesV2,
            material_phase: Some(PhaseId::ConvertMaterialsV2),
            wave_a4: true,
            textures_from_graph: false,
            starfield_target: false,
        }
    }
}

pub fn wave_plan_for(source_game: &str, target_game: &str) -> AssetWavePlan {
    if target_game.eq_ignore_ascii_case("starfield") {
        return AssetWavePlan {
            nif_phase: PhaseId::StarfieldMeshes,
            texture_phase: PhaseId::StarfieldTextures,
            material_phase: Some(PhaseId::StarfieldMaterials),
            wave_a4: false,
            textures_from_graph: true,
            starfield_target: true,
        };
    }
    if source_game.eq_ignore_ascii_case("skyrimse") {
        return AssetWavePlan { material_phase: None, wave_a4: false, textures_from_graph: true, ..AssetWavePlan::default() };
    }
    match get_profile(source_game).map(|profile| profile.engine) {
        Some("gamebryo") => AssetWavePlan {
            nif_phase: PhaseId::ConvertGamebryoNifs,
            material_phase: None,
            wave_a4: false,
            textures_from_graph: true,
            ..AssetWavePlan::default()
        },
        Some("creation2") => AssetWavePlan { wave_a4: false, ..AssetWavePlan::default() },
        _ => AssetWavePlan::default(),
    }
}

/// Whether a Havok post-process runs; the policy fact comes from the caller (`pair_policy.rs`).
pub fn has_havok_postprocess(ctx: &ConversionContext, convert_havok: bool, creature_corpus_policy_present: bool) -> bool {
    convert_havok && wave_plan_for(&ctx.source_game, &ctx.target_game).wave_a4 && !creature_corpus_policy_present
}

pub fn requires_fo76_behavior_animtext(ctx: &ConversionContext, convert_havok: bool, creature_corpus_policy_present: bool) -> bool {
    ctx.source_game == "fo76"
        && ctx.target_game == "fo4"
        && has_havok_postprocess(ctx, convert_havok, creature_corpus_policy_present)
        && source_vfs::is_file(&Path::new(&ctx.mod_path).join("debug/fo76_behaviors/plan.json"))
}
