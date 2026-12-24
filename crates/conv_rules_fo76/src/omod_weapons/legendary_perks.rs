//! FO76 legendary perk cards as native FO4 perks: each released rank of a card becomes a `B21_Legendary_<card>_<rank>`
//! PERK (FO76's name and description), with its abilities as ranked SPELs and the card's tuning as GLOBs.

use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;

use conv_core::plugin::{Plugin, Rec, Sig, Sub};
use conv_core::world::{FormKey, World};

use super::{Ctx, Tally, editor_id, encode_target, localized_string_id};

const CARDS: &[&str] = &[
    "AmmoFactory",
    "BloodSacrifice",
    "BrawlingChemist",
    "CollateralDamage",
    "DetonationContagion",
    "ElectricAbsorption",
    "ExplodingPalm",
    "FarFlungFireworks",
    "FollowThrough",
    "FunkyDuds",
    "HackAndSlash",
    "LegendaryAgility",
    "LegendaryCharisma",
    "LegendaryEndurance",
    "LegendaryIntelligence",
    "LegendaryLuck",
    "LegendaryPerception",
    "LegendaryStrength",
    "MasterInfiltrator",
    "PowerArmorReboot",
    "PowerSprinter",
    "Retribution",
    "SizzlingStyle",
    "SurvivalShortcut",
    "TakingOneForTheTeam",
    "WhatRads",
    "ActionDiet",
    "FeralRage",
];
// Tales implements these natively, so their generated perks are entry-less markers.
const GHOUL_CARDS: &[&str] = &["ActionDiet", "FeralRage"];

fn released_rank(eid: &str) -> Option<(&str, u8)> {
    let (key, rank) = match eid.strip_prefix("GHL_LGN_") {
        Some(rest) => {
            let split = rest.len().checked_sub(2)?;
            let key = rest.get(..split)?;
            GHOUL_CARDS.contains(&key).then_some((key, rest.get(split..)?))?
        }
        None => eid.strip_prefix("LGN_")?.rsplit_once("_Perk")?,
    };
    let rank = match rank {
        "01" => 1,
        "02" => 2,
        "03" => 3,
        "04" => 4,
        _ => return None,
    };
    CARDS.contains(&key).then_some((key, rank))
}

fn sub_entry(sig: &Sig, data: impl Into<Vec<u8>>) -> Sub {
    Sub { sig: *sig, data: data.into() }
}

fn zstring_bytes(text: &str) -> Vec<u8> {
    text.bytes().chain([0]).collect()
}

fn ranked_ability(target_spell: &Rec, eid: &str, stat_rank: Option<u8>) -> Result<Vec<Sub>, ConversionError> {
    let effect = target_spell.subs.iter().find(|s| s.sig == *b"EFID").ok_or(ConversionError::InvalidData("legendary stat ability has no effect".into()))?;
    let mut fields = vec![sub_entry(b"EDID", zstring_bytes(eid))];
    fields.extend(target_spell.subs.iter().filter(|s| matches!(&s.sig, b"OBND" | b"FULL" | b"SPIT" | b"ETYP")).cloned());
    fields.push(effect.clone());
    if let Some(rank) = stat_rank {
        // FO76 shares one SPECIAL spell and gates its extra effects on the original rank perks.
        let mut data = [1.0f32, 2.0, 3.0, 5.0][rank as usize - 1].to_le_bytes().to_vec();
        data.extend_from_slice(&[0; 8]);
        fields.push(sub_entry(b"EFIT", data));
    } else {
        fields.push(target_spell.subs.iter().find(|s| s.sig == *b"EFIT").ok_or(ConversionError::InvalidData("legendary ability has no magnitude".into()))?.clone());
    }
    Ok(fields)
}

fn armor_conditions(fields: &[Sub], mut map_keyword: impl FnMut(u32) -> Result<u32, ConversionError>) -> Result<Vec<Sub>, ConversionError> {
    let mut result = Vec::new();
    for Sub { sig, data: bytes } in fields {
        if sig != b"CTDA" || bytes.len() != 32 || u16::from_le_bytes([bytes[8], bytes[9]]) != 722 {
            continue;
        }
        let count = f32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if bytes[0] != 0x61 || !matches!(count, 5.0 | 6.0) {
            return Err(ConversionError::InvalidData("legendary armor-set condition changed".into()));
        }
        let mut condition = bytes.clone();
        let keyword = map_keyword(u32::from_le_bytes(bytes[12..16].try_into().unwrap()))?;
        condition[12..16].copy_from_slice(&keyword.to_le_bytes());
        result.push(sub_entry(b"CTDA", condition));
    }
    if result.is_empty() {
        return Err(ConversionError::InvalidData("legendary armor ability has no matching-set conditions".into()));
    }
    Ok(result)
}

fn native_entries(key: &str, fields: &[Sub], mut map_spell: impl FnMut(u32) -> Result<u32, ConversionError>) -> Result<Vec<Sub>, ConversionError> {
    let mut result = Vec::new();
    let mut kind = None;
    if key.starts_with("Legendary") || matches!(key, "FunkyDuds" | "SizzlingStyle" | "WhatRads") {
        for Sub { sig, data } in fields {
            match sig {
                b"PRKE" => kind = data.first().copied(),
                b"PRKF" => kind = None,
                b"DATA" if kind == Some(1) && data.len() == 4 => {
                    let spell = map_spell(u32::from_le_bytes(data[..].try_into().unwrap()))?;
                    result.extend([
                        sub_entry(b"PRKE", [1, 0, 0]),
                        sub_entry(b"DATA", spell.to_le_bytes()),
                        sub_entry(b"PRKF", []),
                    ]);
                }
                _ => {}
            }
        }
        if result.is_empty() {
            return Err(ConversionError::InvalidData(format!("legendary perk {key} has no source ability")));
        }
    } else if key == "MasterInfiltrator" {
        // FO4 gates locks and terminals with entry points instead of FO76 skill actor values.
        for entry in [62, 98] {
            result.extend([
                sub_entry(b"PRKE", [2, 0, 255]),
                sub_entry(b"DATA", [entry, 1, 1]),
                sub_entry(b"EPFT", [1]),
                sub_entry(b"EPFD", 3.0f32.to_le_bytes()),
                sub_entry(b"PRKF", []),
            ]);
        }
        let conditions: Vec<_> = fields
            .iter()
            .filter(|s| s.sig == *b"CTDA" && s.data.len() == 32 && u16::from_le_bytes([s.data[8], s.data[9]]) == 65)
            .collect();
        if conditions.len() != 2 {
            return Err(ConversionError::InvalidData("Master Infiltrator lock thresholds changed".into()));
        }
        for (entry, condition) in [91, 92].into_iter().zip(conditions) {
            result.extend([
                sub_entry(b"PRKE", [2, 0, 0]),
                sub_entry(b"DATA", [entry, 1, 2]),
                sub_entry(b"PRKC", [1]),
                sub_entry(b"CTDA", condition.data.clone()),
                sub_entry(b"EPFT", [1]),
                sub_entry(b"EPFD", 1.0f32.to_le_bytes()),
                sub_entry(b"PRKF", []),
            ]);
        }
    } else if key == "PowerSprinter" {
        let valid_entry = fields.iter().any(|s| s.sig == *b"DATA" && s.data == [96, 3, 1, 0]);
        let parameter = fields.iter().find(|s| s.sig == *b"EPFD" && s.data.len() == 4);
        let Some(parameter) = parameter.filter(|_| valid_entry) else {
            return Err(ConversionError::InvalidData("Power Sprinter source definition changed".into()));
        };
        let multiplier = f32::from_le_bytes(parameter.data[..].try_into().unwrap());
        if !multiplier.is_finite() || !(0.0..=1.0).contains(&multiplier) {
            return Err(ConversionError::InvalidData("Power Sprinter multiplier is invalid".into()));
        }
        // Tales applies this perk only while the equipped player is in power armor.
        result.extend([
            sub_entry(b"PRKE", [2, 0, 0]),
            sub_entry(b"DATA", [96, 3, 1]),
            sub_entry(b"EPFT", [1]),
            sub_entry(b"EPFD", parameter.data.clone()),
            sub_entry(b"PRKF", []),
        ]);
    }
    Ok(result)
}

fn source_key(world: &mut World<'_>, source: &Plugin, raw: u32, what: &str) -> Result<FormKey, ConversionError> {
    let index = (raw >> 24) as usize;
    let plugin = if index == source.masters.len() || index == 255 {
        &source.name
    } else {
        source.masters.get(index).ok_or_else(|| ConversionError::InvalidData(format!("invalid {what} master index")))?
    };
    Ok(FormKey { plugin: world.intern(plugin), local: raw & 0x00FF_FFFF })
}

fn synthetic_key(world: &mut World<'_>, editor_id: &str) -> FormKey {
    FormKey { plugin: world.intern(editor_id), local: 1 }
}

struct Writer<'w, 'h> {
    world: &'w mut World<'h>,
    report: Tally,
}

impl Writer<'_, '_> {
    fn write(&mut self, sig: Sig, target: FormKey, subs: Vec<Sub>) -> Result<(), ConversionError> {
        let form_id = encode_target(self.world, target).ok_or(ConversionError::InvalidData("cannot encode generated record".into()))?;
        let record = Rec { sig, form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs };
        let record = self.world.encode_target_record(record)?;
        if self.world.target.contains(form_id) {
            self.report.changed += 1;
        } else {
            self.report.added += 1;
        }
        self.report.upserts.push(record);
        Ok(())
    }
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let Some(source) = world.source.clone().filter(|_| ctx.fo76_to_fo4) else { return Ok(Tally::default()) };
    let source_plugin = world.intern(&source.name);
    let mut candidates = Vec::new();
    let mut special_base_fields: FxHashMap<String, Vec<Sub>> = FxHashMap::default();
    for &raw in source.form_ids(b"PERK") {
        if raw >> 24 != 0 {
            continue;
        }
        let Some(record) = source.read(raw) else { continue };
        let Some(eid) = editor_id(&record).filter(|e| !e.is_empty()) else { continue };
        let Some((key, rank)) = released_rank(&eid) else { continue };
        if rank == 1 && key.starts_with("Legendary") {
            special_base_fields.insert(key.to_string(), record.subs.clone());
        }
        let Some(target) = world.map_source(FormKey { plugin: source_plugin, local: raw & 0x00FF_FFFF }) else { continue };
        candidates.push((key.to_string(), rank, target, record.subs));
    }
    candidates.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));

    let mut writer = Writer { world, report: Tally::default() };
    for (key, rank, target, fields) in candidates {
        let Some(target_perk) = writer.world.target_raw(target).and_then(|raw| writer.world.target_record(raw)) else { continue };
        if matches!(key.as_str(), "AmmoFactory" | "BloodSacrifice") {
            let bytes = fields
                .iter()
                .find(|s| s.sig == *b"EPFD" && s.data.len() == 4)
                .map(|s| &s.data)
                .ok_or_else(|| ConversionError::Missing(format!("{key} source multiplier is missing")))?;
            let multiplier = f32::from_le_bytes(bytes[..].try_into().unwrap());
            if !multiplier.is_finite() || !(1.0..=3.0).contains(&multiplier) {
                return Err(ConversionError::InvalidData(format!("{key} source multiplier is invalid")));
            }
            let eid = format!("B21_Legendary_{key}_{rank}_Value");
            let synthetic = synthetic_key(writer.world, &eid);
            let fk = writer.world.allocate_keyed(synthetic, &ConverterKey::new("GLOB.legendary", format_args!("{key}|{rank}")))?;
            writer.write(
                *b"GLOB",
                fk,
                vec![sub_entry(b"EDID", zstring_bytes(&eid)), sub_entry(b"FNAM", [b'f']), sub_entry(b"FLTV", multiplier.to_le_bytes())],
            )?;
        }
        let mut ability_index = 0;
        // Higher SPECIAL ranks can omit PRKE because rank 1 owns their shared spell.
        let entry_fields = if rank > 1 && key.starts_with("Legendary") && !fields.iter().any(|s| s.sig == *b"PRKE") {
            special_base_fields.get(&key).ok_or_else(|| ConversionError::InvalidData(format!("LGN_{key}_Perk{rank:02} requires its rank 1 source ability")))?
        } else {
            &fields
        };
        let entries = native_entries(&key, entry_fields, |raw_id| {
            let source_spell = source_key(writer.world, &source, raw_id, "legendary spell")?;
            let source_spell = writer.world.map_source(source_spell).ok_or(ConversionError::InvalidData("unmapped legendary ability".into()))?;
            let spell = writer
                .world
                .target_raw(source_spell)
                .and_then(|raw| writer.world.target_record(raw))
                .ok_or(ConversionError::InvalidData("legendary ability is not in the output".into()))?;
            if spell.sig != *b"SPEL" {
                return Err(ConversionError::InvalidData("legendary ability must be a spell".into()));
            }
            ability_index += 1;
            let suffix = if ability_index == 1 { String::new() } else { ability_index.to_string() };
            let eid = format!("B21_Legendary_{key}_{rank}_Ability{suffix}");
            let synthetic = synthetic_key(writer.world, &eid);
            let fk = writer.world.allocate_keyed(synthetic, &ConverterKey::new("SPEL.legendary", format_args!("{key}|{rank}|{ability_index}")))?;
            let mut subs = ranked_ability(&spell, &eid, key.starts_with("Legendary").then_some(rank))?;
            if matches!(key.as_str(), "FunkyDuds" | "SizzlingStyle") {
                let source_fields = source.read(raw_id).ok_or(ConversionError::InvalidData("source armor ability disappeared".into()))?.subs;
                let world = &mut *writer.world;
                subs.extend(armor_conditions(&source_fields, |keyword| {
                    let keyword = source_key(world, &source, keyword, "armor keyword")?;
                    let target = world.map_source(keyword).ok_or(ConversionError::InvalidData("unmapped legendary armor keyword".into()))?;
                    encode_target(world, target).ok_or_else(|| ConversionError::InvalidData("cannot encode legendary armor keyword".into()))
                })?);
            }
            writer.write(*b"SPEL", fk, subs)?;
            encode_target(writer.world, fk).ok_or_else(|| ConversionError::InvalidData("cannot encode legendary ability".into()))
        })
        .map_err(|cause| ConversionError::context(format!("LGN_{key}_Perk{rank:02}: {cause}"), cause))?;
        let eid = format!("B21_Legendary_{key}_{rank}");
        let synthetic = synthetic_key(writer.world, &eid);
        let fk = writer.world.allocate_keyed(synthetic, &ConverterKey::new("PERK.legendary", format_args!("{key}|{rank}")))?;
        let mut subs = vec![sub_entry(b"EDID", zstring_bytes(&eid))];
        subs.extend(target_perk.subs.into_iter().filter(|s| matches!(&s.sig, b"FULL" | b"DESC")));
        if let Some(stat) = key.strip_prefix("Legendary") {
            let description = format!("+{} {stat}.", [1, 2, 3, 5][rank as usize - 1]);
            subs.retain(|s| s.sig != *b"DESC");
            let id = localized_string_id(writer.world, &description, b"PERK", b"DESC");
            subs.push(sub_entry(b"DESC", id.map_or_else(|| zstring_bytes(&description), |id| id.to_le_bytes().to_vec())));
        }
        subs.push(sub_entry(b"DATA", [0, 0, 1, 0, 1]));
        subs.extend(entries);
        writer.write(*b"PERK", fk, subs)?;
    }
    Ok(writer.report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_entries_restore_abilities_and_ghoul_cards_stay_markers() {
        let fields = vec![sub_entry(b"PRKE", [1, 0]), sub_entry(b"DATA", [0x81, 0xF1, 0x5C, 0]), sub_entry(b"PRKF", [])];
        let entries = native_entries("LegendaryStrength", &fields, |id| {
            assert_eq!(id, 0x5CF181);
            Ok(0x0100_1234)
        })
        .unwrap();
        assert_eq!(entries[1], sub_entry(b"DATA", 0x0100_1234u32.to_le_bytes()));
        for key in GHOUL_CARDS {
            assert!(native_entries(key, &fields, |_| panic!("ghoul cards map no spells")).unwrap().is_empty());
        }
    }
}
