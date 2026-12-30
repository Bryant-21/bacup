//! FNV/FO3 source-owned creature RACE DATA evidence adapter.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use nif_core_native::model::{NifFile, NifValue};
use nif_core_native::world_bounds::{
    WorldBounds, WorldBoundsError, aggregate_named_node_world_bounds, aggregate_render_world_bounds,
    aggregate_render_world_bounds_without_particles,
};
use serde::{Deserialize, Serialize};

use conv_legacy_model::record::{FieldValue, Record};
use conv_rigs::{CreatureGraphTemplate, Fo4RaceFlag2};
use conv_rigs::race_data::{
    AngularMotionEvidence, CapsuleEvidence, ControllerArchitecture, DefaultWeightEvidence,
    Fo4RaceDataDerivation, Fo4RaceDataScalePolicy, LinearMotionEvidence, MeasuredBounds,
    MeasurementAxis, MovementArchitecture, MovementSemantics, RaceDataDerivationError,
    RaceDataEvidenceField, SourceFamilyRaceDataEvidence, derive_fo4_race_data,
};
use conv_legacy_model::sym::StringInterner;

use super::legacy::LegacyRecordSource;
use super::catalog::{
    AssetReadiness, BodyReadiness, BodyVariantKey, CreatureCorpusPlan, CreatureDisposition,
    CreatureFamilyKind, CreatureProvenance, LegacyCreatureGame,
    ProxyBlocker, ProxyReadiness, RigFamilyKey, SpecialCreatureReason,
    StableFormKey,
};
use super::motion::{
    BindingCompatibility, CreatureMotionFamilyEvidence, KfParseEvidence, RootMotionEvidence,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyRaceDataSelection {
    pub rig: RigFamilyKey,
    pub source_creature: StableFormKey,
    pub source_body: BodyVariantKey,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RigRaceDataEvidence {
    pub rig: RigFamilyKey,
    pub skeleton_bounds: Option<MeasuredBounds>,
    pub up_axis: MeasurementAxis,
    pub geometry_scale_to_fo4: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BodyRaceDataEvidence {
    pub body: BodyVariantKey,
    pub body_bounds: Option<MeasuredBounds>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ControllerRaceDataEvidence {
    pub rig: RigFamilyKey,
    pub capsule: Option<CapsuleEvidence>,
    pub movement: Option<MovementSemantics>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CreatureRaceDataEvidence {
    pub creature: StableFormKey,
    pub male_actor_scale: Option<f32>,
    pub female_actor_scale: Option<f32>,
    pub default_weights: Option<DefaultWeightEvidence>,
    pub injured_health_percent: Option<f32>,
    pub body_biped_object: Option<i32>,
    pub xp_value: Option<i16>,
}

#[derive(Clone, Copy, Debug)]
pub struct LegacyRaceDataEvidenceInputs<'a> {
    pub selections: &'a [FamilyRaceDataSelection],
    pub rigs: &'a [RigRaceDataEvidence],
    pub bodies: &'a [BodyRaceDataEvidence],
    pub controllers: &'a [ControllerRaceDataEvidence],
    pub creatures: &'a [CreatureRaceDataEvidence],
}

impl Default for LegacyRaceDataEvidenceInputs<'_> {
    fn default() -> Self {
        Self {
            selections: &[],
            rigs: &[],
            bodies: &[],
            controllers: &[],
            creatures: &[],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FamilyRaceDataIssue {
    MissingFamilySelection,
    DuplicateFamilySelection,
    UnknownSourceCreature(StableFormKey),
    UnknownSourceBody(BodyVariantKey),
    SourceCreatureNotVisualOwner(StableFormKey),
    SourceCreatureRigMismatch {
        expected: RigFamilyKey,
        actual: RigFamilyKey,
    },
    SourceCreatureBodyMismatch {
        expected: BodyVariantKey,
        actual: BodyVariantKey,
    },
    SourceGameMismatch {
        rig_game: LegacyCreatureGame,
        creature_game: LegacyCreatureGame,
    },
    CatalogRigUnavailable(String),
    CatalogBodyUnavailable(String),
    MissingRigEvidence,
    DuplicateRigEvidence,
    MissingBodyEvidence,
    DuplicateBodyEvidence,
    MissingControllerEvidence,
    DuplicateControllerEvidence,
    MissingCreatureEvidence,
    DuplicateCreatureEvidence,
    InvalidEvidence {
        field: RaceDataEvidenceField,
        reason: String,
    },
    InvalidDerivedTarget(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum FamilyRaceDataStatus {
    Ready {
        evidence: SourceFamilyRaceDataEvidence,
        derivation: Fo4RaceDataDerivation,
    },
    Missing {
        fields: Vec<RaceDataEvidenceField>,
        issues: Vec<FamilyRaceDataIssue>,
    },
    Invalid {
        fields: Vec<RaceDataEvidenceField>,
        issues: Vec<FamilyRaceDataIssue>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct FamilyRaceDataEntry {
    pub rig: RigFamilyKey,
    pub provenance: LegacyCreatureGame,
    pub family_kind: CreatureFamilyKind,
    pub selection: Option<FamilyRaceDataSelection>,
    pub status: FamilyRaceDataStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProxyRaceDataBlocker {
    Catalog(ProxyBlocker),
    MissingTerminalVisualOwner(StableFormKey),
    TerminalIsNotVisualOwner(StableFormKey),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordRaceDataDisposition {
    VisualOwner {
        rig: RigFamilyKey,
    },
    Proxy {
        rig: RigFamilyKey,
        terminal_visual_owners: Vec<StableFormKey>,
    },
    AmbiguousProxy {
        rigs: Vec<RigFamilyKey>,
        terminal_visual_owners: Vec<StableFormKey>,
    },
    UnavailableProxy {
        blockers: Vec<ProxyRaceDataBlocker>,
    },
    Special {
        reason: SpecialCreatureReason,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordRaceDataEntry {
    pub source: StableFormKey,
    pub provenance: CreatureProvenance,
    pub disposition: RecordRaceDataDisposition,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RaceDataAdapterAccounting {
    pub catalog_records: usize,
    pub record_dispositions: usize,
    pub fnv_records: usize,
    pub fo3_records: usize,
    pub oblivion_records: usize,
    pub visual_owner_records: usize,
    pub proxy_records: usize,
    pub ambiguous_proxy_records: usize,
    pub unavailable_proxy_records: usize,
    pub special_records: usize,
    pub rig_families: usize,
    pub ready_families: usize,
    pub missing_families: usize,
    pub invalid_families: usize,
    pub records_with_ready_family: usize,
    pub records_with_missing_family: usize,
    pub records_with_invalid_family: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LegacyRaceDataAdapterPlan {
    pub families: Vec<FamilyRaceDataEntry>,
    pub records: Vec<RecordRaceDataEntry>,
    pub accounting: RaceDataAdapterAccounting,
}

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum LegacyRaceDataAdapterError {
    #[error("invalid FO4 size policy: {0}")]
    InvalidSizePolicy(String),
    #[error("creature catalog accounting drifted: {0}")]
    CatalogAccounting(String),
    #[error("creature catalog contains duplicate record {0}")]
    DuplicateCatalogRecord(StableFormKey),
    #[error("creature catalog contains duplicate rig family {0:?}")]
    DuplicateCatalogRig(RigFamilyKey),
    #[error("creature catalog contains duplicate body variant {0:?}")]
    DuplicateCatalogBody(BodyVariantKey),
    #[error("creature catalog attack-set coverage drifted for {0:?}")]
    AttackSetCoverage(RigFamilyKey),
    #[error("race-data adapter accounting drifted: {0}")]
    AdapterAccounting(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProductionRaceDataRequirement {
    RigMeasurements {
        rig: RigFamilyKey,
        skeleton_path: String,
    },
    BodyMeasurements {
        body: BodyVariantKey,
        body_paths: Vec<String>,
    },
    ControllerMeasurements {
        rig: RigFamilyKey,
        skeleton_path: String,
    },
    CreatureSemantics {
        creature: StableFormKey,
        provenance: LegacyCreatureGame,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RaceDataFidelityReceipt {
    SchemaAbsentDefaulted {
        creature: StableFormKey,
        field: RaceDataEvidenceField,
        policy: String,
    },
    LevelAsXp {
        creature: StableFormKey,
        source_level: u16,
        xp_value: i16,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CreatureRecordEvidenceIssue {
    MissingSourceRecord(StableFormKey),
    DuplicateSourceRecord(StableFormKey),
    WrongSourceSignature {
        creature: StableFormKey,
        signature: String,
    },
    MissingEvidence {
        creature: StableFormKey,
        field: RaceDataEvidenceField,
    },
    InvalidEvidence {
        creature: StableFormKey,
        field: RaceDataEvidenceField,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoadedCreatureRecordRaceDataEvidence {
    pub creatures: Vec<CreatureRaceDataEvidence>,
    pub issues: Vec<CreatureRecordEvidenceIssue>,
    pub fidelity_receipts: Vec<RaceDataFidelityReceipt>,
    pub remaining_requirements: Vec<ProductionRaceDataRequirement>,
}

pub fn build_family_race_data_selections(
    catalog: &CreatureCorpusPlan,
) -> Vec<FamilyRaceDataSelection> {
    let ready_bodies = catalog
        .body_variants
        .iter()
        .filter(|body| matches!(body.readiness, BodyReadiness::Ready))
        .map(|body| &body.key)
        .collect::<BTreeSet<_>>();
    let mut selections = Vec::new();
    for family in &catalog.rig_families {
        let mut owners = catalog
            .records
            .iter()
            .filter_map(|record| match &record.disposition {
                CreatureDisposition::VisualOwner { rig, body } if rig == &family.key => {
                    Some((record.source.clone(), body.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        // A body that is only its skeleton (an effect actor's glow cores) does not size the family's race.
        let skeleton_only = |body: &BodyVariantKey| body.body_paths.len() == 1 && body.body_paths[0].eq_ignore_ascii_case(&body.rig.skeleton_path);
        owners.sort_by(|left, right| {
            ready_bodies
                .contains(&right.1)
                .cmp(&ready_bodies.contains(&left.1))
                .then_with(|| skeleton_only(&left.1).cmp(&skeleton_only(&right.1)))
                .then_with(|| left.cmp(right))
        });
        if let Some((source_creature, source_body)) = owners.into_iter().next() {
            selections.push(FamilyRaceDataSelection {
                rig: family.key.clone(),
                source_creature,
                source_body,
            });
        }
    }
    selections.sort_by(|left, right| left.rig.cmp(&right.rig));
    selections
}

pub fn load_creature_record_race_data_evidence(
    catalog: &CreatureCorpusPlan,
    selections: &[FamilyRaceDataSelection],
    records: &[Record],
    interner: &StringInterner,
) -> LoadedCreatureRecordRaceDataEvidence {
    let mut records_by_key = BTreeMap::<StableFormKey, Vec<&Record>>::new();
    for record in records {
        let Some(plugin) = interner.resolve(record.form_key.plugin) else {
            continue;
        };
        records_by_key
            .entry(StableFormKey {
                local: record.form_key.local,
                plugin: plugin.to_ascii_lowercase(),
            })
            .or_default()
            .push(record);
    }
    let mut requirements = production_evidence_requirements(catalog)
        .into_iter()
        .collect::<BTreeSet<_>>();
    let provenance = catalog
        .records
        .iter()
        .map(|record| (record.source.clone(), record.provenance.game))
        .collect::<BTreeMap<_, _>>();
    let mut creatures = Vec::new();
    let mut issues = Vec::new();
    let mut fidelity_receipts = Vec::new();

    for selection in selections {
        let candidates = records_by_key
            .get(&selection.source_creature)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if candidates.is_empty() {
            issues.push(CreatureRecordEvidenceIssue::MissingSourceRecord(
                selection.source_creature.clone(),
            ));
            continue;
        }
        if candidates.len() != 1 {
            issues.push(CreatureRecordEvidenceIssue::DuplicateSourceRecord(
                selection.source_creature.clone(),
            ));
            continue;
        }
        let record = candidates[0];
        if record.sig.as_str() != "CREA" {
            issues.push(CreatureRecordEvidenceIssue::WrongSourceSignature {
                creature: selection.source_creature.clone(),
                signature: record.sig.as_str().to_string(),
            });
            continue;
        }
        let base_scale = scalar_f32(record, "BNAM", "float32_0", interner);
        if base_scale.is_none() {
            for field in [
                RaceDataEvidenceField::MaleActorScale,
                RaceDataEvidenceField::FemaleActorScale,
            ] {
                issues.push(CreatureRecordEvidenceIssue::MissingEvidence {
                    creature: selection.source_creature.clone(),
                    field,
                });
            }
        } else if base_scale.is_some_and(|value| !value.is_finite() || value <= 0.0) {
            for field in [
                RaceDataEvidenceField::MaleActorScale,
                RaceDataEvidenceField::FemaleActorScale,
            ] {
                issues.push(CreatureRecordEvidenceIssue::InvalidEvidence {
                    creature: selection.source_creature.clone(),
                    field,
                    reason: "BNAM base scale must be finite and positive".to_string(),
                });
            }
        }
        let source_level = xp_level(record, interner);
        if source_level.is_none() {
            issues.push(CreatureRecordEvidenceIssue::MissingEvidence {
                creature: selection.source_creature.clone(),
                field: RaceDataEvidenceField::XpValue,
            });
        }
        let xp_value = source_level.map(|level| i16::try_from(level.max(1)).unwrap_or(i16::MAX));
        let default_weights = DefaultWeightEvidence {
            male: [0.0, 0.0, 0.0],
            female: [0.0, 0.0, 0.0],
            ungendered: true,
        };
        fidelity_receipts.extend([
            RaceDataFidelityReceipt::SchemaAbsentDefaulted {
                creature: selection.source_creature.clone(),
                field: RaceDataEvidenceField::DefaultWeights,
                policy: "legacy_crea_ungendered_no_morph_channels_v1".to_string(),
            },
            RaceDataFidelityReceipt::SchemaAbsentDefaulted {
                creature: selection.source_creature.clone(),
                field: RaceDataEvidenceField::InjuredHealthPercent,
                policy: "disable_invented_injury_threshold_v1".to_string(),
            },
            RaceDataFidelityReceipt::SchemaAbsentDefaulted {
                creature: selection.source_creature.clone(),
                field: RaceDataEvidenceField::BodyBipedObject,
                policy: "legacy_crea_has_no_biped_object_slot_v1".to_string(),
            },
        ]);
        if let (Some(source_level), Some(xp_value)) = (source_level, xp_value) {
            fidelity_receipts.push(RaceDataFidelityReceipt::LevelAsXp {
                creature: selection.source_creature.clone(),
                source_level,
                xp_value,
            });
        }
        creatures.push(CreatureRaceDataEvidence {
            creature: selection.source_creature.clone(),
            male_actor_scale: base_scale,
            female_actor_scale: base_scale,
            default_weights: Some(default_weights),
            injured_health_percent: Some(0.0),
            body_biped_object: Some(-1),
            xp_value,
        });
        if base_scale.is_some()
            && source_level.is_some()
            && let Some(game) = provenance.get(&selection.source_creature).copied()
        {
            requirements.remove(&ProductionRaceDataRequirement::CreatureSemantics {
                creature: selection.source_creature.clone(),
                provenance: game,
            });
        }
    }
    creatures.sort_by(|left, right| left.creature.cmp(&right.creature));
    issues.sort();
    issues.dedup();
    fidelity_receipts.sort();
    fidelity_receipts.dedup();
    LoadedCreatureRecordRaceDataEvidence {
        creatures,
        issues,
        fidelity_receipts,
        remaining_requirements: requirements.into_iter().collect(),
    }
}

pub fn scalar_f32(
    record: &Record,
    signature: &str,
    member: &str,
    interner: &StringInterner,
) -> Option<f32> {
    let value = record
        .fields
        .iter()
        .find(|field| field.sig.as_str() == signature)
        .map(|field| &field.value)?;
    match value {
        FieldValue::Float(value) => Some(*value as f32),
        FieldValue::Int(value) => Some(*value as f32),
        FieldValue::Uint(value) => Some(*value as f32),
        FieldValue::Bytes(bytes) if bytes.len() == 4 => {
            Some(f32::from_le_bytes(bytes.as_slice().try_into().ok()?))
        }
        FieldValue::Struct(fields) => fields
            .iter()
            .find(|(name, _)| interner.resolve(*name) == Some(member))
            .and_then(|(_, value)| match value {
                FieldValue::Float(value) => Some(*value as f32),
                FieldValue::Int(value) => Some(*value as f32),
                FieldValue::Uint(value) => Some(*value as f32),
                _ => None,
            }),
        _ => None,
    }
}

/// The level a creature pays experience for. A player-levelled FO3/FNV creature keeps a multiplier (1000 = the player's
/// level) in ACBS.level, so its lowest level counts.
pub fn xp_level(record: &Record, interner: &StringInterner) -> Option<u16> {
    player_level_range(record, interner).map(|(lowest, _)| lowest).or_else(|| struct_u16(record, "ACBS", "level", interner))
}

/// The lowest and highest level of a creature that levels with the player (0 = no limit); `None` for a fixed level.
pub fn player_level_range(record: &Record, interner: &StringInterner) -> Option<(u16, u16)> {
    let acbs = &record.fields.iter().find(|field| field.sig.as_str() == "ACBS")?.value;
    let player_levelled = match acbs {
        FieldValue::Bytes(bytes) => bytes.len() == 24 && bytes[0] & 0x80 != 0,
        FieldValue::Struct(fields) => fields.iter().any(|(name, value)| {
            interner.resolve(*name) == Some("flags") && matches!(value, FieldValue::Uint(flags) if flags & 0x80 != 0)
        }),
        _ => false,
    };
    let limit = |member| struct_u16(record, "ACBS", member, interner);
    if player_levelled { Some((limit("calc_min")?, limit("calc_max")?)) } else { None }
}

pub fn struct_u16(
    record: &Record,
    signature: &str,
    member: &str,
    interner: &StringInterner,
) -> Option<u16> {
    let value = record
        .fields
        .iter()
        .find(|field| field.sig.as_str() == signature)
        .map(|field| &field.value)?;
    match value {
        FieldValue::Struct(fields) => fields
            .iter()
            .find(|(name, _)| interner.resolve(*name) == Some(member))
            .and_then(|(_, value)| match value {
                FieldValue::Uint(value) => u16::try_from(*value).ok(),
                FieldValue::Int(value) => u16::try_from(*value).ok(),
                _ => None,
            }),
        FieldValue::Bytes(bytes) if signature == "ACBS" && bytes.len() == 16 => {
            match member {
                "level" => Some(i16::from_le_bytes(bytes[10..12].try_into().ok()?).max(1) as u16),
                "speed_multiplier" => record.fields.iter().find(|field| field.sig.as_str() == "DATA")
                    .and_then(|field| match &field.value { FieldValue::Bytes(data) if data.len() == 20 => Some(u16::from(data[16])), _ => None }),
                _ => None,
            }
        }
        FieldValue::Bytes(bytes) if signature == "ACBS" && bytes.len() == 24 => {
            let offset = match member {
                "level" => 8,
                "calc_min" => 10,
                "calc_max" => 12,
                "speed_multiplier" => 14,
                _ => return None,
            };
            Some(u16::from_le_bytes(
                bytes[offset..offset + 2].try_into().ok()?,
            ))
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RigNifMeasurementContext {
    pub rig: RigFamilyKey,
    pub up_axis: MeasurementAxis,
    pub geometry_scale_to_fo4: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RigControllerRaceDataContext {
    pub rig: RigFamilyKey,
    pub architecture: ControllerArchitecture,
    pub movement: Option<MovementSemantics>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LegacyMovementBaseSettings {
    pub game: LegacyCreatureGame,
    pub f_move_base_speed_source: StableFormKey,
    pub locomotion_multiplier_source: StableFormKey,
    pub f_move_base_speed: f32,
    pub locomotion_multiplier: f32,
    pub oblivion_walk_min: Option<(StableFormKey, f32)>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LegacyMovementBaseSettingsIssue {
    MissingSetting {
        game: LegacyCreatureGame,
        editor_id: String,
    },
    WinningCollision {
        game: LegacyCreatureGame,
        editor_id: String,
        precedence: u32,
    },
    InvalidSettingValue {
        game: LegacyCreatureGame,
        editor_id: String,
        source: StableFormKey,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoadedLegacyMovementBaseSettings {
    pub settings: Vec<LegacyMovementBaseSettings>,
    pub issues: Vec<LegacyMovementBaseSettingsIssue>,
}

pub fn load_legacy_movement_base_settings(
    catalog: &CreatureCorpusPlan,
    sources: &[LegacyRecordSource<'_>],
    interner: &StringInterner,
) -> LoadedLegacyMovementBaseSettings {
    const BASE_SPEED: &str = "fmovebasespeed";
    const LOCOMOTION_MULTIPLIER: &str = "fmoverunmult";

    let required_games = catalog
        .rig_families
        .iter()
        .map(|family| family.key.game)
        .collect::<BTreeSet<_>>();
    let mut candidates =
        BTreeMap::<(LegacyCreatureGame, String), Vec<&LegacyRecordSource<'_>>>::new();
    for source in sources {
        if source.record.sig.as_str() != "GMST" {
            continue;
        }
        let Some(editor_id) = source.record.eid.and_then(|eid| interner.resolve(eid)) else {
            continue;
        };
        let normalized = editor_id.to_ascii_lowercase();
        if matches!(normalized.as_str(), BASE_SPEED | LOCOMOTION_MULTIPLIER | "fmovecreaturewalkmin" | "fmovecreaturewalkmax") {
            candidates
                .entry((source.provenance.game, normalized))
                .or_default()
                .push(source);
        }
    }
    let mut values = BTreeMap::<(LegacyCreatureGame, String), (StableFormKey, f32)>::new();
    let mut issues = Vec::new();
    for game in required_games.iter().copied() {
        let required: &[&str] = if game == LegacyCreatureGame::Oblivion {
            &["fmovecreaturewalkmin", "fmovecreaturewalkmax", LOCOMOTION_MULTIPLIER]
        } else { &[BASE_SPEED, LOCOMOTION_MULTIPLIER] };
        for &editor_id in required {
            let key = (game, editor_id.to_string());
            let Some(entries) = candidates.get(&key) else {
                issues.push(LegacyMovementBaseSettingsIssue::MissingSetting {
                    game,
                    editor_id: editor_id.to_string(),
                });
                continue;
            };
            let precedence = entries
                .iter()
                .map(|entry| entry.provenance.precedence)
                .max()
                .expect("candidate list is nonempty");
            let winners = entries
                .iter()
                .filter(|entry| entry.provenance.precedence == precedence)
                .copied()
                .collect::<Vec<_>>();
            if winners.len() != 1 {
                issues.push(LegacyMovementBaseSettingsIssue::WinningCollision {
                    game,
                    editor_id: editor_id.to_string(),
                    precedence,
                });
                continue;
            }
            let winner = winners[0];
            let source_key = stable_record_key(winner.record, interner);
            let Some(source_key) = source_key else {
                issues.push(LegacyMovementBaseSettingsIssue::InvalidSettingValue {
                    game,
                    editor_id: editor_id.to_string(),
                    source: StableFormKey {
                        plugin: winner.provenance.source_plugin.to_ascii_lowercase(),
                        local: winner.record.form_key.local,
                    },
                });
                continue;
            };
            let value = scalar_f32(winner.record, "DATA", "float_float", interner);
            if value.is_none_or(|value| !value.is_finite() || value <= 0.0) {
                issues.push(LegacyMovementBaseSettingsIssue::InvalidSettingValue {
                    game,
                    editor_id: editor_id.to_string(),
                    source: source_key,
                });
                continue;
            }
            values.insert(key, (source_key, value.expect("checked above")));
        }
    }
    let mut settings = Vec::new();
    for game in required_games {
        let base_setting = if game == LegacyCreatureGame::Oblivion { "fmovecreaturewalkmax" } else { BASE_SPEED };
        let Some((base_source, base_speed)) = values.get(&(game, base_setting.to_string())) else {
            continue;
        };
        let Some((multiplier_source, multiplier)) =
            values.get(&(game, LOCOMOTION_MULTIPLIER.to_string()))
        else {
            continue;
        };
        settings.push(LegacyMovementBaseSettings {
            game,
            f_move_base_speed_source: base_source.clone(),
            locomotion_multiplier_source: multiplier_source.clone(),
            f_move_base_speed: *base_speed,
            locomotion_multiplier: *multiplier,
            oblivion_walk_min: values.get(&(game, "fmovecreaturewalkmin".into())).cloned(),
        });
    }
    settings.sort_by_key(|settings| settings.game);
    issues.sort();
    issues.dedup();
    LoadedLegacyMovementBaseSettings { settings, issues }
}

fn stable_record_key(record: &Record, interner: &StringInterner) -> Option<StableFormKey> {
    Some(StableFormKey {
        local: record.form_key.local,
        plugin: interner
            .resolve(record.form_key.plugin)?
            .to_ascii_lowercase(),
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct LegacyMovementGraphSelection {
    pub rig: RigFamilyKey,
    pub graph_template: CreatureGraphTemplate,
    pub locomotion_source_kf: Option<String>,
    pub turn_source_kf: Option<String>,
    pub stationary_cycle_source_kf: Option<String>,
    pub uses_controller_speed: bool,
    pub aiming_capable: bool,
    pub aim_tolerance_degrees: Option<f32>,
    pub orientation_pitch_degrees: Option<f32>,
    pub orientation_roll_degrees: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LegacyMovementIssue {
    MissingGraphSelection(RigFamilyKey),
    DuplicateGraphSelection(RigFamilyKey),
    MissingBaseSettings(LegacyCreatureGame),
    DuplicateBaseSettings(LegacyCreatureGame),
    MissingFamilySelection(RigFamilyKey),
    MissingSourceRecord(StableFormKey),
    DuplicateSourceRecord(StableFormKey),
    MissingCreatureSpeedMultiplier(StableFormKey),
    InvalidCreatureSpeedMultiplier(StableFormKey),
    MissingCreatureTurningSpeed(StableFormKey),
    InvalidCreatureTurningSpeed(StableFormKey),
    MissingMotionFamily(RigFamilyKey),
    DuplicateMotionFamily(RigFamilyKey),
    MissingSelectedKf {
        rig: RigFamilyKey,
        role: String,
    },
    UnreferencedSelectedKf {
        rig: RigFamilyKey,
        role: String,
        source_kf: String,
    },
    DuplicateSelectedKf {
        rig: RigFamilyKey,
        source_kf: String,
    },
    UnavailableSelectedKf {
        rig: RigFamilyKey,
        source_kf: String,
        reason: String,
    },
    InvalidSelectedCycle {
        rig: RigFamilyKey,
        source_kf: String,
        reason: String,
    },
    MissingAimTolerance(RigFamilyKey),
    InvalidAimTolerance(RigFamilyKey),
    MissingOrientationLimits(RigFamilyKey),
    InvalidOrientationLimits(RigFamilyKey),
    InvalidBaseSettings(LegacyCreatureGame),
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoadedLegacyMovementEvidence {
    pub controllers: Vec<RigControllerRaceDataContext>,
    pub issues: Vec<LegacyMovementIssue>,
    pub fidelity_receipts: Vec<RaceDataFidelityReceipt>,
}

// FO3/FNV races have no acceleration, and FO4 reads RACE fAccelerate as a time (Actor::GetNormalizedAcceleration is
// 1 / fAccelerate), so a speed-per-second value of ~200 left creatures ramping at ~3 u/s^2. These are TESRace::InitializeData's defaults.
const FO4_DEFAULT_RACE_ACCELERATE: f32 = 1.0;
const FO4_DEFAULT_RACE_ANGLE_ACCELERATE: f32 = 0.25;
const FO4_DEFAULT_RACE_ANGLE_TOLERANCE: f32 = 5.0;

fn legacy_linear_motion(max_speed: f32) -> LinearMotionEvidence {
    let seconds = max_speed / FO4_DEFAULT_RACE_ACCELERATE;
    LinearMotionEvidence { max_speed, seconds_to_full_speed: seconds, seconds_to_stop: seconds }
}

pub fn build_legacy_movement_contexts(
    catalog: &CreatureCorpusPlan,
    family_selections: &[FamilyRaceDataSelection],
    graph_selections: &[LegacyMovementGraphSelection],
    base_settings: &[LegacyMovementBaseSettings],
    motion_families: &[CreatureMotionFamilyEvidence],
    records: &[Record],
    interner: &StringInterner,
) -> LoadedLegacyMovementEvidence {
    let mut family_selection_by_rig =
        BTreeMap::<RigFamilyKey, Vec<&FamilyRaceDataSelection>>::new();
    for selection in family_selections {
        family_selection_by_rig
            .entry(selection.rig.clone())
            .or_default()
            .push(selection);
    }
    let mut graph_by_rig = BTreeMap::<RigFamilyKey, Vec<&LegacyMovementGraphSelection>>::new();
    for selection in graph_selections {
        graph_by_rig
            .entry(selection.rig.clone())
            .or_default()
            .push(selection);
    }
    let mut settings_by_game =
        BTreeMap::<LegacyCreatureGame, Vec<&LegacyMovementBaseSettings>>::new();
    for settings in base_settings {
        settings_by_game
            .entry(settings.game)
            .or_default()
            .push(settings);
    }
    let mut motion_by_rig = BTreeMap::<RigFamilyKey, Vec<&CreatureMotionFamilyEvidence>>::new();
    for family in motion_families {
        motion_by_rig
            .entry(family.rig.clone())
            .or_default()
            .push(family);
    }
    let mut records_by_key = BTreeMap::<StableFormKey, Vec<&Record>>::new();
    for record in records {
        let Some(plugin) = interner.resolve(record.form_key.plugin) else {
            continue;
        };
        records_by_key
            .entry(StableFormKey {
                plugin: plugin.to_ascii_lowercase(),
                local: record.form_key.local,
            })
            .or_default()
            .push(record);
    }
    let family_kind_by_rig = catalog
        .attack_sets
        .iter()
        .map(|attack| (attack.rig.clone(), attack.family_kind))
        .collect::<BTreeMap<_, _>>();

    let mut controllers = Vec::new();
    let mut issues = Vec::new();
    let mut fidelity_receipts = Vec::new();
    for family in &catalog.rig_families {
        let graph_candidates = graph_by_rig
            .get(&family.key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let graph = match graph_candidates {
            [] => {
                issues.push(LegacyMovementIssue::MissingGraphSelection(
                    family.key.clone(),
                ));
                continue;
            }
            [graph] => *graph,
            _ => {
                issues.push(LegacyMovementIssue::DuplicateGraphSelection(
                    family.key.clone(),
                ));
                continue;
            }
        };
        let selection_candidates = family_selection_by_rig
            .get(&family.key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let family_selection = match selection_candidates {
            [selection] => *selection,
            _ => {
                issues.push(LegacyMovementIssue::MissingFamilySelection(
                    family.key.clone(),
                ));
                continue;
            }
        };
        let source_records = records_by_key
            .get(&family_selection.source_creature)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let source_record = match source_records {
            [] => {
                issues.push(LegacyMovementIssue::MissingSourceRecord(
                    family_selection.source_creature.clone(),
                ));
                continue;
            }
            [record] => *record,
            _ => {
                issues.push(LegacyMovementIssue::DuplicateSourceRecord(
                    family_selection.source_creature.clone(),
                ));
                continue;
            }
        };
        let settings_candidates = settings_by_game
            .get(&family.key.game)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let settings = match settings_candidates {
            [] => {
                issues.push(LegacyMovementIssue::MissingBaseSettings(family.key.game));
                continue;
            }
            [settings] => *settings,
            _ => {
                issues.push(LegacyMovementIssue::DuplicateBaseSettings(
                    family.key.game,
                ));
                continue;
            }
        };
        if !settings.f_move_base_speed.is_finite()
            || settings.f_move_base_speed <= 0.0
            || !settings.locomotion_multiplier.is_finite()
            || settings.locomotion_multiplier <= 0.0
            || settings.f_move_base_speed_source.plugin.trim().is_empty()
            || settings
                .locomotion_multiplier_source
                .plugin
                .trim()
                .is_empty()
        {
            issues.push(LegacyMovementIssue::InvalidBaseSettings(family.key.game));
            continue;
        }
        let speed_multiplier = struct_u16(source_record, "ACBS", "speed_multiplier", interner);
        if speed_multiplier.is_none() {
            issues.push(LegacyMovementIssue::MissingCreatureSpeedMultiplier(
                family_selection.source_creature.clone(),
            ));
            continue;
        }
        let speed_multiplier = speed_multiplier.expect("checked above");
        if speed_multiplier == 0 && settings.oblivion_walk_min.is_none() {
            issues.push(LegacyMovementIssue::InvalidCreatureSpeedMultiplier(
                family_selection.source_creature.clone(),
            ));
            continue;
        }
        let turning_speed = scalar_f32(source_record, "TNAM", "float32_0", interner);
        if turning_speed.is_none() {
            issues.push(LegacyMovementIssue::MissingCreatureTurningSpeed(
                family_selection.source_creature.clone(),
            ));
            continue;
        }
        let turning_speed = turning_speed.expect("checked above");
        if !turning_speed.is_finite() || turning_speed < 0.0 {
            issues.push(LegacyMovementIssue::InvalidCreatureTurningSpeed(
                family_selection.source_creature.clone(),
            ));
            continue;
        }
        let motion_candidates = motion_by_rig
            .get(&family.key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let motion = match motion_candidates {
            [] => {
                issues.push(LegacyMovementIssue::MissingMotionFamily(
                    family.key.clone(),
                ));
                continue;
            }
            [motion] => *motion,
            _ => {
                issues.push(LegacyMovementIssue::DuplicateMotionFamily(
                    family.key.clone(),
                ));
                continue;
            }
        };
        let architecture = if graph.graph_template == CreatureGraphTemplate::PassiveGround
            && graph.locomotion_source_kf.is_none()
        {
            MovementArchitecture::Stationary
        } else {
            movement_architecture(graph.graph_template)
        };
        let family_kind = family_kind_by_rig
            .get(&family.key)
            .copied()
            .unwrap_or(CreatureFamilyKind::Organic);
        let controller_architecture = controller_architecture(graph.graph_template, family_kind);
        let cycle_paths = if architecture == MovementArchitecture::Stationary {
            vec![("stationary", graph.stationary_cycle_source_kf.as_deref())]
        } else {
            let mut paths = vec![("locomotion", graph.locomotion_source_kf.as_deref())];
            if graph.turn_source_kf.is_some() {
                paths.push(("turn", graph.turn_source_kf.as_deref()));
            }
            paths
        };
        let mut cycles = BTreeMap::new();
        let mut cycle_failed = false;
        for (role, source_kf) in cycle_paths {
            let Some(source_kf) = source_kf else {
                issues.push(LegacyMovementIssue::MissingSelectedKf {
                    rig: family.key.clone(),
                    role: role.to_string(),
                });
                cycle_failed = true;
                continue;
            };
            match selected_cycle(motion, source_kf) {
                Ok(cycle) => {
                    cycles.insert(role, cycle);
                }
                Err(issue) => {
                    issues.push(issue);
                    cycle_failed = true;
                }
            }
        }
        if cycle_failed {
            continue;
        }

        let (linear, angular_acceleration_seconds, max_yaw_speed) =
            if architecture == MovementArchitecture::Stationary {
                let cycle = cycles["stationary"];
                (None, cycle.duration_seconds, 0.0)
            } else {
                let locomotion = cycles["locomotion"];
                let turn = cycles.get("turn").copied();
                let root_speed = (locomotion.planar_distance > 0.0)
                    .then_some(locomotion.planar_distance / locomotion.duration_seconds);
                let walk_min = settings.oblivion_walk_min.as_ref().map_or(0.0, |(_, value)| *value);
                let controller_speed = (walk_min + (settings.f_move_base_speed - walk_min) * f32::from(speed_multiplier) / 100.0)
                    * settings.locomotion_multiplier;
                let max_speed = if graph.uses_controller_speed {
                    controller_speed
                } else {
                    root_speed.unwrap_or(controller_speed)
                };
                let yaw_speed = if turn.is_some_and(|turn| turn.yaw_degrees > 0.0) {
                    let turn = turn.expect("positive turn yaw was checked");
                    turn.yaw_degrees / turn.duration_seconds
                } else {
                    turning_speed
                };
                (
                    Some(legacy_linear_motion(max_speed)),
                    if yaw_speed > 0.0 { yaw_speed / FO4_DEFAULT_RACE_ANGLE_ACCELERATE } else { locomotion.duration_seconds },
                    yaw_speed,
                )
            };

        let aim_tolerance = if graph.aiming_capable {
            let Some(value) = graph.aim_tolerance_degrees else {
                issues.push(LegacyMovementIssue::MissingAimTolerance(
                    family.key.clone(),
                ));
                continue;
            };
            if !valid_angle(value) {
                issues.push(LegacyMovementIssue::InvalidAimTolerance(
                    family.key.clone(),
                ));
                continue;
            }
            value
        } else {
            0.0
        };
        let (pitch_limit, roll_limit) = match architecture {
            MovementArchitecture::Flying
            | MovementArchitecture::GroundedFlying
            | MovementArchitecture::Swimming
            | MovementArchitecture::GroundedSwimming => {
                let (Some(pitch), Some(roll)) = (
                    graph.orientation_pitch_degrees,
                    graph.orientation_roll_degrees,
                ) else {
                    issues.push(LegacyMovementIssue::MissingOrientationLimits(
                        family.key.clone(),
                    ));
                    continue;
                };
                if !valid_nonzero_angle(pitch) || !valid_nonzero_angle(roll) {
                    issues.push(LegacyMovementIssue::InvalidOrientationLimits(
                        family.key.clone(),
                    ));
                    continue;
                }
                (pitch, roll)
            }
            // Every vanilla FO4 race allows 90 degrees of pitch and roll; a grounded creature that carries the source
            // tilt flags needs that room.
            MovementArchitecture::Grounded | MovementArchitecture::Stationary => (90.0, 90.0),
        };
        let mobile = architecture != MovementArchitecture::Stationary;
        let movement = MovementSemantics {
            architecture,
            linear,
            angular: Some(AngularMotionEvidence {
                max_yaw_speed_degrees_per_second: max_yaw_speed,
                seconds_to_full_yaw_speed: angular_acceleration_seconds,
                tolerance_degrees: FO4_DEFAULT_RACE_ANGLE_TOLERANCE,
                aim_tolerance_degrees: aim_tolerance,
                pitch_limit_degrees: pitch_limit,
                roll_limit_degrees: roll_limit,
            }),
            pushable: mobile,
            opens_doors: family_kind == CreatureFamilyKind::HumanoidWeaponOverlay,
            allow_ragdoll_collision: mobile,
            spells_align_with_magic_node: false,
            // FNV/FO3 hold the flag per creature: apply_race_projection sets it from the actor data.
            allow_pc_dialogue: false,
            carried_flags: Vec::new(),
            carried_flags_2: legacy_race_flags_2(graph.graph_template),
            non_hostile: false,
            use_large_actor_pathing: false,
            use_subsegmented_damage: false,
        };
        controllers.push(RigControllerRaceDataContext {
            rig: family.key.clone(),
            architecture: controller_architecture,
            movement: Some(movement),
        });
        fidelity_receipts.extend([
            RaceDataFidelityReceipt::SchemaAbsentDefaulted {
                creature: family_selection.source_creature.clone(),
                field: RaceDataEvidenceField::MovementArchitecture,
                policy: "legacy_movement_v1:selected_graph_template_and_conservative_flags"
                    .to_string(),
            },
            RaceDataFidelityReceipt::SchemaAbsentDefaulted {
                creature: family_selection.source_creature.clone(),
                field: RaceDataEvidenceField::LinearMotion,
                policy: "legacy_movement_v1:measured_locomotion_cycle_accel_decel".to_string(),
            },
            RaceDataFidelityReceipt::SchemaAbsentDefaulted {
                creature: family_selection.source_creature.clone(),
                field: RaceDataEvidenceField::AngularMotion,
                policy: "legacy_movement_v1:measured_turn_cycle_zero_absent_tolerances"
                    .to_string(),
            },
        ]);
    }
    controllers.sort_by(|left, right| left.rig.cmp(&right.rig));
    issues.sort();
    issues.dedup();
    fidelity_receipts.sort();
    fidelity_receipts.dedup();
    LoadedLegacyMovementEvidence {
        controllers,
        issues,
        fidelity_receipts,
    }
}

#[derive(Clone, Copy)]
pub struct SelectedCycle {
    pub duration_seconds: f32,
    pub planar_distance: f32,
    pub yaw_degrees: f32,
}

pub fn selected_cycle(
    family: &CreatureMotionFamilyEvidence,
    source_kf: &str,
) -> Result<SelectedCycle, LegacyMovementIssue> {
    let normalized = mk_core::asset_path::to_engine_backslash_lower(source_kf);
    if !family
        .referenced_kfs
        .iter()
        .any(|path| mk_core::asset_path::to_engine_backslash_lower(path) == normalized)
    {
        return Err(LegacyMovementIssue::UnreferencedSelectedKf {
            rig: family.rig.clone(),
            role: "selected_cycle".to_string(),
            source_kf: source_kf.to_string(),
        });
    }
    let candidates = family
        .kf_evidence
        .iter()
        .filter(|evidence| mk_core::asset_path::to_engine_backslash_lower(&evidence.source_kf) == normalized)
        .collect::<Vec<_>>();
    let evidence = match candidates.as_slice() {
        [] => {
            return Err(LegacyMovementIssue::UnavailableSelectedKf {
                rig: family.rig.clone(),
                source_kf: source_kf.to_string(),
                reason: "no parsed KF evidence".to_string(),
            });
        }
        [evidence] => *evidence,
        _ => {
            return Err(LegacyMovementIssue::DuplicateSelectedKf {
                rig: family.rig.clone(),
                source_kf: source_kf.to_string(),
            });
        }
    };
    let sequence = match &evidence.sequence {
        KfParseEvidence::Parsed(sequence)
            if sequence.binding.compatibility == BindingCompatibility::Verified =>
        {
            sequence
        }
        KfParseEvidence::Parsed(_) => {
            return Err(LegacyMovementIssue::UnavailableSelectedKf {
                rig: family.rig.clone(),
                source_kf: source_kf.to_string(),
                reason: "KF binding compatibility is not verified".to_string(),
            });
        }
        KfParseEvidence::MissingAsset => {
            return Err(LegacyMovementIssue::UnavailableSelectedKf {
                rig: family.rig.clone(),
                source_kf: source_kf.to_string(),
                reason: "KF asset is missing".to_string(),
            });
        }
        KfParseEvidence::ParseFailed(reason) => {
            return Err(LegacyMovementIssue::UnavailableSelectedKf {
                rig: family.rig.clone(),
                source_kf: source_kf.to_string(),
                reason: reason.clone(),
            });
        }
    };
    let source_span = sequence.stop_time - sequence.start_time;
    if !source_span.is_finite()
        || source_span <= 0.0
        || !sequence.frequency.is_finite()
        || sequence.frequency <= 0.0
    {
        return Err(LegacyMovementIssue::InvalidSelectedCycle {
            rig: family.rig.clone(),
            source_kf: source_kf.to_string(),
            reason: "KF cycle span and frequency must be finite and positive".to_string(),
        });
    }
    let duration_seconds = (source_span / sequence.frequency) as f32;
    let (planar_distance, yaw_degrees) = match &sequence.root_motion {
        RootMotionEvidence::Planar {
            distance,
            yaw_radians,
            ..
        } => (distance.abs() as f32, yaw_radians.abs().to_degrees() as f32),
        RootMotionEvidence::None | RootMotionEvidence::Stationary { .. } => (0.0, 0.0),
        RootMotionEvidence::Unknown => {
            return Err(LegacyMovementIssue::UnavailableSelectedKf {
                rig: family.rig.clone(),
                source_kf: source_kf.to_string(),
                reason: "KF root motion is unknown".to_string(),
            });
        }
        RootMotionEvidence::Unsupported { detail, .. } => {
            return Err(LegacyMovementIssue::UnavailableSelectedKf {
                rig: family.rig.clone(),
                source_kf: source_kf.to_string(),
                reason: detail.clone(),
            });
        }
    };
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return Err(LegacyMovementIssue::InvalidSelectedCycle {
            rig: family.rig.clone(),
            source_kf: source_kf.to_string(),
            reason: "derived KF runtime duration must be finite and positive".to_string(),
        });
    }
    Ok(SelectedCycle {
        duration_seconds,
        planar_distance,
        yaw_degrees,
    })
}

fn movement_architecture(template: CreatureGraphTemplate) -> MovementArchitecture {
    match template {
        CreatureGraphTemplate::GroundMelee
        | CreatureGraphTemplate::PassiveGround
        | CreatureGraphTemplate::GroundRangedProjectile
        | CreatureGraphTemplate::GroundMeleeRanged
        | CreatureGraphTemplate::RobotContinuousAttack => MovementArchitecture::Grounded,
        CreatureGraphTemplate::Swim => MovementArchitecture::Swimming,
        CreatureGraphTemplate::GroundSwim => MovementArchitecture::GroundedSwimming,
        // Gamebryo flyers (the bloatfly) hover over the navmesh on their walk cycle; FO4's Flies is vertibird flight,
        // whose path AI left them hovering in place. FO4's own bloatfly and stingwing are Walks + Floats.
        CreatureGraphTemplate::Fly | CreatureGraphTemplate::GroundFly => MovementArchitecture::Grounded,
        CreatureGraphTemplate::StationaryTurret => MovementArchitecture::Stationary,
    }
}

/// A Gamebryo `Bip01 Head` runs its X axis up the neck, so FO4's default eye axis (head X) looked at the sky: creatures saw
/// only at close range. Both head axis bits make the eyes follow the actor's heading.
fn legacy_race_flags_2(template: CreatureGraphTemplate) -> Vec<Fo4RaceFlag2> {
    let mut flags = vec![Fo4RaceFlag2::HeadAxisBit0, Fo4RaceFlag2::HeadAxisBit1];
    if matches!(template, CreatureGraphTemplate::Fly | CreatureGraphTemplate::GroundFly) {
        flags.push(Fo4RaceFlag2::Floats);
    }
    flags
}

fn controller_architecture(
    template: CreatureGraphTemplate,
    family_kind: CreatureFamilyKind,
) -> ControllerArchitecture {
    match template {
        CreatureGraphTemplate::StationaryTurret => ControllerArchitecture::Fixed,
        CreatureGraphTemplate::GroundMelee if family_kind == CreatureFamilyKind::Organic => {
            ControllerArchitecture::Quadruped
        }
        _ => ControllerArchitecture::Standard,
    }
}

fn valid_angle(value: f32) -> bool {
    value.is_finite() && (0.0..=180.0).contains(&value)
}

fn valid_nonzero_angle(value: f32) -> bool {
    value.is_finite() && (0.0..=180.0).contains(&value) && value > 0.0
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NifEvidenceLoadIssue {
    MissingRigContext(RigFamilyKey),
    DuplicateRigContext(RigFamilyKey),
    CatalogRigUnavailable {
        rig: RigFamilyKey,
        readiness: String,
    },
    CatalogBodyUnavailable {
        body: BodyVariantKey,
        readiness: String,
    },
    InvalidAssetPath(String),
    SkeletonBounds {
        rig: RigFamilyKey,
        path: String,
        reason: String,
    },
    BodyBounds {
        body: BodyVariantKey,
        path: String,
        reason: String,
    },
    EmptyBodyPaths(BodyVariantKey),
    MissingControllerContext(RigFamilyKey),
    DuplicateControllerContext(RigFamilyKey),
    MissingControllerBound {
        rig: RigFamilyKey,
        path: String,
    },
    AmbiguousControllerBound {
        rig: RigFamilyKey,
        path: String,
        count: usize,
    },
    InvalidControllerBound {
        rig: RigFamilyKey,
        path: String,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoadedNifRaceDataEvidence {
    pub rigs: Vec<RigRaceDataEvidence>,
    pub bodies: Vec<BodyRaceDataEvidence>,
    pub controllers: Vec<ControllerRaceDataEvidence>,
    pub issues: Vec<NifEvidenceLoadIssue>,
    pub remaining_requirements: Vec<ProductionRaceDataRequirement>,
}

pub fn load_nif_race_data_evidence(
    catalog: &CreatureCorpusPlan,
    roots: super::catalog::MeshRoots<'_>,
    rig_contexts: &[RigNifMeasurementContext],
) -> LoadedNifRaceDataEvidence {
    let mut contexts = BTreeMap::<RigFamilyKey, Vec<&RigNifMeasurementContext>>::new();
    for context in rig_contexts {
        contexts
            .entry(context.rig.clone())
            .or_default()
            .push(context);
    }
    let mut remaining_requirements = production_evidence_requirements(catalog)
        .into_iter()
        .collect::<BTreeSet<_>>();
    let mut rigs = Vec::new();
    let mut bodies = Vec::new();
    let mut issues = Vec::new();

    for family in &catalog.rig_families {
        let context_candidates = contexts.get(&family.key).map(Vec::as_slice).unwrap_or(&[]);
        if context_candidates.is_empty() {
            issues.push(NifEvidenceLoadIssue::MissingRigContext(family.key.clone()));
            continue;
        }
        if context_candidates.len() != 1 {
            issues.push(NifEvidenceLoadIssue::DuplicateRigContext(
                family.key.clone(),
            ));
            continue;
        }
        if !matches!(family.readiness, AssetReadiness::Ready) {
            issues.push(NifEvidenceLoadIssue::CatalogRigUnavailable {
                rig: family.key.clone(),
                readiness: format!("{:?}", family.readiness),
            });
            continue;
        }
        let skeleton_path = family.key.skeleton_path.clone();
        let family_mesh_root = roots.game(family.key.game);
        let Some(resolved) = explicit_asset_path(&family_mesh_root, &skeleton_path) else {
            issues.push(NifEvidenceLoadIssue::InvalidAssetPath(skeleton_path));
            continue;
        };
        match aggregate_named_node_world_bounds(&resolved) {
            Ok(bounds) => {
                let context = context_candidates[0];
                rigs.push(RigRaceDataEvidence {
                    rig: family.key.clone(),
                    skeleton_bounds: Some(measured(bounds)),
                    up_axis: context.up_axis,
                    geometry_scale_to_fo4: context.geometry_scale_to_fo4,
                });
                remaining_requirements.remove(&ProductionRaceDataRequirement::RigMeasurements {
                    rig: family.key.clone(),
                    skeleton_path,
                });
            }
            Err(error) => issues.push(NifEvidenceLoadIssue::SkeletonBounds {
                rig: family.key.clone(),
                path: skeleton_path,
                reason: error.to_string(),
            }),
        }
    }

    for body in &catalog.body_variants {
        if !matches!(body.readiness, BodyReadiness::Ready) {
            issues.push(NifEvidenceLoadIssue::CatalogBodyUnavailable {
                body: body.key.clone(),
                readiness: format!("{:?}", body.readiness),
            });
            continue;
        }
        if body.key.body_paths.is_empty() {
            issues.push(NifEvidenceLoadIssue::EmptyBodyPaths(body.key.clone()));
            continue;
        }
        let mut aggregate = None;
        let mut failed = false;
        let body_mesh_root = roots.game(body.key.rig.game);
        for body_path in &body.key.body_paths {
            let Some(resolved) = explicit_asset_path(&body_mesh_root, body_path) else {
                issues.push(NifEvidenceLoadIssue::InvalidAssetPath(body_path.clone()));
                failed = true;
                continue;
            };
            if !source_vfs::is_file(&resolved) {
                continue;
            }
            // A body that is its skeleton (an Oblivion will-o'-wisp) is glow strips around particle emitters.
            let measured_bounds = if body_path.eq_ignore_ascii_case(&body.key.rig.skeleton_path) {
                aggregate_render_world_bounds_without_particles(&resolved)
            } else {
                body_render_bounds(&resolved)
            };
            match measured_bounds {
                Ok(bounds) => union_bounds(&mut aggregate, bounds),
                Err(error) if non_bounds_body_accessory(&error) => {}
                Err(error) => {
                    issues.push(NifEvidenceLoadIssue::BodyBounds {
                        body: body.key.clone(),
                        path: body_path.clone(),
                        reason: error.to_string(),
                    });
                    failed = true;
                }
            }
        }
        if !failed && let Some(bounds) = aggregate {
            bodies.push(BodyRaceDataEvidence {
                body: body.key.clone(),
                body_bounds: Some(measured(bounds)),
            });
            remaining_requirements.remove(&ProductionRaceDataRequirement::BodyMeasurements {
                body: body.key.clone(),
                body_paths: body.key.body_paths.clone(),
            });
        }
    }

    rigs.sort_by(|left, right| left.rig.cmp(&right.rig));
    bodies.sort_by(|left, right| left.body.cmp(&right.body));
    issues.sort();
    issues.dedup();
    LoadedNifRaceDataEvidence {
        rigs,
        bodies,
        controllers: Vec::new(),
        issues,
        remaining_requirements: remaining_requirements.into_iter().collect(),
    }
}

/// A body with an emitter (The Frontier's tfskull eyebot) measures its render shapes without it.
fn body_render_bounds(path: &Path) -> Result<WorldBounds, WorldBoundsError> {
    aggregate_render_world_bounds(path).or_else(|error| match error {
        WorldBoundsError::UnsupportedGeometry { ref type_name, .. } if type_name == "NiParticleSystem" =>
            aggregate_render_world_bounds_without_particles(path),
        error => Err(error),
    })
}

fn non_bounds_body_accessory(error: &WorldBoundsError) -> bool {
    match error {
        WorldBoundsError::EmptyGeometry => true,
        WorldBoundsError::UnsupportedGeometry { type_name, .. } => type_name == "NiParticleSystem",
        _ => false,
    }
}

pub fn load_nif_race_data_evidence_with_controllers(
    catalog: &CreatureCorpusPlan,
    roots: super::catalog::MeshRoots<'_>,
    rig_contexts: &[RigNifMeasurementContext],
    controller_contexts: &[RigControllerRaceDataContext],
) -> LoadedNifRaceDataEvidence {
    let mut loaded = load_nif_race_data_evidence(catalog, roots, rig_contexts);
    let mut contexts = BTreeMap::<RigFamilyKey, Vec<&RigControllerRaceDataContext>>::new();
    for context in controller_contexts {
        contexts
            .entry(context.rig.clone())
            .or_default()
            .push(context);
    }
    let mut remaining = loaded
        .remaining_requirements
        .into_iter()
        .collect::<BTreeSet<_>>();
    for family in &catalog.rig_families {
        let candidates = contexts.get(&family.key).map(Vec::as_slice).unwrap_or(&[]);
        if candidates.is_empty() {
            loaded
                .issues
                .push(NifEvidenceLoadIssue::MissingControllerContext(
                    family.key.clone(),
                ));
            continue;
        }
        if candidates.len() != 1 {
            loaded
                .issues
                .push(NifEvidenceLoadIssue::DuplicateControllerContext(
                    family.key.clone(),
                ));
            continue;
        }
        let skeleton_path = family.key.skeleton_path.clone();
        let family_mesh_root = roots.game(family.key.game);
        let Some(path) = explicit_asset_path(&family_mesh_root, &skeleton_path) else {
            loaded
                .issues
                .push(NifEvidenceLoadIssue::InvalidAssetPath(skeleton_path));
            continue;
        };
        let context = candidates[0];
        match load_bsbound_capsule(&path, &family.key, context.architecture) {
            Ok(capsule) => {
                loaded.controllers.push(ControllerRaceDataEvidence {
                    rig: family.key.clone(),
                    capsule: Some(capsule),
                    movement: context.movement.clone(),
                });
                if context.movement.is_some() {
                    remaining.remove(&ProductionRaceDataRequirement::ControllerMeasurements {
                        rig: family.key.clone(),
                        skeleton_path,
                    });
                }
            }
            Err(issue) => loaded.issues.push(issue),
        }
    }
    loaded
        .controllers
        .sort_by(|left, right| left.rig.cmp(&right.rig));
    loaded.issues.sort();
    loaded.issues.dedup();
    loaded.remaining_requirements = remaining.into_iter().collect();
    loaded
}

fn load_bsbound_capsule(
    path: &Path,
    rig: &RigFamilyKey,
    architecture: conv_rigs::race_data::ControllerArchitecture,
) -> Result<CapsuleEvidence, NifEvidenceLoadIssue> {
    let nif = NifFile::load(path.to_path_buf()).map_err(|error| {
        NifEvidenceLoadIssue::InvalidControllerBound {
            rig: rig.clone(),
            path: rig.skeleton_path.clone(),
            reason: error.to_string(),
        }
    })?;
    let bounds = nif
        .blocks
        .iter()
        .filter(|block| block.type_name == "BSBound")
        .collect::<Vec<_>>();
    if bounds.is_empty() {
        return Err(NifEvidenceLoadIssue::MissingControllerBound {
            rig: rig.clone(),
            path: rig.skeleton_path.clone(),
        });
    }
    if bounds.len() != 1 {
        return Err(NifEvidenceLoadIssue::AmbiguousControllerBound {
            rig: rig.clone(),
            path: rig.skeleton_path.clone(),
            count: bounds.len(),
        });
    }
    let dimensions = nif_vec3(bounds[0].get_field("Dimensions")).ok_or_else(|| {
        NifEvidenceLoadIssue::InvalidControllerBound {
            rig: rig.clone(),
            path: rig.skeleton_path.clone(),
            reason: "BSBound Dimensions are missing or malformed".to_string(),
        }
    })?;
    if !dimensions
        .iter()
        .all(|value| value.is_finite() && *value > 0.0)
    {
        return Err(NifEvidenceLoadIssue::InvalidControllerBound {
            rig: rig.clone(),
            path: rig.skeleton_path.clone(),
            reason: "BSBound Dimensions must be finite and positive".to_string(),
        });
    }
    let radius = dimensions[0].min(dimensions[1]).min(dimensions[2]);
    let total_height = dimensions[2] * 2.0;
    Ok(CapsuleEvidence {
        radius,
        total_height,
        architecture,
    })
}

pub(super) fn nif_vec3(value: Option<&NifValue>) -> Option<[f32; 3]> {
    match value? {
        NifValue::Vec3(value) => Some(*value),
        NifValue::Struct(fields) => Some([
            nif_number(fields.get("x"))?,
            nif_number(fields.get("y"))?,
            nif_number(fields.get("z"))?,
        ]),
        _ => None,
    }
}

fn nif_number(value: Option<&NifValue>) -> Option<f32> {
    match value? {
        NifValue::Float(value) => Some(*value as f32),
        NifValue::Int(value) => Some(*value as f32),
        NifValue::UInt(value) => Some(*value as f32),
        _ => None,
    }
}

fn explicit_asset_path(mesh_roots: &[PathBuf], relative: &str) -> Option<PathBuf> {
    let mut parts = Vec::new();
    for part in relative.split(['/', '\\']) {
        if part.is_empty() {
            continue;
        }
        if part == "." || part == ".." || part.ends_with(':') {
            return None;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return None;
    }
    let mut paths = mesh_roots.iter().map(|root| parts.iter().fold(root.clone(), |path, part| path.join(part)));
    let last = paths.next_back()?;
    Some(paths.find(|path| source_vfs::is_file(&path)).unwrap_or(last))
}

fn measured(bounds: WorldBounds) -> MeasuredBounds {
    MeasuredBounds {
        min: bounds.min,
        max: bounds.max,
    }
}

fn union_bounds(aggregate: &mut Option<WorldBounds>, next: WorldBounds) {
    match aggregate {
        Some(current) => {
            for axis in 0..3 {
                current.min[axis] = current.min[axis].min(next.min[axis]);
                current.max[axis] = current.max[axis].max(next.max[axis]);
            }
        }
        None => *aggregate = Some(next),
    }
}

pub fn production_evidence_requirements(
    catalog: &CreatureCorpusPlan,
) -> Vec<ProductionRaceDataRequirement> {
    let mut requirements = BTreeSet::new();
    for family in &catalog.rig_families {
        requirements.insert(ProductionRaceDataRequirement::RigMeasurements {
            rig: family.key.clone(),
            skeleton_path: family.key.skeleton_path.clone(),
        });
        requirements.insert(ProductionRaceDataRequirement::ControllerMeasurements {
            rig: family.key.clone(),
            skeleton_path: family.key.skeleton_path.clone(),
        });
    }
    for body in &catalog.body_variants {
        requirements.insert(ProductionRaceDataRequirement::BodyMeasurements {
            body: body.key.clone(),
            body_paths: body.key.body_paths.clone(),
        });
    }
    for record in &catalog.records {
        if matches!(record.disposition, CreatureDisposition::VisualOwner { .. }) {
            requirements.insert(ProductionRaceDataRequirement::CreatureSemantics {
                creature: record.source.clone(),
                provenance: record.provenance.game,
            });
        }
    }
    requirements.into_iter().collect()
}

pub fn build_race_data_adapter(
    catalog: &CreatureCorpusPlan,
    inputs: LegacyRaceDataEvidenceInputs<'_>,
    policy: &Fo4RaceDataScalePolicy,
) -> Result<LegacyRaceDataAdapterPlan, LegacyRaceDataAdapterError> {
    validate_policy(policy)?;
    validate_catalog(catalog)?;

    let mut records_by_source = BTreeMap::new();
    for record in &catalog.records {
        if records_by_source
            .insert(record.source.clone(), record)
            .is_some()
        {
            return Err(LegacyRaceDataAdapterError::DuplicateCatalogRecord(
                record.source.clone(),
            ));
        }
    }
    let mut bodies_by_key = BTreeMap::new();
    for body in &catalog.body_variants {
        if bodies_by_key.insert(body.key.clone(), body).is_some() {
            return Err(LegacyRaceDataAdapterError::DuplicateCatalogBody(
                body.key.clone(),
            ));
        }
    }
    let mut families_by_key = BTreeMap::new();
    for family in &catalog.rig_families {
        if families_by_key.insert(family.key.clone(), family).is_some() {
            return Err(LegacyRaceDataAdapterError::DuplicateCatalogRig(
                family.key.clone(),
            ));
        }
    }
    let mut family_kinds = BTreeMap::<RigFamilyKey, Vec<CreatureFamilyKind>>::new();
    for attack_set in &catalog.attack_sets {
        family_kinds
            .entry(attack_set.rig.clone())
            .or_default()
            .push(attack_set.family_kind);
    }
    for family in &catalog.rig_families {
        if family_kinds
            .get(&family.key)
            .is_none_or(|kinds| kinds.len() != 1)
        {
            return Err(LegacyRaceDataAdapterError::AttackSetCoverage(
                family.key.clone(),
            ));
        }
    }

    let mut selections = BTreeMap::<RigFamilyKey, Vec<&FamilyRaceDataSelection>>::new();
    for selection in inputs.selections {
        selections
            .entry(selection.rig.clone())
            .or_default()
            .push(selection);
    }
    let mut rig_evidence = BTreeMap::<RigFamilyKey, Vec<&RigRaceDataEvidence>>::new();
    for evidence in inputs.rigs {
        rig_evidence
            .entry(evidence.rig.clone())
            .or_default()
            .push(evidence);
    }
    let mut body_evidence = BTreeMap::<BodyVariantKey, Vec<&BodyRaceDataEvidence>>::new();
    for evidence in inputs.bodies {
        body_evidence
            .entry(evidence.body.clone())
            .or_default()
            .push(evidence);
    }
    let mut controller_evidence = BTreeMap::<RigFamilyKey, Vec<&ControllerRaceDataEvidence>>::new();
    for evidence in inputs.controllers {
        controller_evidence
            .entry(evidence.rig.clone())
            .or_default()
            .push(evidence);
    }
    let mut creature_evidence = BTreeMap::<StableFormKey, Vec<&CreatureRaceDataEvidence>>::new();
    for evidence in inputs.creatures {
        creature_evidence
            .entry(evidence.creature.clone())
            .or_default()
            .push(evidence);
    }

    let mut families = Vec::with_capacity(catalog.rig_families.len());
    for family in &catalog.rig_families {
        let family_kind = family_kinds[&family.key][0];
        let selection_candidates = selections
            .get(&family.key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (selection, status) = if selection_candidates.is_empty() {
            (
                None,
                FamilyRaceDataStatus::Missing {
                    fields: all_evidence_fields(),
                    issues: vec![FamilyRaceDataIssue::MissingFamilySelection],
                },
            )
        } else if selection_candidates.len() != 1 {
            (
                None,
                FamilyRaceDataStatus::Invalid {
                    fields: all_evidence_fields(),
                    issues: vec![FamilyRaceDataIssue::DuplicateFamilySelection],
                },
            )
        } else {
            let selection = (*selection_candidates[0]).clone();
            let status = build_family_status(
                family,
                &selection,
                &records_by_source,
                &bodies_by_key,
                &rig_evidence,
                &body_evidence,
                &controller_evidence,
                &creature_evidence,
                policy,
            );
            (Some(selection), status)
        };
        families.push(FamilyRaceDataEntry {
            rig: family.key.clone(),
            provenance: family.key.game,
            family_kind,
            selection,
            status,
        });
    }
    families.sort_by(|left, right| left.rig.cmp(&right.rig));

    let mut records = catalog
        .records
        .iter()
        .map(|record| RecordRaceDataEntry {
            source: record.source.clone(),
            provenance: record.provenance.clone(),
            disposition: record_disposition(record, &records_by_source),
        })
        .collect::<Vec<_>>();
    records.sort_by(|left, right| left.source.cmp(&right.source));

    let accounting = build_accounting(catalog, &families, &records)?;
    Ok(LegacyRaceDataAdapterPlan {
        families,
        records,
        accounting,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_family_status(
    family: &super::catalog::RigFamily,
    selection: &FamilyRaceDataSelection,
    records: &BTreeMap<StableFormKey, &super::catalog::RecordVariant>,
    bodies: &BTreeMap<BodyVariantKey, &super::catalog::BodyVariant>,
    rig_evidence: &BTreeMap<RigFamilyKey, Vec<&RigRaceDataEvidence>>,
    body_evidence: &BTreeMap<BodyVariantKey, Vec<&BodyRaceDataEvidence>>,
    controller_evidence: &BTreeMap<RigFamilyKey, Vec<&ControllerRaceDataEvidence>>,
    creature_evidence: &BTreeMap<StableFormKey, Vec<&CreatureRaceDataEvidence>>,
    policy: &Fo4RaceDataScalePolicy,
) -> FamilyRaceDataStatus {
    let mut invalid_fields = Vec::new();
    let mut invalid_issues = Vec::new();

    if !matches!(family.readiness, AssetReadiness::Ready) {
        invalid_fields.push(RaceDataEvidenceField::SkeletonBounds);
        invalid_issues.push(FamilyRaceDataIssue::CatalogRigUnavailable(format!(
            "{:?}",
            family.readiness
        )));
    }
    let selected_record = records.get(&selection.source_creature).copied();
    match selected_record {
        None => {
            invalid_fields.extend(creature_fields());
            invalid_issues.push(FamilyRaceDataIssue::UnknownSourceCreature(
                selection.source_creature.clone(),
            ));
        }
        Some(record) => match &record.disposition {
            CreatureDisposition::VisualOwner { rig, body } => {
                if rig != &family.key {
                    invalid_fields.extend(all_evidence_fields());
                    invalid_issues.push(FamilyRaceDataIssue::SourceCreatureRigMismatch {
                        expected: family.key.clone(),
                        actual: rig.clone(),
                    });
                }
                if body != &selection.source_body {
                    invalid_fields.push(RaceDataEvidenceField::BodyBounds);
                    invalid_issues.push(FamilyRaceDataIssue::SourceCreatureBodyMismatch {
                        expected: selection.source_body.clone(),
                        actual: body.clone(),
                    });
                }
                if record.provenance.game != family.key.game {
                    invalid_fields.extend(all_evidence_fields());
                    invalid_issues.push(FamilyRaceDataIssue::SourceGameMismatch {
                        rig_game: family.key.game,
                        creature_game: record.provenance.game,
                    });
                }
            }
            _ => {
                invalid_fields.extend(all_evidence_fields());
                invalid_issues.push(FamilyRaceDataIssue::SourceCreatureNotVisualOwner(
                    selection.source_creature.clone(),
                ));
            }
        },
    }

    match bodies.get(&selection.source_body).copied() {
        None => {
            invalid_fields.push(RaceDataEvidenceField::BodyBounds);
            invalid_issues.push(FamilyRaceDataIssue::UnknownSourceBody(
                selection.source_body.clone(),
            ));
        }
        Some(body) => {
            if body.key.rig != family.key {
                invalid_fields.push(RaceDataEvidenceField::BodyBounds);
                invalid_issues.push(FamilyRaceDataIssue::SourceCreatureBodyMismatch {
                    expected: selection.source_body.clone(),
                    actual: body.key.clone(),
                });
            }
            if !matches!(body.readiness, BodyReadiness::Ready) {
                invalid_fields.push(RaceDataEvidenceField::BodyBounds);
                invalid_issues.push(FamilyRaceDataIssue::CatalogBodyUnavailable(format!(
                    "{:?}",
                    body.readiness
                )));
            }
        }
    }

    let rig_candidates = rig_evidence
        .get(&family.key)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let body_candidates = body_evidence
        .get(&selection.source_body)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let controller_candidates = controller_evidence
        .get(&family.key)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let creature_candidates = creature_evidence
        .get(&selection.source_creature)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut missing_fields = Vec::new();
    let mut missing_issues = Vec::new();
    match rig_candidates.len() {
        0 => {
            missing_fields.extend(rig_fields());
            missing_issues.push(FamilyRaceDataIssue::MissingRigEvidence);
        }
        1 => {}
        _ => {
            invalid_fields.extend(rig_fields());
            invalid_issues.push(FamilyRaceDataIssue::DuplicateRigEvidence);
        }
    }
    match body_candidates.len() {
        0 => {
            missing_fields.push(RaceDataEvidenceField::BodyBounds);
            missing_issues.push(FamilyRaceDataIssue::MissingBodyEvidence);
        }
        1 => {}
        _ => {
            invalid_fields.push(RaceDataEvidenceField::BodyBounds);
            invalid_issues.push(FamilyRaceDataIssue::DuplicateBodyEvidence);
        }
    }
    match controller_candidates.len() {
        0 => {
            missing_fields.extend(controller_fields());
            missing_issues.push(FamilyRaceDataIssue::MissingControllerEvidence);
        }
        1 => {}
        _ => {
            invalid_fields.extend(controller_fields());
            invalid_issues.push(FamilyRaceDataIssue::DuplicateControllerEvidence);
        }
    }
    match creature_candidates.len() {
        0 => {
            missing_fields.extend(creature_fields());
            missing_issues.push(FamilyRaceDataIssue::MissingCreatureEvidence);
        }
        1 => {}
        _ => {
            invalid_fields.extend(creature_fields());
            invalid_issues.push(FamilyRaceDataIssue::DuplicateCreatureEvidence);
        }
    }

    if !invalid_issues.is_empty() {
        sort_fields(&mut invalid_fields);
        invalid_issues.sort();
        invalid_issues.dedup();
        return FamilyRaceDataStatus::Invalid {
            fields: invalid_fields,
            issues: invalid_issues,
        };
    }
    if !missing_issues.is_empty() {
        sort_fields(&mut missing_fields);
        missing_issues.sort();
        missing_issues.dedup();
        return FamilyRaceDataStatus::Missing {
            fields: missing_fields,
            issues: missing_issues,
        };
    }

    let rig = rig_candidates[0];
    let body = body_candidates[0];
    let controller = controller_candidates[0];
    let creature = creature_candidates[0];
    let evidence = SourceFamilyRaceDataEvidence {
        body_bounds: body.body_bounds.clone(),
        skeleton_bounds: rig.skeleton_bounds.clone(),
        up_axis: rig.up_axis,
        capsule: controller.capsule.clone(),
        geometry_scale_to_fo4: rig.geometry_scale_to_fo4,
        male_actor_scale: creature.male_actor_scale,
        female_actor_scale: creature.female_actor_scale,
        default_weights: creature.default_weights.clone(),
        movement: controller.movement.clone(),
        injured_health_percent: creature.injured_health_percent,
        body_biped_object: creature.body_biped_object,
        xp_value: creature.xp_value,
        flight_radius: None,
    };
    match derive_fo4_race_data(&evidence, policy) {
        Ok(derivation) if derivation.missing_evidence.is_empty() => FamilyRaceDataStatus::Ready {
            evidence,
            derivation,
        },
        Ok(derivation) => FamilyRaceDataStatus::Missing {
            fields: derivation.missing_evidence,
            issues: Vec::new(),
        },
        Err(RaceDataDerivationError::InvalidEvidence { field, reason }) => {
            FamilyRaceDataStatus::Invalid {
                fields: vec![field],
                issues: vec![FamilyRaceDataIssue::InvalidEvidence { field, reason }],
            }
        }
        Err(RaceDataDerivationError::InvalidTarget(reason)) => FamilyRaceDataStatus::Invalid {
            fields: Vec::new(),
            issues: vec![FamilyRaceDataIssue::InvalidDerivedTarget(reason)],
        },
        Err(RaceDataDerivationError::InvalidSizePolicy(reason)) => FamilyRaceDataStatus::Invalid {
            fields: Vec::new(),
            issues: vec![FamilyRaceDataIssue::InvalidDerivedTarget(reason)],
        },
    }
}

fn record_disposition(
    record: &super::catalog::RecordVariant,
    records: &BTreeMap<StableFormKey, &super::catalog::RecordVariant>,
) -> RecordRaceDataDisposition {
    match &record.disposition {
        CreatureDisposition::VisualOwner { rig, .. } => {
            RecordRaceDataDisposition::VisualOwner { rig: rig.clone() }
        }
        CreatureDisposition::Special { reason } => RecordRaceDataDisposition::Special {
            reason: reason.clone(),
        },
        CreatureDisposition::Proxy {
            terminal_visual_owners,
            readiness,
        } => {
            let mut blockers = match readiness {
                ProxyReadiness::Ready => Vec::new(),
                ProxyReadiness::Blocked(blockers) => blockers
                    .iter()
                    .cloned()
                    .map(ProxyRaceDataBlocker::Catalog)
                    .collect(),
            };
            let mut rigs = BTreeSet::new();
            for owner in terminal_visual_owners {
                match records.get(owner).map(|record| &record.disposition) {
                    None => blockers.push(ProxyRaceDataBlocker::MissingTerminalVisualOwner(
                        owner.clone(),
                    )),
                    Some(CreatureDisposition::VisualOwner { rig, .. }) => {
                        rigs.insert(rig.clone());
                    }
                    Some(_) => blockers.push(ProxyRaceDataBlocker::TerminalIsNotVisualOwner(
                        owner.clone(),
                    )),
                }
            }
            blockers.sort();
            blockers.dedup();
            if !blockers.is_empty() || rigs.is_empty() {
                if blockers.is_empty() {
                    blockers.push(ProxyRaceDataBlocker::TerminalIsNotVisualOwner(
                        record.source.clone(),
                    ));
                }
                RecordRaceDataDisposition::UnavailableProxy { blockers }
            } else if rigs.len() == 1 {
                RecordRaceDataDisposition::Proxy {
                    rig: rigs.into_iter().next().expect("one proxy family"),
                    terminal_visual_owners: terminal_visual_owners.clone(),
                }
            } else {
                RecordRaceDataDisposition::AmbiguousProxy {
                    rigs: rigs.into_iter().collect(),
                    terminal_visual_owners: terminal_visual_owners.clone(),
                }
            }
        }
    }
}

fn build_accounting(
    catalog: &CreatureCorpusPlan,
    families: &[FamilyRaceDataEntry],
    records: &[RecordRaceDataEntry],
) -> Result<RaceDataAdapterAccounting, LegacyRaceDataAdapterError> {
    let mut accounting = RaceDataAdapterAccounting {
        catalog_records: catalog.records.len(),
        record_dispositions: records.len(),
        rig_families: families.len(),
        ..RaceDataAdapterAccounting::default()
    };
    let family_status = families
        .iter()
        .map(|family| (&family.rig, &family.status))
        .collect::<BTreeMap<_, _>>();
    for family in families {
        match family.status {
            FamilyRaceDataStatus::Ready { .. } => accounting.ready_families += 1,
            FamilyRaceDataStatus::Missing { .. } => accounting.missing_families += 1,
            FamilyRaceDataStatus::Invalid { .. } => accounting.invalid_families += 1,
        }
    }
    for record in records {
        match record.provenance.game {
            LegacyCreatureGame::Fnv => accounting.fnv_records += 1,
            LegacyCreatureGame::Fo3 => accounting.fo3_records += 1,
            LegacyCreatureGame::Oblivion => accounting.oblivion_records += 1,
        }
        let family = match &record.disposition {
            RecordRaceDataDisposition::VisualOwner { rig } => {
                accounting.visual_owner_records += 1;
                Some(rig)
            }
            RecordRaceDataDisposition::Proxy { rig, .. } => {
                accounting.proxy_records += 1;
                Some(rig)
            }
            RecordRaceDataDisposition::AmbiguousProxy { .. } => {
                accounting.proxy_records += 1;
                accounting.ambiguous_proxy_records += 1;
                None
            }
            RecordRaceDataDisposition::UnavailableProxy { .. } => {
                accounting.proxy_records += 1;
                accounting.unavailable_proxy_records += 1;
                None
            }
            RecordRaceDataDisposition::Special { .. } => {
                accounting.special_records += 1;
                None
            }
        };
        if let Some(status) = family.and_then(|rig| family_status.get(rig).copied()) {
            match status {
                FamilyRaceDataStatus::Ready { .. } => accounting.records_with_ready_family += 1,
                FamilyRaceDataStatus::Missing { .. } => accounting.records_with_missing_family += 1,
                FamilyRaceDataStatus::Invalid { .. } => accounting.records_with_invalid_family += 1,
            }
        }
    }

    if accounting.record_dispositions != accounting.catalog_records {
        return Err(LegacyRaceDataAdapterError::AdapterAccounting(
            "record dispositions do not cover the catalog".to_string(),
        ));
    }
    if accounting.fnv_records + accounting.fo3_records + accounting.oblivion_records != accounting.catalog_records {
        return Err(LegacyRaceDataAdapterError::AdapterAccounting(
            "source provenance does not cover the catalog".to_string(),
        ));
    }
    if accounting.visual_owner_records + accounting.proxy_records + accounting.special_records
        != accounting.catalog_records
    {
        return Err(LegacyRaceDataAdapterError::AdapterAccounting(
            "record disposition classes do not cover the catalog".to_string(),
        ));
    }
    if accounting.ready_families + accounting.missing_families + accounting.invalid_families
        != accounting.rig_families
    {
        return Err(LegacyRaceDataAdapterError::AdapterAccounting(
            "family statuses do not cover every rig".to_string(),
        ));
    }
    Ok(accounting)
}

fn validate_catalog(catalog: &CreatureCorpusPlan) -> Result<(), LegacyRaceDataAdapterError> {
    if catalog.records.len() != catalog.accounting.winning_creatures
        || catalog.records.len() != catalog.accounting.dispositions
    {
        return Err(LegacyRaceDataAdapterError::CatalogAccounting(
            "winning CREA and disposition counts differ".to_string(),
        ));
    }
    if catalog.rig_families.len() != catalog.accounting.rig_families
        || catalog.body_variants.len() != catalog.accounting.body_variants
        || catalog.attack_sets.len() != catalog.accounting.attack_sets
    {
        return Err(LegacyRaceDataAdapterError::CatalogAccounting(
            "family, body, or attack-set counts differ".to_string(),
        ));
    }
    Ok(())
}

fn validate_policy(policy: &Fo4RaceDataScalePolicy) -> Result<(), LegacyRaceDataAdapterError> {
    let values = [
        policy.small_max_stature,
        policy.medium_max_stature,
        policy.large_max_stature,
    ];
    if !values.iter().all(|value| value.is_finite() && *value > 0.0) {
        return Err(LegacyRaceDataAdapterError::InvalidSizePolicy(
            "thresholds must be finite and positive".to_string(),
        ));
    }
    if !(values[0] < values[1] && values[1] < values[2]) {
        return Err(LegacyRaceDataAdapterError::InvalidSizePolicy(
            "thresholds must be strictly increasing".to_string(),
        ));
    }
    Ok(())
}

fn all_evidence_fields() -> Vec<RaceDataEvidenceField> {
    vec![
        RaceDataEvidenceField::BodyBounds,
        RaceDataEvidenceField::SkeletonBounds,
        RaceDataEvidenceField::ControllerCapsule,
        RaceDataEvidenceField::GeometryScaleToFo4,
        RaceDataEvidenceField::MaleActorScale,
        RaceDataEvidenceField::FemaleActorScale,
        RaceDataEvidenceField::DefaultWeights,
        RaceDataEvidenceField::MovementArchitecture,
        RaceDataEvidenceField::LinearMotion,
        RaceDataEvidenceField::AngularMotion,
        RaceDataEvidenceField::InjuredHealthPercent,
        RaceDataEvidenceField::BodyBipedObject,
        RaceDataEvidenceField::XpValue,
    ]
}

fn rig_fields() -> Vec<RaceDataEvidenceField> {
    vec![
        RaceDataEvidenceField::SkeletonBounds,
        RaceDataEvidenceField::GeometryScaleToFo4,
    ]
}

fn controller_fields() -> Vec<RaceDataEvidenceField> {
    vec![
        RaceDataEvidenceField::ControllerCapsule,
        RaceDataEvidenceField::MovementArchitecture,
        RaceDataEvidenceField::LinearMotion,
        RaceDataEvidenceField::AngularMotion,
    ]
}

fn creature_fields() -> Vec<RaceDataEvidenceField> {
    vec![
        RaceDataEvidenceField::MaleActorScale,
        RaceDataEvidenceField::FemaleActorScale,
        RaceDataEvidenceField::DefaultWeights,
        RaceDataEvidenceField::InjuredHealthPercent,
        RaceDataEvidenceField::BodyBipedObject,
        RaceDataEvidenceField::XpValue,
    ]
}

fn sort_fields(fields: &mut Vec<RaceDataEvidenceField>) {
    fields.sort();
    fields.dedup();
}

impl std::fmt::Display for LegacyMovementIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for LegacyMovementIssue {}

#[cfg(test)]
mod legacy_movement_rate_tests {
    use super::*;

    #[test]
    fn a_player_levelled_creature_pays_for_its_lowest_level_not_the_multiplier() {
        use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
        use conv_legacy_model::record::FieldEntry;
        let interner = StringInterner::new();
        let creature = |flags: u32, level: u16, decoded: bool| {
            let acbs = if decoded {
                FieldValue::Struct([("flags", u64::from(flags)), ("level", u64::from(level)), ("calc_min", 14), ("calc_max", 18)]
                    .into_iter().map(|(name, value)| (interner.intern(name), FieldValue::Uint(value))).collect())
            } else {
                let mut bytes = [0_u8; 24];
                bytes[..4].copy_from_slice(&flags.to_le_bytes());
                bytes[8..10].copy_from_slice(&level.to_le_bytes());
                bytes[10..12].copy_from_slice(&14_u16.to_le_bytes());
                bytes[12..14].copy_from_slice(&18_u16.to_le_bytes());
                FieldValue::Bytes(bytes.as_slice().into())
            };
            let mut record = Record::new(SigCode(*b"CREA"), FormKey { local: 0x0E849E, plugin: interner.intern("FalloutNV.esm") });
            record.fields.push(FieldEntry { sig: SubrecordSig(*b"ACBS"), value: acbs });
            (xp_level(&record, &interner), player_level_range(&record, &interner))
        };
        for decoded in [false, true] {
            assert_eq!(creature(0x0010_0080, 1000, decoded), (Some(14), Some((14, 18))));
            assert_eq!(creature(0x0010_0000, 9, decoded), (Some(9), None));
        }
    }

    #[test]
    fn a_body_with_a_particle_emitter_measures_its_mesh() {
        use nif_core_native::model::{NifFile, NifValue};
        let vertex = |position: [f32; 3]| NifValue::Struct([
            ("Vertex", NifValue::Vec3(position)),
            ("Bitangent X", NifValue::Float(0.0)),
            ("UV", NifValue::Struct([("u", NifValue::Float(0.0)), ("v", NifValue::Float(0.0))].into_iter().map(|(k, v)| (k.to_string(), v)).collect())),
            ("Normal", NifValue::Vec3([0.0, 0.0, 1.0])),
            ("Bitangent Y", NifValue::Float(1.0)),
            ("Tangent", NifValue::Vec3([1.0, 0.0, 0.0])),
            ("Bitangent Z", NifValue::Float(0.0)),
        ].into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let mut nif = NifFile::new("fo4");
        let shape = nif.add_block("BSTriShape", Some([
            ("Vertex Desc", NifValue::Int(193_514_046_685_700)),
            ("Num Vertices", NifValue::UInt(2)),
            ("Num Triangles", NifValue::UInt(0)),
            ("Data Size", NifValue::UInt(0)),
            ("Vertex Data", NifValue::Array(vec![vertex([0.0, 0.0, 0.0]), vertex([3.0, 4.0, 5.0])])),
        ].into_iter().map(|(k, v)| (k.to_string(), v)).collect()));
        nif.blocks[0].set_field("Num Children", NifValue::UInt(1));
        nif.blocks[0].set_field("Children", NifValue::Array(vec![NifValue::Ref(shape as i32)]));
        let temp = tempfile::tempdir().unwrap();
        let fixture = temp.path().join("body.nif");
        nif.save(Some(fixture.clone())).unwrap();
        let mesh = aggregate_render_world_bounds(&fixture).unwrap();
        assert_eq!((mesh.min, mesh.max), ([0.0, 0.0, 0.0], [3.0, 4.0, 5.0]));
        let emitter = nif.add_block("NiParticleSystem", None);
        let Some(NifValue::Array(mut children)) = nif.blocks[0].get_field("Children").cloned() else { panic!("root has no children") };
        children.push(NifValue::Ref(emitter as i32));
        nif.blocks[0].set_field("Num Children", NifValue::UInt(children.len() as u64));
        nif.blocks[0].set_field("Children", NifValue::Array(children));
        let body = temp.path().join("tfskull.nif");
        nif.save(Some(body.clone())).unwrap();
        let plain = aggregate_render_world_bounds(&body); assert!(matches!(plain, Err(WorldBoundsError::UnsupportedGeometry { ref type_name, .. }) if type_name == "NiParticleSystem"), "{plain:?}");
        assert_eq!(body_render_bounds(&body).unwrap(), mesh);
    }

    #[test]
    fn legacy_flyers_walk_and_float_with_eyes_on_the_heading() {
        for template in [CreatureGraphTemplate::Fly, CreatureGraphTemplate::GroundFly] {
            assert_eq!(movement_architecture(template), MovementArchitecture::Grounded);
            assert_eq!(legacy_race_flags_2(template), [Fo4RaceFlag2::HeadAxisBit0, Fo4RaceFlag2::HeadAxisBit1, Fo4RaceFlag2::Floats]);
        }
        assert_eq!(legacy_race_flags_2(CreatureGraphTemplate::GroundMelee), [Fo4RaceFlag2::HeadAxisBit0, Fo4RaceFlag2::HeadAxisBit1]);
        let bits = legacy_race_flags_2(CreatureGraphTemplate::Fly).iter().fold(0, |bits, flag| bits | flag.bit());
        assert_eq!((bits >> 5) & 3, 3, "Actor::GetEyeAngles falls back to the actor's heading");
        assert_eq!(bits & 4, 4, "BloatflyRace/StingwingRace Floats");
        {
            for max_speed in [42.71_f32, 338.69, 1386.0] {
                let motion = legacy_linear_motion(max_speed);
                let race_rate = motion.max_speed / motion.seconds_to_full_speed;
                assert!((0.1..=2.0).contains(&race_rate), "{max_speed}: {race_rate}");
                assert_eq!(race_rate, FO4_DEFAULT_RACE_ACCELERATE);
                assert_eq!(motion.max_speed / motion.seconds_to_stop, FO4_DEFAULT_RACE_ACCELERATE);
            }
        }
    }
}
