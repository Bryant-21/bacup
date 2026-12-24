//! Oblivion character values on FO4 (B21_ImperialCity runs the rules). TES4 hard-codes its attributes, Magicka,
//! Fatigue and skills as actor values 0..32; FO4 keeps actor values as AVIF records, so each becomes a generated
//! AVIF `B21_OB_<Name>` and the 21 SKIL records (which only describe the skills) map to their skill's AVIF.
//! Health (8) stays FO4 Health; Encumbrance (11) is FO4's own carried weight.

use conv_core::plugin::Sub;
use conv_translate::default::{zstring, Kind};
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, LStr, Site, SiteKind};
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, World};

use super::super::fields::{edit, Entry};
use super::super::seed::Generated;

const REGISTRY: &str = "oblivion/actor-values";
pub const EDITOR_ID_PREFIX: &str = "B21_OB_";
/// TES4 actor value index of the first skill (Armorer); the SKIL records are 00003D.. in the same order.
pub const FIRST_SKILL: u32 = 12;
pub const SKILL_COUNT: u32 = 21;
const FIRST_SKIL_RECORD: u32 = 0x3D;

pub const ACTOR_VALUES: &[(u32, &str, &str)] = &[
    (0, "Strength", "Strength"), (1, "Intelligence", "Intelligence"), (2, "Willpower", "Willpower"), (3, "Agility", "Agility"),
    (4, "Speed", "Speed"), (5, "Endurance", "Endurance"), (6, "Personality", "Personality"), (7, "Luck", "Luck"),
    (9, "Magicka", "Magicka"), (10, "Fatigue", "Fatigue"),
    (12, "Armorer", "Armorer"), (13, "Athletics", "Athletics"), (14, "Blade", "Blade"), (15, "Block", "Block"), (16, "Blunt", "Blunt"),
    (17, "HandToHand", "Hand to Hand"), (18, "HeavyArmor", "Heavy Armor"), (19, "Alchemy", "Alchemy"), (20, "Alteration", "Alteration"),
    (21, "Conjuration", "Conjuration"), (22, "Destruction", "Destruction"), (23, "Illusion", "Illusion"), (24, "Mysticism", "Mysticism"),
    (25, "Restoration", "Restoration"), (26, "Acrobatics", "Acrobatics"), (27, "LightArmor", "Light Armor"), (28, "Marksman", "Marksman"),
    (29, "Mercantile", "Mercantile"), (30, "Security", "Security"), (31, "Sneak", "Sneak"), (32, "Speechcraft", "Speechcraft"),
];

#[derive(Default)]
pub struct ActorValues(pub std::collections::BTreeMap<u32, FormKey>);

pub fn name(index: u32) -> Option<&'static str> {
    ACTOR_VALUES.iter().find(|(i, ..)| *i == index).map(|(_, name, _)| *name)
}

pub fn index_of(name: &str) -> Option<u32> {
    ACTOR_VALUES.iter().find(|(_, n, _)| n.eq_ignore_ascii_case(name)).map(|(i, ..)| *i)
}

pub fn actor_value(world: &World, index: u32) -> Option<FormKey> {
    world.registries.try_get::<ActorValues>(REGISTRY)?.first()?.0.get(&index).copied()
}

/// Allocates the AVIFs, maps each SKIL to its skill's, and returns the records to write. Only the plugin that defines the
/// skills (Oblivion.esm) gets them.
pub fn seed(world: &mut World, state: &mut MapperState) -> Vec<Generated> {
    if world.source.form_ids(b"SKIL").is_empty() { return Vec::new(); }
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00ff_ffff));
    let descriptions: Vec<(u32, Option<FormKey>, String)> = (0..SKILL_COUNT)
        .map(|slot| {
            let raw = FIRST_SKIL_RECORD + slot;
            let description = world.source.read(raw).filter(|r| r.sig == *b"SKIL").and_then(|r| r.first(b"DESC").map(zstring)).unwrap_or_default();
            (FIRST_SKILL + slot, world.source.read(raw).filter(|r| r.sig == *b"SKIL").and_then(|_| world.source_key(raw)), description)
        })
        .collect();
    let mut mapper = Mapper { state, map: &mut world.mapper };
    let mut keys = ActorValues::default();
    let mut records = Vec::new();
    for &(index, suffix, display) in ACTOR_VALUES {
        let key = super::keyed(&mut world.names, &mut mapper, "AVIF.ob_av", index).expect("converter id for an Oblivion actor value");
        keys.0.insert(index, key);
        let skill = descriptions.iter().find(|(i, ..)| *i == index);
        if let Some((_, Some(source), _)) = skill {
            mapper.add_mapping(*source, key);
        }
        records.push(avif(key, &format!("{EDITOR_ID_PREFIX}{suffix}"), display, skill.map(|(.., d)| d.as_str()).unwrap_or("")));
    }
    world.registries.insert(REGISTRY, vec![keys]);
    records
}

/// FO4 `Citizen` (01326B), the class every converted NPC used before classes converted: its `PRPS` (SPECIAL 4,
/// Health 60) and `DATA`. A converted class keeps them, so a class changes only identity (GetIsClass), not FO4 stats.
const CITIZEN_PROPERTIES: [(u32, f32); 8] = [(0x2C8, 4.0), (0x2C7, 4.0), (0x2C6, 4.0), (0x2C5, 4.0), (0x2C4, 4.0), (0x2C3, 4.0), (0x2C2, 4.0), (0x2D4, 60.0)];
const CITIZEN_DATA: [u8; 8] = [0, 0, 0xFC, 0xFF, 0, 0, 0, 0];

pub fn lower(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"CLAS" { return Outcome::KEEP; }
    let fo4 = world.names.get("Fallout4.esm").unwrap();
    let rows: Vec<(FormKey, f32)> = CITIZEN_PROPERTIES.iter().map(|&(local, value)| (FormKey { plugin: fo4, local }, value)).collect();
    edit(c, |entries| {
        entries.retain(|e| matches!(&e.sig, b"EDID" | b"FULL" | b"DESC"));
        entries.extend(properties(&rows));
        entries.push(Entry::fitted(b"DATA", CITIZEN_DATA.to_vec(), &[]));
    });
    Outcome::KEEP
}

/// TES4 NPC_ `DATA` (21 skill bytes, health u16, 2 unused, 8 attribute bytes) as `PRPS` on the generated AVIFs.
pub fn npc_properties(world: &World, data: &[u8]) -> Option<Entry> {
    if data.len() != 33 { return None; }
    let skills = (0..SKILL_COUNT).map(|slot| (FIRST_SKILL + slot, data[slot as usize]));
    let attributes = (0..8u32).map(|i| (i, data[25 + i as usize]));
    let rows: Vec<(FormKey, f32)> = attributes.chain(skills).filter_map(|(index, value)| Some((actor_value(world, index)?, f32::from(value)))).collect();
    properties(&rows)
}

fn properties(rows: &[(FormKey, f32)]) -> Option<Entry> {
    if rows.is_empty() { return None; }
    let mut data = Vec::with_capacity(rows.len() * 8);
    let mut refs = Vec::with_capacity(rows.len());
    for (key, value) in rows {
        refs.push((data.len() as u32, *key));
        data.extend_from_slice(&key.local.to_le_bytes());
        data.extend_from_slice(&value.to_le_bytes());
    }
    Some(Entry::fitted(b"PRPS", data, &refs))
}

pub const RUNTIME_DIR: &str = "F4SE/Plugins/B21_ImperialCity/Progression";
const ATTRIBUTES: [&str; 8] = ["Strength", "Intelligence", "Willpower", "Agility", "Speed", "Endurance", "Personality", "Luck"];
const SPECIALIZATIONS: [&str; 3] = ["Combat", "Magic", "Stealth"];
const CLASS_PLAYABLE: u32 = 1;
const RACE_PLAYABLE: u32 = 1;

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn f32_at(data: &[u8], at: usize) -> Option<f32> {
    u32_at(data, at).map(f32::from_bits)
}

fn text(record: &conv_core::plugin::Rec, sig: &[u8; 4]) -> String {
    record.first(sig).map(zstring).unwrap_or_default()
}

/// The B21_ImperialCity progression catalog (`version` 1, read after the driver so classes and spells are mapped):
/// `actor_values` (name → output AVIF), `skills`, `classes` (majors / favored attributes / specialization), `birthsigns`
/// (BSGN spells), `races` (skill bonuses, base attributes by sex, spells) and `armor` (`heavy` / `light`: converted ARMO by
/// the skill that trains when hit wearing them). Names are the [`ACTOR_VALUES`] suffixes; FormKeys `"XXXXXX:Plugin.esm"`;
/// unconverted forms are left out.
pub fn catalog_json(world: &World) -> Option<Vec<u8>> {
    use serde_json::{json, Value};
    let values = world.registries.try_get::<ActorValues>(REGISTRY)?.first()?;
    let key = |k: FormKey| super::magic::form_key(world, k);
    let mapped = |raw: u32| world.source_key(raw).and_then(|k| world.mapper.get(&k).copied()).map(key);
    let av_name = |index: u32| name(index).map(str::to_owned);
    let records = |sig: &[u8; 4]| world.source.form_ids(sig).iter().filter_map(|raw| Some((*raw, world.source.read(*raw)?))).collect::<Vec<_>>();
    let spells = |record: &conv_core::plugin::Rec| -> Vec<String> {
        record.subs.iter().filter(|s| s.sig == *b"SPLO").filter_map(|s| mapped(u32_at(&s.data, 0)?)).collect()
    };
    let actor_values: serde_json::Map<String, Value> = values.0.iter().filter_map(|(i, k)| Some((av_name(*i)?, json!(key(*k))))).collect();
    let skills: Vec<Value> = records(b"SKIL").into_iter().filter_map(|(_, r)| {
        let index = u32_at(r.first(b"INDX")?, 0)?;
        let data = r.first(b"DATA")?;
        let (_, _, display) = ACTOR_VALUES.iter().find(|(i, ..)| *i == index)?;
        Some(json!({
            "name": av_name(index)?, "display_name": display, "actor_value": index,
            "attribute": ATTRIBUTES.get(u32_at(data, 4)? as usize)?, "specialization": SPECIALIZATIONS.get(u32_at(data, 8)? as usize)?,
            "use_values": [f32_at(data, 12)?, f32_at(data, 16)?], "description": text(&r, b"DESC"),
            "mastery": [text(&r, b"ANAM"), text(&r, b"JNAM"), text(&r, b"ENAM"), text(&r, b"MNAM")],
        }))
    }).collect();
    let classes: Vec<Value> = records(b"CLAS").into_iter().filter_map(|(raw, r)| {
        let data = r.first(b"DATA")?;
        let majors: Option<Vec<String>> = (0..7).map(|i| av_name(u32_at(data, 12 + 4 * i)?)).collect();
        Some(json!({
            "form": mapped(raw), "editor_id": text(&r, b"EDID"), "name": text(&r, b"FULL"), "description": text(&r, b"DESC"), "icon": text(&r, b"ICON"),
            "playable": u32_at(data, 40)? & CLASS_PLAYABLE != 0, "specialization": SPECIALIZATIONS.get(u32_at(data, 8)? as usize)?,
            "attributes": [ATTRIBUTES.get(u32_at(data, 0)? as usize)?, ATTRIBUTES.get(u32_at(data, 4)? as usize)?], "major_skills": majors?,
        }))
    }).collect();
    let birthsigns: Vec<Value> = records(b"BSGN").into_iter().map(|(_, r)| json!({
        "editor_id": text(&r, b"EDID"), "name": text(&r, b"FULL"), "description": text(&r, b"DESC"), "icon": text(&r, b"ICON"), "spells": spells(&r),
    })).collect();
    let races: Vec<Value> = records(b"RACE").into_iter().filter_map(|(raw, r)| {
        let data = r.first(b"DATA")?;
        let attributes = r.first(b"ATTR").filter(|a| a.len() == 16)?;
        let bonuses: Vec<Value> = data.get(..14)?.chunks(2).filter_map(|p| Some(json!({ "skill": av_name(u32::from(p[0]))?, "bonus": p[1] }))).collect();
        Some(json!({
            "form": mapped(raw), "editor_id": text(&r, b"EDID"), "name": text(&r, b"FULL"),
            "playable": u32_at(data, 32)? & RACE_PLAYABLE != 0, "skill_bonuses": bonuses,
            "attributes": { "male": &attributes[..8], "female": &attributes[8..] }, "spells": spells(&r),
        }))
    }).collect();
    // ARMO `BMDT` general flags (byte 2) 0x80: Heavy Armor trains Heavy Armor, the rest Light Armor (CLOT trains none).
    let (heavy, light): (Vec<_>, Vec<_>) = records(b"ARMO").into_iter()
        .filter_map(|(raw, r)| Some((mapped(raw)?, r.first(b"BMDT")?.get(2)? & 0x80 != 0)))
        .partition(|(_, heavy)| *heavy);
    let armor = json!({ "heavy": heavy.into_iter().map(|(k, _)| k).collect::<Vec<_>>(), "light": light.into_iter().map(|(k, _)| k).collect::<Vec<_>>() });
    serde_json::to_vec_pretty(&json!({ "version": 1, "actor_values": actor_values, "armor": armor, "skills": skills, "classes": classes, "birthsigns": birthsigns, "races": races })).ok()
}

fn avif(key: FormKey, editor_id: &str, name: &str, description: &str) -> Generated {
    let mut edid = editor_id.as_bytes().to_vec();
    edid.push(0);
    let mut subs = vec![Sub { sig: *b"EDID", data: edid }];
    let mut kinds = vec![Kind::Str];
    let mut sites = Vec::new();
    for (sig, text) in [(*b"FULL", name), (*b"DESC", description)] {
        if text.is_empty() { continue; }
        sites.push(Site { sub: subs.len() as u32, off: 0, kind: SiteKind::LStr(LStr::Text(text.into())) });
        subs.push(Sub { sig, data: vec![0; 4] });
        kinds.push(Kind::LStr);
    }
    Generated { trec: TRec { sig: *b"AVIF", key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites, warnings: Vec::new() }, kinds }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_attribute_resource_and_skill_has_one_avif() {
        assert_eq!(ACTOR_VALUES.len(), 8 + 2 + SKILL_COUNT as usize);
        assert_eq!(name(FIRST_SKILL), Some("Armorer"));
        assert_eq!(name(FIRST_SKILL + SKILL_COUNT - 1), Some("Speechcraft"));
        assert_eq!(index_of("handtohand"), Some(17));
        assert_eq!(name(8), None, "Health stays FO4 Health");
        let g = avif(FormKey { plugin: 1, local: 0x900 }, "B21_OB_Blade", "Blade", "Swords.");
        assert_eq!(g.trec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"FULL", *b"DESC"]);
        assert_eq!(g.kinds, [Kind::Str, Kind::LStr, Kind::LStr]);
    }
}
