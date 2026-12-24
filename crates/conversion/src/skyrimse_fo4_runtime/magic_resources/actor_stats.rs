use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use conv_legacy_model::ids::FormKey;
use crate::skyrimse_fo4_runtime::raw::{RawRecord, f32_at, u16_at, u32_at};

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
    original: &RawRecord,
    forced_race: Option<FormKey>,
    sources: &HashMap<FormKey, RawRecord>,
) -> Result<SourceActorStats, ConversionError> {
    let is_race = original.sig == *b"RACE";
    if !is_race && original.sig != *b"NPC_" {
        return Err(ConversionError::InvalidData("actor attributes require an NPC_ or RACE record".into()));
    }
    let race = if is_race {
        original
    } else {
        let key = if let Some(race) = forced_race {
            race
        } else {
            let traits = inherited_template(original, 1, sources)?;
            traits
                .form_of(b"RNAM")
                .ok_or(ConversionError::InvalidData("source NPC has no resolved race".into()))?
        };
        sources.get(&key).ok_or(ConversionError::InvalidData("source NPC race is absent".into()))?
    };
    // Skyrim RACE DATA: skill boosts (7 x skill, boost) at 0, starting health/magicka/stamina at
    // 36/40/44, health/magicka/stamina regen at 84/88/92.
    let race_data = race.first(b"DATA").ok_or(ConversionError::InvalidData("source race has no DATA".into()))?;
    let mut formula = SourceAttributeFormula {
        base: [
            number(race_data, "StartingHealth", 36, NumberKind::Float)?,
            number(race_data, "StartingMagicka", 40, NumberKind::Float)?,
            number(race_data, "StartingStamina", 44, NumberKind::Float)?,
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
    for record in sources.values().filter(|record| record.sig == *b"GMST") {
        let Some(eid) = record.eid() else {
            continue;
        };
        if eid.eq_ignore_ascii_case("iAVDhmsLevelUp") {
            formula.points_per_level = setting(record, &eid)?.max(0.0) as u32;
        } else if eid.eq_ignore_ascii_case("fNPCHealthLevelBonus") {
            formula.health_per_level = setting(record, &eid)?;
        } else if eid.eq_ignore_ascii_case("iAVDSkillStart") {
            skill_formula
                .base
                .fill(setting(record, &eid)? as u8 as u16);
        } else if eid.eq_ignore_ascii_case("iAVDSkillsLevelUp") {
            skill_formula.points_per_level = setting(record, &eid)?.max(0.0) as u32;
        } else if eid.eq_ignore_ascii_case("iAVDAutoCalcSkillMax") {
            skill_formula.maximum = setting(record, &eid)?.clamp(0.0, 255.0) as u8;
        }
    }
    add_race_skill_boosts(&mut skill_formula.base, race_data)?;
    let (level, initial_level) = if is_race {
        (SourceActorLevel::Fixed { level: 1 }, 1)
    } else {
        // Skyrim ACBS: flags at 0, magicka/stamina offsets at 4/6, level 8, calc min/max 10/12,
        // template flags 18, health offset 20.
        let stats = inherited_template(original, 2, sources)?;
        let config = stats.first(b"ACBS").ok_or(ConversionError::InvalidData("source NPC has no ACBS".into()))?;
        formula.base[0] += number(config, "HealthOffset", 20, NumberKind::SignedShort)?;
        formula.base[1] += number(config, "MagickaOffset", 4, NumberKind::SignedShort)?;
        formula.base[2] += number(config, "StaminaOffset", 6, NumberKind::SignedShort)?;
        if flag(config, 0, 4, 0x10)? {
            // Skyrim CLAS DATA: skill weights (18) at 6, attribute weights (3) at 32.
            let class = stats
                .form_of(b"CNAM")
                .and_then(|key| sources.get(&key))
                .ok_or(ConversionError::InvalidData("source NPC has no resolved class".into()))?;
            let class_data = class.first(b"DATA").ok_or(ConversionError::InvalidData("source class has no DATA".into()))?;
            formula.weights = byte_array(class_data, "class weights", 32)?;
            skill_formula.weights = byte_array(class_data, "SkillWeights", 6)?;
        } else {
            // Skyrim NPC_ DNAM: skill values (18), then skill offsets (18).
            formula.health_per_level = 0.0;
            let data = stats.first(b"DNAM").ok_or(ConversionError::InvalidData("manual source NPC has no skills".into()))?;
            let values: [u8; 18] = byte_array(data, "SkillValues", 0)?;
            let offsets: [u8; 18] = byte_array(data, "SkillOffsets", 18)?;
            for index in 0..18 {
                skill_formula.base[index] = u16::from(values[index]) + u16::from(offsets[index]);
            }
        }
        let encoded_level = number(config, "Level", 8, NumberKind::UnsignedShort)? as u16;
        if flag(config, 0, 4, 0x80)? {
            let minimum = number(config, "CalcMinLevel", 10, NumberKind::UnsignedShort)? as u16;
            let maximum = number(config, "CalcMaxLevel", 12, NumberKind::UnsignedShort)? as u16;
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
        health_rate: number(race_data, "HealthRegen", 84, NumberKind::Float)?,
        magicka_rate: number(race_data, "MagickaRegen", 88, NumberKind::Float)?,
        stamina_rate: number(race_data, "StaminaRegen", 92, NumberKind::Float)?,
    })
}

fn byte_array<const N: usize>(data: &[u8], name: &str, offset: usize) -> Result<[u8; N], ConversionError> {
    data.get(offset..offset + N)
        .ok_or_else(|| ConversionError::InvalidData(format!("truncated source {name}")))
        .map(|bytes| bytes.try_into().unwrap())
}

fn add_race_skill_boosts(base: &mut [u16; 18], data: &[u8]) -> Result<(), ConversionError> {
    let boosts = data.get(..14).ok_or(ConversionError::InvalidData("truncated source race skill boosts".into()))?;
    for pair in boosts.chunks_exact(2) {
        let skill = i32::from(pair[0] as i8);
        if (6..24).contains(&skill) {
            let value = &mut base[(skill - 6) as usize];
            *value = u16::from((*value as u8).wrapping_add(pair[1]));
        }
    }
    Ok(())
}

fn inherited_template<'a>(
    mut record: &'a RawRecord,
    mask: u32,
    sources: &'a HashMap<FormKey, RawRecord>,
) -> Result<&'a RawRecord, ConversionError> {
    let mut visited = HashSet::new();
    loop {
        if !visited.insert(record.key) {
            return Err(ConversionError::InvalidData("source NPC template cycle".into()));
        }
        let Some(config) = record.first(b"ACBS") else {
            return Ok(record);
        };
        if !flag(config, 18, 2, mask)? {
            return Ok(record);
        }
        // The engine ignores template flags on an NPC without a TPLT (see `raw_template_flags`).
        let Some(key) = record.form_of(b"TPLT").filter(|key| key.local != 0) else {
            return Ok(record);
        };
        record = sources.get(&key).ok_or(ConversionError::InvalidData("source NPC template is absent".into()))?;
        if record.sig != *b"NPC_" {
            return Err(ConversionError::InvalidData("source NPC template requires a resolved NPC, not a leveled list".into()));
        }
    }
}

enum NumberKind {
    Float,
    SignedShort,
    UnsignedShort,
}

fn number(data: &[u8], name: &str, offset: usize, kind: NumberKind) -> Result<f32, ConversionError> {
    let truncated = || format!("truncated source {name}");
    let value = match kind {
        NumberKind::Float => f32_at(data, offset).ok_or_else(truncated)?,
        NumberKind::SignedShort => f32::from(u16_at(data, offset).ok_or_else(truncated)? as i16),
        NumberKind::UnsignedShort => f32::from(u16_at(data, offset).ok_or_else(truncated)?),
    };
    value
        .is_finite()
        .then_some(value)
        .ok_or_else(|| ConversionError::InvalidData(format!("non-finite source {name}")))
}

fn flag(data: &[u8], offset: usize, width: usize, mask: u32) -> Result<bool, ConversionError> {
    let flags = match width {
        4 => u32_at(data, offset),
        _ => u16_at(data, offset).map(u32::from),
    }
    .ok_or(ConversionError::InvalidData("truncated source NPC flags".into()))?;
    Ok(flags & mask != 0)
}

/// GMST DATA: an int for `i` settings, else a float.
fn setting(record: &RawRecord, eid: &str) -> Result<f32, ConversionError> {
    let data = record.first(b"DATA").ok_or(ConversionError::InvalidData("source GMST has no DATA".into()))?;
    data.get(..4)
        .map(|bytes| {
            if eid.starts_with('i') {
                i32::from_le_bytes(bytes.try_into().unwrap()) as f32
            } else {
                f32::from_le_bytes(bytes.try_into().unwrap())
            }
        })
        .filter(|value| value.is_finite())
        .ok_or_else(|| ConversionError::InvalidData("invalid source attribute game setting".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::sym::StringInterner;

    fn record(sig: &[u8; 4], local: u32, subs: Vec<(&[u8; 4], Vec<u8>)>, interner: &StringInterner) -> RawRecord {
        let files = [interner.intern("Source.esm")];
        RawRecord::new(sig, FormKey { local, plugin: files[0] }, subs, &files)
    }

    fn sources(records: Vec<RawRecord>) -> HashMap<FormKey, RawRecord> {
        records.into_iter().map(|record| (record.key, record)).collect()
    }

    #[test]
    fn class_attribute_distribution_preserves_rounding_remainders() {
        let mut formula = SourceAttributeFormula {
            base: [100.0; 3],
            weights: [1, 2, 3],
            points_per_level: 10,
            health_per_level: 5.0,
        };
        assert_eq!(formula.evaluate_at_level(7), [140.0, 120.0, 130.0]);
        assert_eq!(formula.evaluate_at_level(3), [113.0, 107.0, 110.0]);
        formula.weights = [1, 4, 1];
        assert_eq!(formula.evaluate_at_level(6), [133.0, 133.0, 109.0]);
        formula.weights = [1, 1, 1];
        assert_eq!(formula.evaluate_at_level(2), [108.0, 103.0, 104.0]);
        formula.weights = [0, 0, 0];
        assert_eq!(formula.evaluate_at_level(2), [105.0, 100.0, 100.0]);
    }

    #[test]
    fn template_flags_without_a_template_use_the_npc_own_data() {
        let interner = StringInterner::new();
        let mut data = vec![0; 164];
        data[36..40].copy_from_slice(&50.0_f32.to_le_bytes());
        let race = record(b"RACE", 1, vec![(b"DATA", data)], &interner);
        let mut config = vec![0; 24];
        config[8..10].copy_from_slice(&3_u16.to_le_bytes());
        config[18..20].copy_from_slice(&0x3_u16.to_le_bytes());
        config[20..22].copy_from_slice(&10_i16.to_le_bytes());
        let npc = record(b"NPC_", 2, vec![(b"ACBS", config), (b"RNAM", 1u32.to_le_bytes().to_vec()), (b"DNAM", vec![0; 52])], &interner);
        let stats = project_actor_stats(&npc, None, &sources(vec![race])).unwrap();
        assert_eq!(stats.health, 60.0);
        assert_eq!(stats.level, SourceActorLevel::Fixed { level: 3 });
    }

    #[test]
    fn source_dragon_raw_data_reproduces_cached_attributes() {
        let interner = StringInterner::new();
        let bytes = |text: &str| {
            (0..text.len())
                .step_by(2)
                .map(|offset| u8::from_str_radix(&text[offset..offset + 2], 16).unwrap())
                .collect::<Vec<_>>()
        };
        let race = record(b"RACE", 0x012E82, vec![(b"DATA", bytes("FF00FF00FF00FF00FF00FF00FF0000000000803F0000803F0000803F0000803F808D15010000FA43000016430000C84200004843000080400AD7233C0AD7233C03000000FFFFFFFFFFFFFFFF3333B33EFFFFFFFF3333333F00002041000020410000C8410000804302000000000027420000C8430000803E0000A040000000007FEA7DC20000000000000000000048C2000000000000824200000000000096C300000000"))], &interner);
        let class = record(b"CLAS", 0x02F201, vec![(b"DATA", bytes("000000000000030003030000000000050000000000000000000000006400000004000200"))], &interner);
        let mut config = vec![0; 24];
        config[0] = 0x10;
        config[8..10].copy_from_slice(&10_u16.to_le_bytes());
        config[20..22].copy_from_slice(&300_i16.to_le_bytes());
        let npc = record(
            b"NPC_",
            0x01CA03,
            vec![
                (b"ACBS", config),
                (b"RNAM", 0x012E82u32.to_le_bytes().to_vec()),
                (b"CNAM", 0x02F201u32.to_le_bytes().to_vec()),
            ],
            &interner,
        );
        let stats = project_actor_stats(&npc, None, &sources(vec![race, class])).unwrap();
        assert_eq!([stats.health, stats.magicka, stats.stamina], [905.0, 150.0, 130.0]);
        assert_eq!([stats.health_rate, stats.magicka_rate, stats.stamina_rate], [0.7, 10.0, 10.0]);
        assert_eq!(stats.skill_formula.base, [15; 18]);
        assert_eq!(stats.skill_formula.weights, [3, 0, 3, 3, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn manual_npc_uses_dnam_skills_and_race_offsets_without_level_bonuses() {
        let interner = StringInterner::new();
        let mut data = vec![0; 164];
        for offset in [36, 40, 44] {
            data[offset..offset + 4].copy_from_slice(&100.0_f32.to_le_bytes());
        }
        let race = record(b"RACE", 1, vec![(b"DATA", data)], &interner);
        let mut config = vec![0; 24];
        config[8..10].copy_from_slice(&40_u16.to_le_bytes());
        config[4..6].copy_from_slice(&(-20_i16).to_le_bytes());
        config[20..22].copy_from_slice(&30_i16.to_le_bytes());
        let mut skills = vec![0; 52];
        skills[..18].fill(50);
        skills[14] = 80;
        skills[18 + 14] = 25;
        let npc = record(
            b"NPC_",
            2,
            vec![(b"ACBS", config), (b"RNAM", 1u32.to_le_bytes().to_vec()), (b"DNAM", skills)],
            &interner,
        );
        let stats = project_actor_stats(&npc, None, &sources(vec![race])).unwrap();
        assert_eq!([stats.health, stats.magicka, stats.stamina], [130.0, 80.0, 100.0]);
        assert_eq!(stats.skill_formula.base[14], 105);
        assert_eq!(stats.skill_formula.base[13], 50);
        assert_eq!(stats.skill_formula.weights, [0; 18]);
        assert_eq!(stats.formula.evaluate_at_level(80), [130.0, 80.0, 100.0]);
    }
}
