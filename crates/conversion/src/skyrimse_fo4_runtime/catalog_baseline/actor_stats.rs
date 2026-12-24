use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use conv_legacy_model::ids::FormKey;
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SourceAttributeFormula {
    pub base: [f32; 3],
    pub weights: [u8; 3],
    pub points_per_level: u32,
    pub health_per_level: f32,
}

impl SourceAttributeFormula {
    pub(crate) fn evaluate_at_level(&self, level: u16) -> [f32; 3] {
        let levels = u32::from(level.saturating_sub(1));
        let mut result = self.base;
        result[0] += levels as f32 * self.health_per_level;
        let mut points = u64::from(levels) * u64::from(self.points_per_level);
        let total_weight = self
            .weights
            .iter()
            .map(|&value| u64::from(value))
            .sum::<u64>();
        let mut order = [0, 1, 2];
        order.sort_by_key(|&index| {
            (
                std::cmp::Reverse(self.weights[index]),
                std::cmp::Reverse(index),
            )
        });
        if total_weight == 0 {
            return result;
        }
        let quotient = points / total_weight;
        points %= total_weight;
        let mut remaining_weights = self.weights;
        for index in 0..3 {
            result[index] += (quotient * u64::from(self.weights[index])) as f32;
        }
        while points > 0 {
            for index in order {
                if remaining_weights[index] > 0 && points > 0 {
                    result[index] += 1.0;
                    remaining_weights[index] -= 1;
                    points -= 1;
                }
            }
        }
        result
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum SourceActorLevel {
    Fixed {
        level: u16,
    },
    PlayerMultiplier {
        multiplier: f32,
        minimum: u16,
        maximum: u16,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SourceActorStats {
    pub health: f32,
    pub magicka: f32,
    pub stamina: f32,
    pub health_rate: f32,
    pub magicka_rate: f32,
    pub stamina_rate: f32,
    pub level: SourceActorLevel,
    pub formula: SourceAttributeFormula,
    pub skill_formula: SourceSkillFormula,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SourceSkillFormula {
    pub base: [u16; 18],
    pub weights: [u8; 18],
    pub points_per_level: u32,
    pub maximum: u8,
}

pub(crate) fn project_actor_stats(
    original: &Record,
    forced_race: Option<FormKey>,
    sources: &HashMap<FormKey, Record>,
    interner: &StringInterner,
) -> Result<SourceActorStats, ConversionError> {
    let is_race = original.sig.0 == *b"RACE";
    if !is_race && original.sig.0 != *b"NPC_" {
        return Err(ConversionError::InvalidData("actor attributes require an NPC_ or RACE record".into()));
    }
    let race = if is_race {
        original
    } else {
        let key = if let Some(race) = forced_race {
            race
        } else {
            let traits = inherited_template(original, 1, sources, interner)?;
            form_key(traits, *b"RNAM").ok_or(ConversionError::InvalidData("source NPC has no resolved race".into()))?
        };
        sources.get(&key).ok_or(ConversionError::InvalidData("source NPC race is absent".into()))?
    };
    let race_data = field(race, *b"DATA").ok_or(ConversionError::InvalidData("source race has no DATA".into()))?;
    let mut formula = SourceAttributeFormula {
        base: [
            number(race_data, "StartingHealth", 36, NumberKind::Float, interner)?,
            number(
                race_data,
                "StartingMagicka",
                40,
                NumberKind::Float,
                interner,
            )?,
            number(
                race_data,
                "StartingStamina",
                44,
                NumberKind::Float,
                interner,
            )?,
        ],
        weights: [0; 3],
        points_per_level: 10,
        health_per_level: 5.0,
    };
    let mut skill_formula = SourceSkillFormula {
        base: [15; 18],
        weights: [0; 18],
        points_per_level: 10,
        maximum: 100,
    };
    for record in sources.values().filter(|record| record.sig.0 == *b"GMST") {
        let Some(eid) = record.eid.and_then(|eid| interner.resolve(eid)) else {
            continue;
        };
        if eid.eq_ignore_ascii_case("iAVDhmsLevelUp") {
            formula.points_per_level = setting(record, interner)?.max(0.0) as u32;
        } else if eid.eq_ignore_ascii_case("fNPCHealthLevelBonus") {
            formula.health_per_level = setting(record, interner)?;
        } else if eid.eq_ignore_ascii_case("iAVDSkillStart") {
            skill_formula
                .base
                .fill(setting(record, interner)? as u8 as u16);
        } else if eid.eq_ignore_ascii_case("iAVDSkillsLevelUp") {
            skill_formula.points_per_level = setting(record, interner)?.max(0.0) as u32;
        } else if eid.eq_ignore_ascii_case("iAVDAutoCalcSkillMax") {
            skill_formula.maximum = setting(record, interner)?.clamp(0.0, 255.0) as u8;
        }
    }
    add_race_skill_boosts(&mut skill_formula.base, race_data, interner)?;
    let (level, initial_level) = if is_race {
        (SourceActorLevel::Fixed { level: 1 }, 1)
    } else {
        let stats = inherited_template(original, 2, sources, interner)?;
        let config = field(stats, *b"ACBS").ok_or(ConversionError::InvalidData("source NPC has no ACBS".into()))?;
        formula.base[0] += number(
            config,
            "HealthOffset",
            20,
            NumberKind::SignedShort,
            interner,
        )?;
        formula.base[1] += number(
            config,
            "MagickaOffset",
            4,
            NumberKind::SignedShort,
            interner,
        )?;
        formula.base[2] += number(
            config,
            "StaminaOffset",
            6,
            NumberKind::SignedShort,
            interner,
        )?;
        if flag(config, "Flags", 0, 0x10, "AutoCalcStats", interner)? {
            let class = form_key(stats, *b"CNAM")
                .and_then(|key| sources.get(&key))
                .ok_or(ConversionError::InvalidData("source NPC has no resolved class".into()))?;
            let class_data = field(class, *b"DATA").ok_or(ConversionError::InvalidData("source class has no DATA".into()))?;
            formula.weights = attribute_weights(class_data, interner)?;
            skill_formula.weights = byte_array(class_data, "SkillWeights", 6, interner)?;
        } else {
            formula.health_per_level = 0.0;
            let data = field(stats, *b"DNAM").ok_or(ConversionError::InvalidData("manual source NPC has no skills".into()))?;
            let values: [u8; 18] = byte_array(data, "SkillValues", 0, interner)?;
            let offsets: [u8; 18] = byte_array(data, "SkillOffsets", 18, interner)?;
            for index in 0..18 {
                skill_formula.base[index] = u16::from(values[index]) + u16::from(offsets[index]);
            }
        }
        let encoded_level = number(config, "Level", 8, NumberKind::UnsignedShort, interner)? as u16;
        if flag(config, "Flags", 0, 0x80, "PCLevelMult", interner)? {
            let minimum = number(
                config,
                "CalcMinLevel",
                10,
                NumberKind::UnsignedShort,
                interner,
            )? as u16;
            let maximum = number(
                config,
                "CalcMaxLevel",
                12,
                NumberKind::UnsignedShort,
                interner,
            )? as u16;
            (
                SourceActorLevel::PlayerMultiplier {
                    multiplier: f32::from(encoded_level) / 1000.0,
                    minimum,
                    maximum,
                },
                minimum.max(1),
            )
        } else {
            (
                SourceActorLevel::Fixed {
                    level: encoded_level,
                },
                encoded_level,
            )
        }
    };
    let [health, magicka, stamina] = formula.evaluate_at_level(initial_level);
    Ok(SourceActorStats {
        health,
        magicka,
        stamina,
        level,
        formula,
        skill_formula,
        health_rate: number(race_data, "HealthRegen", 84, NumberKind::Float, interner)?,
        magicka_rate: number(race_data, "MagickaRegen", 88, NumberKind::Float, interner)?,
        stamina_rate: number(race_data, "StaminaRegen", 92, NumberKind::Float, interner)?,
    })
}

fn byte_array<const N: usize>(
    value: &FieldValue,
    name: &str,
    offset: usize,
    interner: &StringInterner,
) -> Result<[u8; N], ConversionError> {
    if let FieldValue::Bytes(bytes) = value {
        return bytes
            .get(offset..offset + N)
            .ok_or_else(|| ConversionError::InvalidData(format!("truncated source {name}")))
            .map(|bytes| bytes.try_into().unwrap());
    }
    let Some(FieldValue::List(values)) = member(value, name, interner) else {
        return Err(ConversionError::InvalidData(format!("source record has no {name}")));
    };
    if values.len() < N {
        return Err(ConversionError::InvalidData(format!("truncated source {name}")));
    }
    let mut result = [0; N];
    for (target, value) in result.iter_mut().zip(values) {
        *target = numeric(value)
            .filter(|value| (0.0..=255.0).contains(value))
            .ok_or_else(|| ConversionError::InvalidData(format!("invalid source {name}")))? as u8;
    }
    Ok(result)
}

fn add_race_skill_boosts(
    base: &mut [u16; 18],
    data: &FieldValue,
    interner: &StringInterner,
) -> Result<(), ConversionError> {
    let mut add = |skill: i32, boost: u8| {
        if (6..24).contains(&skill) {
            let value = &mut base[(skill - 6) as usize];
            *value = u16::from((*value as u8).wrapping_add(boost));
        }
    };
    if let FieldValue::Bytes(bytes) = data {
        let boosts = bytes
            .get(..14)
            .ok_or(ConversionError::InvalidData("truncated source race skill boosts".into()))?;
        for pair in boosts.chunks_exact(2) {
            add(i32::from(pair[0] as i8), pair[1]);
        }
    } else if let Some(FieldValue::List(boosts)) = member(data, "SkillBoosts", interner) {
        const SKILLS: [&str; 18] = [
            "OneHanded",
            "TwoHanded",
            "Marksman",
            "Block",
            "Smithing",
            "HeavyArmor",
            "LightArmor",
            "Pickpocket",
            "Lockpicking",
            "Sneak",
            "Alchemy",
            "Speechcraft",
            "Alteration",
            "Conjuration",
            "Destruction",
            "Illusion",
            "Restoration",
            "Enchanting",
        ];
        for boost in boosts {
            let skill =
                member(boost, "Skill", interner).ok_or(ConversionError::InvalidData("source skill boost has no skill".into()))?;
            let skill = numeric(skill)
                .map(|value| value as i32)
                .or_else(|| {
                    if let FieldValue::String(value) = skill {
                        interner
                            .resolve(*value)
                            .and_then(|value| {
                                SKILLS
                                    .iter()
                                    .position(|name| canonical(name) == canonical(value))
                            })
                            .map(|index| index as i32 + 6)
                    } else {
                        None
                    }
                })
                .unwrap_or(-1);
            let value = member(boost, "Boost", interner)
                .and_then(numeric)
                .ok_or(ConversionError::InvalidData("source skill boost has no value".into()))?;
            add(skill, value as i16 as u8);
        }
    }
    Ok(())
}

fn inherited_template<'a>(
    mut record: &'a Record,
    mask: u32,
    sources: &'a HashMap<FormKey, Record>,
    interner: &StringInterner,
) -> Result<&'a Record, ConversionError> {
    let mut visited = HashSet::new();
    loop {
        if !visited.insert(record.form_key) {
            return Err(ConversionError::InvalidData("source NPC template cycle".into()));
        }
        let Some(config) = field(record, *b"ACBS") else {
            return Ok(record);
        };
        let name = if mask == 1 { "Traits" } else { "Stats" };
        if !flag(config, "TemplateFlags", 18, mask, name, interner)? {
            return Ok(record);
        }
        // The engine ignores template flags on an NPC without a TPLT.
        let Some(key) = form_key(record, *b"TPLT").filter(|key| key.local != 0) else {
            return Ok(record);
        };
        record = sources.get(&key).ok_or(ConversionError::InvalidData("source NPC template is absent".into()))?;
        if record.sig.0 != *b"NPC_" {
            return Err(ConversionError::InvalidData("source NPC template requires a resolved NPC, not a leveled list".into()));
        }
    }
}

fn field(record: &Record, sig: [u8; 4]) -> Option<&FieldValue> {
    record
        .fields
        .iter()
        .find(|entry| entry.sig.0 == sig)
        .map(|entry| &entry.value)
}

fn form_key(record: &Record, sig: [u8; 4]) -> Option<FormKey> {
    match field(record, sig)? {
        FieldValue::FormKey(key) => Some(*key),
        _ => None,
    }
}

fn member<'a>(
    value: &'a FieldValue,
    name: &str,
    interner: &StringInterner,
) -> Option<&'a FieldValue> {
    let FieldValue::Struct(fields) = value else {
        return None;
    };
    fields
        .iter()
        .find(|(key, _)| {
            interner
                .resolve(*key)
                .is_some_and(|key| canonical(key) == canonical(name))
        })
        .map(|(_, value)| value)
}

fn canonical(name: &str) -> String {
    name.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

enum NumberKind {
    Float,
    SignedShort,
    UnsignedShort,
}

fn number(
    value: &FieldValue,
    name: &str,
    offset: usize,
    kind: NumberKind,
    interner: &StringInterner,
) -> Result<f32, ConversionError> {
    let value = if let FieldValue::Bytes(bytes) = value {
        let length = if matches!(kind, NumberKind::Float) {
            4
        } else {
            2
        };
        let bytes = bytes
            .get(offset..offset + length)
            .ok_or_else(|| ConversionError::InvalidData(format!("truncated source {name}")))?;
        match kind {
            NumberKind::Float => f32::from_le_bytes(bytes.try_into().unwrap()),
            NumberKind::SignedShort => f32::from(i16::from_le_bytes(bytes.try_into().unwrap())),
            NumberKind::UnsignedShort => f32::from(u16::from_le_bytes(bytes.try_into().unwrap())),
        }
    } else {
        numeric(member(value, name, interner).ok_or_else(|| ConversionError::Missing(format!("missing source {name}")))?)
            .ok_or_else(|| ConversionError::InvalidData(format!("invalid source {name}")))?
    };
    value
        .is_finite()
        .then_some(value)
        .ok_or_else(|| ConversionError::InvalidData(format!("non-finite source {name}")))
}

fn numeric(value: &FieldValue) -> Option<f32> {
    match value {
        FieldValue::Float(value) => Some(*value),
        FieldValue::Int(value) => Some(*value as f32),
        FieldValue::Uint(value) => Some(*value as f32),
        _ => None,
    }
}

fn flag(
    value: &FieldValue,
    name: &str,
    offset: usize,
    mask: u32,
    label: &str,
    interner: &StringInterner,
) -> Result<bool, ConversionError> {
    if let FieldValue::Bytes(bytes) = value {
        let length = if name == "Flags" { 4 } else { 2 };
        let bytes = bytes
            .get(offset..offset + length)
            .ok_or(ConversionError::InvalidData("truncated source NPC flags".into()))?;
        let flags = if length == 4 {
            u32::from_le_bytes(bytes.try_into().unwrap())
        } else {
            u32::from(u16::from_le_bytes(bytes.try_into().unwrap()))
        };
        return Ok(flags & mask != 0);
    }
    let Some(value) = member(value, name, interner) else {
        return Ok(false);
    };
    Ok(match value {
        FieldValue::Uint(value) => *value & u64::from(mask) != 0,
        FieldValue::Int(value) => *value & i64::from(mask) != 0,
        FieldValue::List(values) => values.iter().any(|value| matches!(value, FieldValue::String(value) if interner.resolve(*value).is_some_and(|value| canonical(value) == canonical(label) || canonical(value) == format!("use{}", canonical(label))))),
        _ => return Err(ConversionError::InvalidData("invalid source NPC flags".into())),
    })
}

fn attribute_weights(value: &FieldValue, interner: &StringInterner) -> Result<[u8; 3], ConversionError> {
    if let FieldValue::Bytes(bytes) = value {
        return bytes
            .get(32..35)
            .ok_or_else(|| ConversionError::InvalidData("truncated source class weights".into()))
            .map(|bytes| bytes.try_into().unwrap());
    }
    match member(value, "AttributeWeights", interner) {
        Some(FieldValue::List(weights)) if weights.len() >= 3 => {
            let mut result = [0; 3];
            for (target, value) in result.iter_mut().zip(weights) {
                *target = numeric(value)
                    .filter(|value| (0.0..=255.0).contains(value))
                    .ok_or(ConversionError::InvalidData("invalid source class weight".into()))? as u8;
            }
            Ok(result)
        }
        _ => Err(ConversionError::InvalidData("source class has no attribute weights".into())),
    }
}

fn setting(record: &Record, interner: &StringInterner) -> Result<f32, ConversionError> {
    let value = field(record, *b"DATA").ok_or(ConversionError::InvalidData("source GMST has no DATA".into()))?;
    let value = numeric(value)
        .or_else(|| member(value, "Value", interner).and_then(numeric))
        .or_else(|| {
            if let FieldValue::Bytes(bytes) = value {
                bytes.get(..4).map(|bytes| {
                    if record
                        .eid
                        .and_then(|eid| interner.resolve(eid))
                        .is_some_and(|eid| eid.starts_with('i'))
                    {
                        i32::from_le_bytes(bytes.try_into().unwrap()) as f32
                    } else {
                        f32::from_le_bytes(bytes.try_into().unwrap())
                    }
                })
            } else {
                None
            }
        });
    value
        .filter(|value| value.is_finite())
        .ok_or_else(|| ConversionError::InvalidData("invalid source attribute game setting".into()))
}

