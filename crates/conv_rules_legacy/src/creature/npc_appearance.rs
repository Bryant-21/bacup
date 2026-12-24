//! The appearance evidence of an ancillary FNV/FO3 `NPC_` (its traits template chain, race, eyes, hair, head parts and FaceGen
//! arrays), on decoded raw records. The decoder may lay `ACBS`/`HCLR`/`FG*` out as structs with the same bytes, so a byte
//! field here is any entry that is not a string or a FormID.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};

use conv_rigs::{CreatureAncillaryNpcRequestId, SourceCreatureIdentity, TargetFormKey};
use conv_translate::driver::Cand;
use conv_translate::world::World;

use super::appearance::{decode_legacy_eye, decode_legacy_hair, LegacyEyeSourceEvidence, LegacyHairSourceEvidence};
use crate::translate::creatures::catalog::{LegacyCreatureGame, StableFormKey};
use crate::translate::creatures::dependencies::FnvFo3CreatureDependencyRegistry;
use crate::translate::fields::{view, Entry, V};

const LEGACY_NPC_ACBS_SIZE: usize = 24;
const LEGACY_NPC_ACBS_FLAGS_OFFSET: usize = 0;
const LEGACY_NPC_ACBS_TEMPLATE_FLAGS_OFFSET: usize = 22;
const LEGACY_NPC_ACBS_FEMALE: u32 = 0x0000_0001;
const LEGACY_NPC_TEMPLATE_USE_TRAITS: u16 = 0x0001;

pub type LegacyRecords<'a> = BTreeMap<(LegacyCreatureGame, StableFormKey), &'a Cand>;

/// (source NPC, reserved target NPC), by plugin name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyAncillaryNpcReservation {
    pub source: StableFormKey,
    pub target: TargetFormKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyNpcSex {
    Male,
    Female,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyNpcAppearanceTemplateHop {
    pub source: StableFormKey,
    pub template: StableFormKey,
    pub template_flags: u16,
    pub inherits_traits: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyNpcAppearancePart<T> {
    pub source: StableFormKey,
    pub evidence: T,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyNpcAppearanceEvidence {
    pub source: StableFormKey,
    pub effective_traits_source: StableFormKey,
    pub template_hops: Vec<LegacyNpcAppearanceTemplateHop>,
    pub sex: LegacyNpcSex,
    pub race: StableFormKey,
    pub eye: Option<LegacyNpcAppearancePart<LegacyEyeSourceEvidence>>,
    pub hair: Option<LegacyNpcAppearancePart<LegacyHairSourceEvidence>>,
    pub head_parts: Vec<StableFormKey>,
    pub hair_color: [u8; 4],
    pub face_symmetry: Vec<u8>,
    pub face_geometry: Vec<u8>,
    pub face_texture: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyNpcAppearanceEvidenceError {
    pub source: StableFormKey,
    pub reason_code: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyAncillaryNpcAppearancePreparation {
    pub game: LegacyCreatureGame,
    pub source: StableFormKey,
    pub target_npc: TargetFormKey,
    pub evidence: Result<LegacyNpcAppearanceEvidence, LegacyNpcAppearanceEvidenceError>,
}

pub fn build_legacy_ancillary_npc_appearance_preparations(world: &World, reservations: &[LegacyAncillaryNpcReservation], records: &LegacyRecords<'_>) -> Result<Vec<LegacyAncillaryNpcAppearancePreparation>, ConversionError> {
    let mut previous_source = None::<&StableFormKey>;
    let mut preparations = Vec::with_capacity(reservations.len());
    for reservation in reservations {
        let source = &reservation.source;
        if previous_source.is_some_and(|previous| (previous.plugin.to_ascii_lowercase(), previous.local) >= (source.plugin.to_ascii_lowercase(), source.local)) {
            return Err(ConversionError::InvalidData("legacy ancillary NPC reservations are not canonical and unique".to_string()));
        }
        previous_source = Some(source);
        let games = [LegacyCreatureGame::Fnv, LegacyCreatureGame::Fo3]
            .into_iter()
            .filter(|game| records.get(&(*game, source.clone())).is_some_and(|c| c.rec.sig == *b"NPC_"))
            .collect::<Vec<_>>();
        let [game] = games.as_slice() else {
            return Err(ConversionError::InvalidData(format!("legacy ancillary NPC reservation source must resolve to exactly one game: {source} matches={}", games.len())));
        };
        preparations.push(LegacyAncillaryNpcAppearancePreparation {
            game: *game,
            source: source.clone(),
            target_npc: reservation.target.clone(),
            evidence: build_legacy_npc_appearance_evidence(world, *game, source, records),
        });
    }
    Ok(preparations)
}

pub fn build_legacy_ancillary_npc_candidate_requests(registry: &FnvFo3CreatureDependencyRegistry) -> Result<Vec<CreatureAncillaryNpcRequestId>, ConversionError> {
    let records = registry.records.iter().map(|record| (record.source.clone(), record)).collect::<BTreeMap<_, _>>();
    let mut requests = Vec::new();
    for candidate in &registry.candidates {
        let candidate_identity = source_identity(candidate.provenance.game, &candidate.source);
        for dependency in &candidate.closure_form_keys {
            let record = records.get(dependency).ok_or_else(|| ConversionError::InvalidData(format!("candidate {} closure record {dependency} is absent from the dependency registry", candidate.source)))?;
            if record.signature == "NPC_" {
                requests.push(CreatureAncillaryNpcRequestId { candidate: candidate_identity.clone(), ancillary_npc: source_identity(record.provenance.game, &record.source) });
            }
        }
    }
    requests.sort();
    requests.dedup();
    Ok(requests)
}

fn source_identity(game: LegacyCreatureGame, source: &StableFormKey) -> SourceCreatureIdentity {
    SourceCreatureIdentity {
        namespace: match game {
            LegacyCreatureGame::Fnv => "fnv",
            LegacyCreatureGame::Fo3 => "fo3",
            LegacyCreatureGame::Oblivion => "oblivion",
        }
        .to_string(),
        plugin: source.plugin.clone(),
        local_form_id: source.local,
    }
}

pub fn build_legacy_npc_appearance_evidence(world: &World, game: LegacyCreatureGame, source: &StableFormKey, records: &LegacyRecords<'_>) -> Result<LegacyNpcAppearanceEvidence, LegacyNpcAppearanceEvidenceError> {
    let mut current = source.clone();
    let mut visited = BTreeSet::new();
    let mut template_hops = Vec::new();
    let mut traits_from_leveled_list = false;
    loop {
        if !visited.insert(current.clone()) {
            return appearance_error(source, "legacy_npc_appearance_template_cycle");
        }
        let es = view(npc_record(game, &current, source, records)?);
        let acbs = exact_bytes(&es, b"ACBS", LEGACY_NPC_ACBS_SIZE, source)?;
        let template_flags = u16::from_le_bytes(acbs[LEGACY_NPC_ACBS_TEMPLATE_FLAGS_OFFSET..LEGACY_NPC_ACBS_TEMPLATE_FLAGS_OFFSET + 2].try_into().unwrap());
        let Some(template) = optional_form_key(world, &es, b"TPLT", source)? else {
            break;
        };
        let inherits_traits = template_flags & LEGACY_NPC_TEMPLATE_USE_TRAITS != 0;
        template_hops.push(LegacyNpcAppearanceTemplateHop { source: current.clone(), template: template.clone(), template_flags, inherits_traits });
        // A leveled template picks its traits per spawn, so the record's own RNAM is the only fixed race.
        traits_from_leveled_list = inherits_traits && records.get(&(game, template.clone())).is_some_and(|c| c.rec.sig == *b"LVLN");
        if !inherits_traits || traits_from_leveled_list {
            break;
        }
        current = template;
    }

    let effective_traits_source = current;
    let es = view(npc_record(game, &effective_traits_source, source, records)?);
    let acbs = exact_bytes(&es, b"ACBS", LEGACY_NPC_ACBS_SIZE, source)?;
    let flags = u32::from_le_bytes(acbs[LEGACY_NPC_ACBS_FLAGS_OFFSET..LEGACY_NPC_ACBS_FLAGS_OFFSET + 4].try_into().unwrap());
    let race = optional_form_key(world, &es, b"RNAM", source)?.ok_or_else(|| LegacyNpcAppearanceEvidenceError { source: source.clone(), reason_code: "legacy_npc_appearance_RNAM_missing".to_string() })?;
    let eye = appearance_part(game, optional_form_key(world, &es, b"ENAM", source)?, source, records, |c| decode_legacy_eye(&c.rec.sig, &view(c)).map_err(|_| ()))?;
    let hair = appearance_part(game, optional_form_key(world, &es, b"HNAM", source)?, source, records, |c| decode_legacy_hair(&c.rec.sig, &view(c)).map_err(|_| ()))?;
    // Vanilla list wrappers (LvlScavengerMale) author no FaceGen: the selected list member supplies it.
    let face = |sig: &[u8; 4], width| {
        if traits_from_leveled_list && !es.iter().any(|e| e.sig == *sig) { Ok(Vec::new()) } else { exact_bytes(&es, sig, width, source) }
    };
    Ok(LegacyNpcAppearanceEvidence {
        source: source.clone(),
        effective_traits_source,
        template_hops,
        sex: if flags & LEGACY_NPC_ACBS_FEMALE != 0 { LegacyNpcSex::Female } else { LegacyNpcSex::Male },
        race,
        eye,
        hair,
        head_parts: form_keys(world, &es, b"PNAM", source)?,
        hair_color: exact_bytes(&es, b"HCLR", 4, source)?.try_into().unwrap(),
        face_symmetry: face(b"FGGS", 200)?,
        face_geometry: face(b"FGGA", 120)?,
        face_texture: face(b"FGTS", 200)?,
    })
}

fn npc_record<'a>(game: LegacyCreatureGame, key: &StableFormKey, source: &StableFormKey, records: &LegacyRecords<'a>) -> Result<&'a Cand, LegacyNpcAppearanceEvidenceError> {
    let Some(c) = records.get(&(game, key.clone())).copied() else {
        return appearance_error(source, "legacy_npc_appearance_source_record_missing");
    };
    if c.rec.sig != *b"NPC_" {
        return appearance_error(source, "legacy_npc_appearance_source_signature_mismatch");
    }
    Ok(c)
}

fn appearance_part<T>(game: LegacyCreatureGame, key: Option<StableFormKey>, owner: &StableFormKey, records: &LegacyRecords<'_>, decode: impl FnOnce(&Cand) -> Result<T, ()>) -> Result<Option<LegacyNpcAppearancePart<T>>, LegacyNpcAppearanceEvidenceError> {
    let Some(key) = key else {
        return Ok(None);
    };
    let Some(c) = records.get(&(game, key.clone())).copied() else {
        return appearance_error(owner, "legacy_npc_appearance_part_source_missing");
    };
    let evidence = decode(c).map_err(|()| LegacyNpcAppearanceEvidenceError { source: owner.clone(), reason_code: "legacy_npc_appearance_part_shape_unverified".to_string() })?;
    Ok(Some(LegacyNpcAppearancePart { source: key, evidence }))
}

fn optional_form_key(world: &World, es: &[Entry], sig: &[u8; 4], source: &StableFormKey) -> Result<Option<StableFormKey>, LegacyNpcAppearanceEvidenceError> {
    match form_keys(world, es, sig, source)?.as_slice() {
        [] => Ok(None),
        [value] => Ok(Some(value.clone())),
        _ => appearance_error(source, "legacy_npc_appearance_field_multiplicity_unverified"),
    }
}

fn form_keys(world: &World, es: &[Entry], sig: &[u8; 4], source: &StableFormKey) -> Result<Vec<StableFormKey>, LegacyNpcAppearanceEvidenceError> {
    es.iter()
        .filter(|e| e.sig == *sig)
        .map(|e| match e.fk_key() {
            Some(key) => Ok(StableFormKey::of(world, key)),
            None => appearance_error(source, "legacy_npc_appearance_form_key_shape_unverified"),
        })
        .collect()
}

fn exact_bytes(es: &[Entry], sig: &[u8; 4], width: usize, source: &StableFormKey) -> Result<Vec<u8>, LegacyNpcAppearanceEvidenceError> {
    let values = es.iter().filter(|e| e.sig == *sig).collect::<Vec<_>>();
    let [e] = values.as_slice() else {
        return appearance_error(source, "legacy_npc_appearance_field_multiplicity_unverified");
    };
    if matches!(e.v(), V::Str(_) | V::Fk(_)) || e.text().is_some() {
        return appearance_error(source, "legacy_npc_appearance_byte_field_shape_unverified");
    }
    if e.data.len() != width {
        return appearance_error(source, "legacy_npc_appearance_byte_field_width_unverified");
    }
    Ok(e.data.clone())
}

fn appearance_error<T>(source: &StableFormKey, reason_code: &str) -> Result<T, LegacyNpcAppearanceEvidenceError> {
    Err(LegacyNpcAppearanceEvidenceError { source: source.clone(), reason_code: reason_code.to_string() })
}

#[cfg(test)]
#[path = "npc_appearance_tests.rs"]
mod tests;
