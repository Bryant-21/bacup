use conv_core::error::ConversionError;
use super::*;
use conv_rigs::{CreatureNpcActorData, CreatureNpcFaction, Fo4RaceFlag};
use crate::translate::oblivion::actors::{fo4_aggression, fo4_confidence, fo4_morality};

/// FO3/FNV `CREA.ACBS` permissions FO4 keeps on the RACE; Oblivion never sets these bits.
const SOURCE_RACE_FLAGS: [(u32, Fo4RaceFlag); 5] = [
    (1 << 21, Fo4RaceFlag::AllowPcDialogue),
    (1 << 24, Fo4RaceFlag::TiltFrontBack),
    (1 << 25, Fo4RaceFlag::TiltLeftRight),
    (1 << 26, Fo4RaceFlag::NoKnockdowns),
    (1 << 28, Fo4RaceFlag::AllowPickpocket),
];
pub(super) const SOURCE_CANT_OPEN_DOORS: u32 = 1 << 22;

/// A base-game faction of a user mod (or a FO3 faction on FNV.esm) is retargeted: the mapper seed carries it.
fn is_runtime_faction(resolution: &DependencyReferenceResolution) -> bool {
    matches!(resolution, DependencyReferenceResolution::Followed { signature } if signature == "FACT")
        || matches!(resolution, DependencyReferenceResolution::TargetIntrinsic { signature, .. } if signature == "retargeted")
}

pub fn prepare_candidate_actor_data(
    profile: &LegacyTemplateProfile,
    records: &BTreeMap<StableFormKey, &Record>,
    dependencies: &BTreeMap<StableFormKey, &RuntimeDependencyRecordReceipt>,
    mapper: &MapperState,
    interner: &StringInterner,
) -> Result<CreatureNpcActorData, ConversionError> {
    let owner = |key: &StableFormKey| stable_map_entry(records, key)
        .map(|(_, record)| *record)
        .ok_or_else(|| ConversionError::InvalidData(format!("actor category owner {key} is unavailable")));
    let root = owner(&profile.root)?;
    let traits = owner(&profile.owners[0])?;
    let factions = owner(&profile.owners[2])?;
    let ai = owner(&profile.owners[4])?;
    let packages = owner(&profile.owners[5])?;
    let (_, faction_dependencies) = stable_map_entry(dependencies, &profile.owners[2])
        .ok_or_else(|| ConversionError::InvalidData(format!("faction owner {} has no dependency receipt", profile.owners[2])))?;
    let factions = factions.fields.iter().filter(|field| field.sig.as_str() == "SNAM")
        .enumerate().map(|(index, field)| {
            let references = faction_dependencies.references.iter().filter(|reference|
                reference.source_locators.iter().any(|locator| locator_index(locator, "SNAM[") == Some(index)))
                .collect::<Vec<_>>();
            let [reference] = references.as_slice() else {
                return Err(ConversionError::InvalidData(format!("SNAM[{index}] has {} resolved faction references", references.len())));
            };
            if !is_runtime_faction(&reference.resolution) {
                return Err(ConversionError::InvalidData(format!("SNAM[{index}] faction {} is not runtime-followed", reference.target)));
            }
            let rank = match &field.value {
                FieldValue::Bytes(bytes) if bytes.len() == 8 => Some(i8::from_le_bytes([bytes[4]])),
                FieldValue::Struct(fields) => fields.iter().find(|(name, _)|
                    matches!(interner.resolve(*name), Some("rank" | "faction_rank" | "factions_rank")))
                    .and_then(|(_, value)| integer_value(value)).and_then(|value| i8::try_from(value).ok()),
                _ => None,
            }.ok_or_else(|| ConversionError::InvalidData(format!("SNAM[{index}].rank is undecodable")))?;
            Ok(CreatureNpcFaction {
                faction: mapped_target_reference(&reference.target, "FACT", mapper, interner)?,
                rank,
            })
        }).collect::<Result<Vec<_>, ConversionError>>()?;
    let packages = packages.fields.iter().filter(|field| field.sig.as_str() == "PKID")
        .map(|field| {
            let keys = form_keys_in_value(&field.value);
            let [key] = keys.as_slice() else { return Err(ConversionError::InvalidData("CREA.PKID is not one decoded FormKey".to_string())); };
            let plugin = interner.resolve(key.plugin).ok_or(ConversionError::InvalidData("PKID plugin symbol is unresolved".into()))?;
            mapped_target_reference(&StableFormKey { local: key.local, plugin: plugin.to_string() }, "PACK", mapper, interner)
        }).collect::<Result<Vec<_>, ConversionError>>()?;
    let optional_reference = |signature, target_signature| exact_optional_record_form_key(traits, signature, interner)?
        .map(|source| mapped_target_reference(&source, target_signature, mapper, interner)).transpose();
    Ok(CreatureNpcActorData {
        flags: conv_legacy_model::target_normalize::legacy_creature_target_actor_flags(profile.actor_flags),
        race_flags: SOURCE_RACE_FLAGS.iter().filter(|(bit, _)| profile.actor_flags & bit != 0).map(|(_, flag)| *flag).collect(),
        opens_doors: None,
        player_level_range: None,
        disposition_base: source_disposition(root, interner)?,
        factions,
        ai_data: source_ai_data(ai, interner)?,
        packages,
        combat_style: optional_reference("ZNAM", "CSTY")?,
        voice_type: optional_reference("VTCK", "VTYP")?,
        script: None,
        keywords: Vec::new(),
    })
}

/// The FO3/FNV creature type's ActorType keyword (`CREA` DATA type; the Stats template owner holds DATA), which
/// GetIsCreatureType conditions lower to.
pub(super) fn creature_type_keywords(stats: &Record, interner: &StringInterner) -> Vec<CreatureTargetRecordReference> {
    let creature_type = stats.fields.iter().find(|field| field.sig.as_str() == "DATA").and_then(|field| match &field.value {
        FieldValue::Bytes(bytes) => bytes.first().map(|&kind| u32::from(kind)),
        FieldValue::Struct(fields) => fields.iter().find(|(name, _)| interner.resolve(*name) == Some("type"))
            .and_then(|(_, value)| integer_value(value)).and_then(|kind| u32::try_from(kind).ok()),
        _ => None,
    });
    creature_type.and_then(conv_fnv_scripting::fnv_conditions::creature_type_keyword)
        .map(|local| CreatureTargetRecordReference::new("KYWD", TargetFormKey::new(local, "Fallout4.esm")))
        .into_iter().collect()
}

fn source_disposition(record: &Record, interner: &StringInterner) -> Result<i16, ConversionError> {
    let acbs = record.fields.iter().find(|field| field.sig.as_str() == "ACBS")
        .ok_or(ConversionError::InvalidData("CREA.ACBS is absent".into()))?;
    match &acbs.value {
        FieldValue::Bytes(bytes) if bytes.len() == 16 => Ok(0),
        FieldValue::Bytes(bytes) if bytes.len() == 24 => Ok(i16::from_le_bytes([bytes[20], bytes[21]])),
        FieldValue::Struct(fields) => fields.iter()
            .find(|(name, _)| interner.resolve(*name) == Some("disposition_base"))
            .and_then(|(_, value)| integer_value(value)).and_then(|value| i16::try_from(value).ok())
            .ok_or_else(|| ConversionError::InvalidData("CREA.ACBS.disposition_base is undecodable".to_string())),
        _ => Err(ConversionError::InvalidData("CREA.ACBS.disposition_base is undecodable".to_string())),
    }
}

fn source_ai_data(record: &Record, interner: &StringInterner) -> Result<Option<[u8;24]>, ConversionError> {
    let Some(field) = record.fields.iter().find(|field| field.sig.as_str() == "AIDT") else { return Ok(None); };
    let raw = match &field.value {
        FieldValue::Bytes(bytes) if bytes.len() == 12 => {
            let mut target = [0; 24];
            target[0] = fo4_aggression(bytes[0]);
            target[1] = fo4_confidence(bytes[1]);
            target[2] = bytes[2];
            target[3] = fo4_morality(bytes[3]);
            return Ok(Some(target));
        }
        FieldValue::Bytes(bytes) if bytes.len() == 20 => <[u8;20]>::try_from(bytes.as_slice()).expect("checked source AIDT size"),
        FieldValue::Struct(fields) => {
            let integer = |member| fields.iter().find(|(name, _)| interner.resolve(*name) == Some(member))
                .and_then(|(_, value)| integer_value(value)).ok_or_else(|| ConversionError::InvalidData(format!("CREA.AIDT.{member} is undecodable")));
            let mut bytes = [0_u8;20];
            for (offset, member) in [(0,"aggression"),(1,"confidence"),(2,"energy_level"),(15,"aggro_radius_behavior")] {
                bytes[offset] = u8::try_from(integer(member)?).map_err(|_| ConversionError::InvalidData(format!("CREA.AIDT.{member} is outside byte range")))?;
            }
            bytes[14] = i8::try_from(integer("assistance")?).map_err(|_| ConversionError::InvalidData("CREA.AIDT.assistance is outside signed byte range".into()))? as u8;
            bytes[16..20].copy_from_slice(&i32::try_from(integer("aggro_radius")?)
                .map_err(|_| ConversionError::InvalidData("CREA.AIDT.aggro_radius is outside signed integer range".into()))?.to_le_bytes());
            bytes
        }
        _ => return Err(ConversionError::InvalidData("CREA.AIDT does not have the source 20-byte layout".to_string())),
    };
    Ok(Some(conv_legacy_model::target_normalize::relayout_legacy_actor_aidt(&raw).try_into()
        .expect("shared target AIDT lowerer produces 24 bytes")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_creature_type_with_an_fo4_actor_type_names_its_keyword() {
        use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
        use conv_legacy_model::record::FieldEntry;
        let interner = StringInterner::new();
        let stats = |value: FieldValue| {
            let mut record = Record::new(SigCode(*b"CREA"), FormKey { local: 0x03A147, plugin: interner.intern("Fallout3.esm") });
            record.fields.push(FieldEntry { sig: SubrecordSig(*b"DATA"), value });
            record
        };
        let robot = stats(FieldValue::Bytes([6_u8, 0x46, 0x32, 0x32].into_iter().collect()));
        assert_eq!(creature_type_keywords(&robot, &interner), [CreatureTargetRecordReference::new("KYWD", TargetFormKey::new(0x02CB73, "Fallout4.esm"))]);
        let super_mutant = stats(FieldValue::Struct(vec![(interner.intern("type"), FieldValue::Uint(4))].into()));
        assert_eq!(creature_type_keywords(&super_mutant, &interner)[0].form_key, TargetFormKey::new(0x06D7B6, "Fallout4.esm"));
        let abomination = stats(FieldValue::Struct(vec![(interner.intern("type"), FieldValue::Uint(3))].into()));
        assert!(creature_type_keywords(&abomination, &interner).is_empty());
    }
}
