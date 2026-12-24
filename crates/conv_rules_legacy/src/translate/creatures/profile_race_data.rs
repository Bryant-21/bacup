use conv_core::error::ConversionError;
use serde::{Deserialize, Serialize};

use conv_legacy_model::record::Record;
use conv_rigs::race_data::{Fo4RaceDataDerivation, derive_fo4_race_data};
use conv_rigs::RaceDataMapping;
use conv_legacy_model::sym::StringInterner;

use super::catalog::StableFormKey;
use super::recipe::CreatureFamilyRecipeJob;
use super::race_data::{scalar_f32, selected_cycle, struct_u16};

pub fn controller_scale_keyword() -> conv_rigs::CreatureTargetRecordReference {
    conv_rigs::CreatureTargetRecordReference::new(
        "KYWD",
        conv_rigs::TargetFormKey::new(0x249F53, "Fallout4.esm"),
    )
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreatureProfileRaceData {
    pub stats_owner: StableFormKey,
    pub base_scale_bits: u32,
    pub speed_multiplier: u16,
    pub turning_speed_bits: u32,
    pub source_level: u16,
    pub derivation: Fo4RaceDataDerivation,
}

pub fn prepare(
    family: &CreatureFamilyRecipeJob,
    stats_owner: &StableFormKey,
    record: &Record,
    interner: &StringInterner,
) -> Result<CreatureProfileRaceData, ConversionError> {
    let base_scale = scalar_f32(record, "BNAM", "float32_0", interner).ok_or(ConversionError::InvalidData("Stats owner BNAM is absent".into()))?;
    let speed_multiplier = struct_u16(record, "ACBS", "speed_multiplier", interner).ok_or(ConversionError::InvalidData("Stats owner ACBS.speed_multiplier is absent".into()))?;
    let turning_speed = scalar_f32(record, "TNAM", "float32_0", interner).ok_or(ConversionError::InvalidData("Stats owner TNAM is absent".into()))?;
    let source_level = struct_u16(record, "ACBS", "level", interner).ok_or(ConversionError::InvalidData("Stats owner ACBS.level is absent".into()))?;
    let derivation = derive(family, base_scale, speed_multiplier, turning_speed, source_level)?;
    Ok(CreatureProfileRaceData { stats_owner:stats_owner.clone(), base_scale_bits:base_scale.to_bits(), speed_multiplier, turning_speed_bits:turning_speed.to_bits(), source_level, derivation })
}

pub fn validate(profile: &CreatureProfileRaceData, family: &CreatureFamilyRecipeJob) -> Result<(), ConversionError> {
    let expected = derive(family, f32::from_bits(profile.base_scale_bits), profile.speed_multiplier, f32::from_bits(profile.turning_speed_bits), profile.source_level)?;
    if profile.derivation != expected { return Err(ConversionError::InvalidData("profile RACE derivation differs from its source Stats evidence".into())); }
    Ok(())
}

fn derive(
    family: &CreatureFamilyRecipeJob,
    base_scale: f32,
    speed_multiplier: u16,
    turning_speed: f32,
    source_level: u16,
) -> Result<Fo4RaceDataDerivation, ConversionError> {
    let baseline = family.race_data.as_ref().ok_or(ConversionError::InvalidData("family RACE evidence is absent".into()))?;
    if !base_scale.is_finite() || base_scale <= 0.0 || (speed_multiplier == 0 && baseline.movement_settings.oblivion_walk_min.is_none()) || !turning_speed.is_finite() || turning_speed < 0.0 {
        return Err(ConversionError::InvalidData("profile BNAM/ACBS.speed_multiplier/TNAM contains invalid source movement values".into()));
    }
    let mut measured = baseline.measured_evidence.clone();
    measured.male_actor_scale = Some(base_scale);
    measured.female_actor_scale = Some(base_scale);
    measured.xp_value = Some(i16::try_from(source_level.max(1)).unwrap_or(i16::MAX));
    let graph = family.graph_contract.as_ref().ok_or(ConversionError::InvalidData("family graph contract is absent".into()))?;
    let motion = family.motion_evidence.as_ref().ok_or(ConversionError::InvalidData("family motion evidence is absent".into()))?;
    let indexed = family.indexed_motion_evidence.as_ref().ok_or(ConversionError::InvalidData("family indexed motion is absent".into()))?;
    let selection = super::live_builder::build_movement_selections(std::slice::from_ref(graph), std::slice::from_ref(motion))
        .into_iter().next().ok_or(ConversionError::InvalidData("family movement selection is absent".into()))?;
    if let Some(movement) = measured.movement.as_mut() {
        if let Some(linear) = movement.linear.as_mut() {
            let source_kf = selection.locomotion_source_kf.as_deref().ok_or(ConversionError::InvalidData("moving profile lacks source locomotion".into()))?;
            let cycle = selected_cycle(indexed, source_kf).map_err(|error| ConversionError::context(format!("profile locomotion: {error:?}"), error))?;
            if selection.uses_controller_speed || cycle.planar_distance <= 0.0 {
                let min = baseline.movement_settings.oblivion_walk_min.as_ref().map_or(0.0, |(_, bits)| f32::from_bits(*bits));
                linear.max_speed = (min + (f32::from_bits(baseline.movement_settings.f_move_base_speed_bits) - min)
                    * f32::from(speed_multiplier) / 100.0) * f32::from_bits(baseline.movement_settings.locomotion_multiplier_bits);
            }
        }
        if let Some(angular) = movement.angular.as_mut() {
            let turn = selection.turn_source_kf.as_deref().map(|source_kf| selected_cycle(indexed, source_kf))
                .transpose().map_err(|error| ConversionError::context(format!("profile turn: {error:?}"), error))?;
            if movement.linear.is_some() && !turn.is_some_and(|cycle| cycle.yaw_degrees > 0.0) {
                angular.max_yaw_speed_degrees_per_second = turning_speed;
            }
        }
    }
    let derivation = derive_fo4_race_data(&measured, &baseline.scale_policy).map_err(ConversionError::external)?;
    if !matches!(derivation.mapping, RaceDataMapping::Mapped { .. }) || !derivation.missing_evidence.is_empty() {
        return Err(ConversionError::Missing("profile RACE derivation has missing measured evidence".into()));
    }
    Ok(derivation)
}
