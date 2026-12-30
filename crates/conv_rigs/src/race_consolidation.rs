//! FNV/FO3 creatures share one RACE per creature family, as FO4 ships one DeathclawRace for every deathclaw.
//!
//! The emitter projects one RACE (+ BPTD) per source CREA. This pass folds the RACEs of one family (same
//! source skeleton path, FO3 and FNV alike, same Flies flag, same door ability) into one canonical RACE and
//! moves the per-creature values onto each NPC_ the way vanilla splits them: skin on NPC_ WNAM, health and
//! unarmed damage in NPC_ PRPS (the shared unarmed WEAP keeps damage 0 like `UnarmedDeathclaw`), the race XP
//! as the NPC_ XP offset, the race height as NPC_ Height Min/Max, an attack that applies a hit effect as the NPC_'s own
//! ATKD row (FO4 fills an actor's attacks from its ATKR race only where it has no row of its own). The family
//! RACE carries the union of its members' attacks, keywords, equip slots and per-creature permissions (dialogue,
//! pickpocket, knockdown immunity, tilt). FO4 keeps "Can't Open Doors" on the RACE only, so a creature that opens doors among ones
//! that do not (Cheyenne among the wild dogs) gets a `_Doors` family of its own. Orphaned BPTDs are dropped,
//! content-identical ARMA/ARMO are shared, and unarmed WEAPs no record names are dropped while
//! content-identical ones are shared, as Fallout4.esm shares UnarmedDeathclaw.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::corpus::Fo4RaceFlag;
use super::movement_types::{FO4_FLYING_MOVEMENT_TYPES, FO4_GROUND_MOVEMENT_TYPES};
use super::record_batch::CreatureRecordFamilyBatch;
use crate::ids::{FormKey, SubrecordSig};
use crate::record::{FieldEntry, FieldValue, Record};
use crate::sym::StringInterner;

const FALLOUT4_MASTER: &str = "Fallout4.esm";
const HEALTH_ACTOR_VALUE: u32 = 0x0002D4;
const UNARMED_DAMAGE_ACTOR_VALUE: u32 = 0x0002DF;
pub const SPEED_MULT_ACTOR_VALUE: u32 = 0x0002DA;
const SKELETON_NAMESPACE_PREFIX: &str = "actors\\fnvfo3creature_";

/// Record position inside `families`: (family, closure, record).
type At = (usize, usize, usize);

struct RaceMember {
    at: At,
    local: u32,
    game: String,
    attack_count: usize,
    has_unarmed: bool,
}

#[derive(Clone, Copy, Default)]
struct RaceTraits {
    height: Option<f32>,
    xp: Option<i64>,
    health: Option<f32>,
    unarmed_damage: Option<f32>,
    speed_mult: Option<f32>,
}

/// Family RACEs and NPC_ splits for FNV/FO3 closures. Oblivion closures only lose their repeated and unnamed unarmed
/// WEAPs; Skyrim's are untouched.
pub fn consolidate_legacy_creature_races(families: &mut [CreatureRecordFamilyBatch], interner: &StringInterner) {
    prune_unarmed_weapons(families);
    let groups = family_race_groups(families, interner);
    if groups.is_empty() {
        return;
    }
    let mut index = HashMap::<u32, At>::new();
    for (fi, family) in families.iter().enumerate() {
        for (ci, closure) in family.closures.iter().enumerate() {
            for (ri, record) in closure.closure.records.iter().enumerate() {
                index.insert(record.form_key.local, (fi, ci, ri));
            }
        }
    }
    let record_at = |families: &[CreatureRecordFamilyBatch], (fi, ci, ri): At| families[fi].closures[ci].closure.records[ri].clone();

    let mut traits = HashMap::<u32, RaceTraits>::new();
    let mut hit_effect_attacks = HashMap::<u32, Vec<FieldEntry>>::new();
    let mut remap = HashMap::<u32, FormKey>::new();
    let mut family_weapons = Vec::new();
    for (slug, mut members) in groups {
        members.sort_by_key(|member| (member.game != "fnv", !member.has_unarmed, std::cmp::Reverse(member.attack_count), member.local));
        let canonical_run = forward_run_speed(&record_at(families, members[0].at), families, &index);
        for member in &members {
            let race = record_at(families, member.at);
            let unarmed_damage = form_value(&race, "UNWP")
                .and_then(|weapon| index.get(&weapon.local))
                .and_then(|at| struct_num(field(&record_at(families, *at), "DNAM")?, "damage_base", Num::Unsigned, interner));
            traits.insert(member.local, RaceTraits {
                height: field(&race, "DATA").and_then(|data| struct_num(data, "male_height", Num::F32, interner)).map(|value| value as f32),
                xp: field(&race, "DATA").and_then(|data| struct_num(data, "xp_value", Num::Signed, interner)).map(|value| value as i64),
                health: property(&race, HEALTH_ACTOR_VALUE, interner),
                unarmed_damage: unarmed_damage.map(|value| value as f32),
                speed_mult: family_speed_mult(forward_run_speed(&race, families, &index), canonical_run),
            });
            hit_effect_attacks.insert(member.local, attack_rows(&race).into_iter().filter(|row| attack_spell(&row[0], interner).is_some()).flatten().collect());
        }
        let canonical = &members[0];
        let others = members[1..].iter().map(|member| record_at(families, member.at)).collect::<Vec<_>>();
        let (fi, ci, ri) = canonical.at;
        let race = &mut families[fi].closures[ci].closure.records[ri];
        merge_family_race(race, &others, &slug, interner);
        clear_attack_spells(race, interner);
        for member in &members[1..] {
            remap.insert(member.local, race.form_key);
        }
        family_weapons.extend(form_value(race, "UNWP").and_then(|weapon| index.get(&weapon.local)).copied());
    }
    // Only once every member's damage is read: a later family's member may share this weapon.
    for (wf, wc, wr) in family_weapons {
        set_struct_num(&mut families[wf].closures[wc].closure.records[wr], "DNAM", "damage_base", 0.0, interner);
    }

    let fallout4 = interner.intern(FALLOUT4_MASTER);
    for family in families.iter_mut() {
        for closure in &mut family.closures {
            for record in closure.closure.records.iter_mut().filter(|record| record.sig.as_str() == "NPC_") {
                if let Some(race) = form_value(record, "RNAM").and_then(|race| traits.get(&race.local)) {
                    move_traits_to_npc(record, *race, fallout4, interner);
                }
                let attacks = form_value(record, "RNAM").and_then(|race| hit_effect_attacks.get(&race.local));
                if let (Some(attacks), Some(at)) = (attacks, record.fields.iter().position(|entry| entry.sig.as_str() == "ATKR")) {
                    record.fields.insert_many(at + 1, attacks.iter().cloned());
                }
            }
        }
    }
    apply_remap(families, &remap, interner);

    let referenced = referenced_locals(families);
    remove_records(families, |record| matches!(record.sig.as_str(), "BPTD" | "WEAP") && !referenced.contains(&record.form_key.local));
    for signature in ["ARMA", "ARMO", "WEAP"] {
        let shared = shared_identical_records(families, signature);
        apply_remap(families, &shared, interner);
    }
    let mut records = families.iter_mut()
        .flat_map(|family| family.closures.iter_mut())
        .filter(|closure| is_legacy(&closure.source_primary_identity.namespace))
        .flat_map(|closure| closure.closure.records.iter_mut())
        .collect::<Vec<_>>();
    separate_skin_part_slots(&mut records);
}

/// A FNV/FO3 creature is several NIFs (body, screen, weapons) that all render, but FO4 keeps one ARMA per biped slot and at
/// equal priority the first stays (`BipedAnim::SetBipedPart`). Each part of a skin needs its own slot. ARMAs are shared
/// between skins by now, so slots are coloured per ARMA; the part in the most skins takes BODY.
pub(crate) fn separate_skin_part_slots(records: &mut [&mut Record]) {
    const FIRST_FREE_SLOT_BIT: u32 = 3; // 33 BODY, then 34..61, then 30..32
    let skins = records.iter().filter(|record| record.sig.as_str() == "ARMO").map(|skin| {
        skin.fields.iter().filter(|entry| entry.sig.as_str() == "MODL").filter_map(|entry| match entry.value {
            FieldValue::FormKey(form_key) => Some(form_key.local),
            _ => None,
        }).collect::<Vec<_>>()
    }).collect::<Vec<_>>();
    let mut uses = BTreeMap::<u32, usize>::new();
    for part in skins.iter().flatten() {
        *uses.entry(*part).or_default() += 1;
    }
    let mut order = uses.keys().copied().collect::<Vec<_>>();
    order.sort_by_key(|part| std::cmp::Reverse(uses[part]));
    let mut slots = BTreeMap::<u32, u32>::new();
    for part in order {
        let taken = skins.iter().filter(|skin| skin.contains(&part)).flatten().filter_map(|other| slots.get(other)).fold(0, |all, slot| all | slot);
        let slot = (0..32).map(|offset| 1u32 << ((FIRST_FREE_SLOT_BIT + offset) % 32)).find(|slot| taken & slot == 0).unwrap_or(1 << FIRST_FREE_SLOT_BIT);
        slots.insert(part, slot);
    }
    let mut skins = skins.into_iter();
    for record in records.iter_mut() {
        match record.sig.as_str() {
            "ARMA" => if let Some(slot) = slots.get(&record.form_key.local) {
                set_value(record, "BOD2", FieldValue::Uint(u64::from(*slot)));
            },
            "ARMO" => if let Some(parts) = skins.next() {
                let mask = parts.iter().filter_map(|part| slots.get(part)).fold(0, |all, slot| all | slot);
                if mask != 0 {
                    set_value(record, "BOD2", FieldValue::Uint(u64::from(mask)));
                }
            },
            _ => {}
        }
    }
}

/// Forward run of the race's WKMV, from the generated MOVT's `SPED` or the vanilla table.
fn forward_run_speed(race: &Record, families: &[CreatureRecordFamilyBatch], index: &HashMap<u32, At>) -> Option<f32> {
    let movement = form_value(race, "WKMV")?;
    if movement.plugin == race.form_key.plugin {
        let (fi, ci, ri) = *index.get(&movement.local)?;
        let Some(FieldValue::Bytes(speeds)) = field(&families[fi].closures[ci].closure.records[ri], "SPED") else { return None };
        return Some(f32::from_le_bytes(speeds.get(40..44)?.try_into().ok()?));
    }
    FO4_GROUND_MOVEMENT_TYPES.iter().chain(FO4_FLYING_MOVEMENT_TYPES).find(|entry| entry.0 == movement.local).map(|entry| entry.3)
}

/// The family RACE keeps one MOVT, baked at its canonical member's ACBS speed, so a member's own source speed
/// survives only as this NPC_ SpeedMult ratio.
fn family_speed_mult(member_run: Option<f32>, canonical_run: Option<f32>) -> Option<f32> {
    let percent = 100.0 * member_run? / canonical_run.filter(|run| *run > 0.0)?;
    ((percent - 100.0).abs() > 0.1).then_some(percent)
}

/// Family EditorID slug → its member RACEs, keyed by game-agnostic skeleton path, the Flies flag and door ability.
fn family_race_groups(families: &[CreatureRecordFamilyBatch], interner: &StringInterner) -> Vec<(String, Vec<RaceMember>)> {
    let flies = u64::from(Fo4RaceFlag::Flies.bit());
    let closed = u64::from(Fo4RaceFlag::CantOpenDoors.bit());
    let mut groups = BTreeMap::<(String, bool, bool), Vec<RaceMember>>::new();
    for (fi, family) in families.iter().enumerate() {
        for (ci, closure) in family.closures.iter().enumerate() {
            let game = closure.source_primary_identity.namespace.to_ascii_lowercase();
            if game != "fnv" && game != "fo3" {
                continue;
            }
            for (ri, race) in closure.closure.records.iter().enumerate().filter(|(_, record)| record.sig.as_str() == "RACE") {
                let Some(skeleton) = string_value(race, "ANAM", interner).map(|path| path.to_ascii_lowercase()) else { continue };
                let Some(relative) = skeleton.strip_prefix(SKELETON_NAMESPACE_PREFIX).and_then(|rest| rest.split_once('\\')).map(|(_, path)| path.to_string()) else {
                    continue;
                };
                let bits = field(race, "DATA").and_then(|data| struct_num(data, "flags", Num::Unsigned, interner)).map_or(0, |bits| bits as u64);
                groups.entry((relative, bits & flies != 0, bits & closed == 0)).or_default().push(RaceMember {
                    at: (fi, ci, ri),
                    local: race.form_key.local,
                    game: game.clone(),
                    attack_count: race.fields.iter().filter(|entry| entry.sig.as_str() == "ATKE").count(),
                    has_unarmed: field(race, "UNWP").is_some(),
                });
            }
        }
    }
    let split_by_doors = groups.keys().filter(|(_, _, opens)| !opens).map(|(relative, flying, _)| (relative.clone(), *flying)).collect::<BTreeSet<_>>();
    let mut used = BTreeSet::new();
    groups
        .into_iter()
        .map(|((relative, flying, opens), members)| {
            let doors = opens && split_by_doors.contains(&(relative.clone(), flying));
            let mut slug = format!("{}{}{}", family_slug(&relative), if flying { "_Flying" } else { "" }, if doors { "_Doors" } else { "" });
            if !used.insert(slug.to_ascii_lowercase()) {
                slug = format!("{slug}_{:06X}", members.iter().map(|member| member.local).min().unwrap_or_default());
                used.insert(slug.to_ascii_lowercase());
            }
            (slug, members)
        })
        .collect()
}

/// `creatures\deathclaw\skeleton.nif` → `deathclaw`; `creatures\dog\skeleton_sonicbark.nif` → `dog_skeleton_sonicbark`;
/// `nvdlc01\creatures\hologram\skeleton.nif` → `nvdlc01_hologram`.
pub(crate) fn family_slug(relative_skeleton: &str) -> String {
    let parts = relative_skeleton.split('\\').filter(|part| !part.is_empty()).collect::<Vec<_>>();
    let (file, folders) = parts.split_last().map_or(("", &[][..]), |(file, folders)| (*file, folders));
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    folders
        .iter()
        .copied()
        .filter(|part| !matches!(*part, "creatures" | "characters"))
        .chain((stem != "skeleton").then_some(stem))
        .map(|part| part.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect::<String>())
        .collect::<Vec<_>>()
        .join("_")
}

fn merge_family_race(race: &mut Record, others: &[Record], slug: &str, interner: &StringInterner) {
    let editor_id = string_value(race, "EDID", interner)
        .and_then(|edid| edid.split_once("_Creature_").map(|(prefix, _)| format!("{prefix}_Creature_{slug}_Race")))
        .unwrap_or_else(|| format!("B21_Creature_{slug}_Race"));
    set_string(race, "EDID", &editor_id, interner);
    race.eid = Some(interner.intern(&editor_id));
    for member in ["male_height", "female_height"] {
        set_struct_num(race, "DATA", member, 1.0, interner);
    }
    set_struct_num(race, "DATA", "xp_value", 0.0, interner);
    // FNV/FO3 allow player dialogue, pickpocketing, knockdown immunity and tilt per creature, FO4 per race: the
    // family has each when any member did. Members already agree on doors (family_race_groups splits by them).
    let flags = |record: &Record| field(record, "DATA").and_then(|data| struct_num(data, "flags", Num::Unsigned, interner)).map_or(0, |bits| bits as u64);
    let per_creature = u64::from([Fo4RaceFlag::AllowPcDialogue, Fo4RaceFlag::AllowPickpocket, Fo4RaceFlag::NoKnockdowns, Fo4RaceFlag::TiltFrontBack, Fo4RaceFlag::TiltLeftRight]
        .iter().fold(0, |bits, flag| bits | flag.bit()));
    let members = std::iter::once(&*race).chain(others).map(flags).collect::<Vec<_>>();
    let merged = members.iter().fold(members[0], |bits, member| bits | member & per_creature);
    if merged != members[0] {
        set_struct_num(race, "DATA", "flags", merged as f64, interner);
    }

    let mut keywords = match field(race, "KWDA") {
        Some(FieldValue::List(values)) => values.clone(),
        _ => Vec::new(),
    };
    let mut events = attack_rows(race).into_iter().filter_map(|row| attack_event(&row, interner)).collect::<BTreeSet<_>>();
    let mut new_attacks = Vec::new();
    let mut equip_flags = field(race, "VNAM").and_then(uint);
    let mut slots = slot_rows(race);
    for other in others {
        if let Some(FieldValue::List(values)) = field(other, "KWDA") {
            for value in values {
                if !keywords.contains(value) {
                    keywords.push(value.clone());
                }
            }
        }
        for row in attack_rows(other) {
            if attack_event(&row, interner).is_some_and(|event| events.insert(event)) {
                new_attacks.extend(row);
            }
        }
        if let Some(flags) = field(other, "VNAM").and_then(uint) {
            equip_flags = Some(equip_flags.unwrap_or(0) | flags);
        }
        for slot in slot_rows(other) {
            if !slots.iter().any(|own| own[0].value == slot[0].value) {
                slots.push(slot);
            }
        }
    }
    if field(race, "KWDA").is_some() {
        set_value(race, "KSIZ", FieldValue::Bytes((keywords.len() as u32).to_le_bytes().into_iter().collect()));
        set_value(race, "KWDA", FieldValue::List(keywords));
    }
    if !new_attacks.is_empty() {
        let at = race.fields.iter().rposition(|entry| matches!(entry.sig.as_str(), "ATKD" | "ATKE" | "ATKW")).map(|index| index + 1)
            .or_else(|| race.fields.iter().position(|entry| entry.sig.as_str() == "GNAM"))
            .unwrap_or(race.fields.len());
        race.fields.insert_many(at, new_attacks);
    }
    // VNAM, then QNAM/ZNAM pairs, sit together after the body block; rebuild them from the union in place.
    if let Some(flags) = equip_flags {
        let at = race.fields.iter().position(|entry| matches!(entry.sig.as_str(), "VNAM" | "QNAM" | "ZNAM"))
            .or_else(|| race.fields.iter().position(|entry| matches!(entry.sig.as_str(), "UNWP" | "WKMV" | "FLMV")))
            .unwrap_or(race.fields.len());
        race.fields.retain(|entry| !matches!(entry.sig.as_str(), "VNAM" | "QNAM" | "ZNAM"));
        let at = at.min(race.fields.len());
        let block = std::iter::once(entry("VNAM", FieldValue::Bytes((flags as u32).to_le_bytes().into_iter().collect()))).chain(slots.into_iter().flatten()).collect::<Vec<_>>();
        race.fields.insert_many(at, block);
    }
}

/// ATKD with its ATKE and optional ATKW.
fn attack_rows(race: &Record) -> Vec<Vec<FieldEntry>> {
    let mut rows = Vec::<Vec<FieldEntry>>::new();
    for entry in &race.fields {
        match entry.sig.as_str() {
            "ATKD" => rows.push(vec![entry.clone()]),
            "ATKE" | "ATKW" => {
                if let Some(row) = rows.last_mut() {
                    row.push(entry.clone());
                }
            }
            _ => {}
        }
    }
    rows
}

fn attack_event(row: &[FieldEntry], interner: &StringInterner) -> Option<String> {
    row.iter().find(|entry| entry.sig.as_str() == "ATKE").and_then(|entry| match entry.value {
        FieldValue::String(value) => interner.resolve(value).map(str::to_ascii_lowercase),
        _ => None,
    })
}

fn attack_spell(attack: &FieldEntry, interner: &StringInterner) -> Option<FormKey> {
    match struct_member(&attack.value, "attack_spell", interner) {
        Some(FieldValue::FormKey(spell)) if spell.local != 0 => Some(*spell),
        _ => None,
    }
}

fn clear_attack_spells(race: &mut Record, interner: &StringInterner) {
    for attack in race.fields.iter_mut().filter(|entry| entry.sig.as_str() == "ATKD") {
        if attack_spell(attack, interner).is_none() {
            continue;
        }
        if let FieldValue::Struct(members) = &mut attack.value
            && let Some((_, spell)) = members.iter_mut().find(|(key, _)| interner.resolve(*key) == Some("attack_spell"))
        {
            *spell = FieldValue::Bytes([0; 4].into_iter().collect());
        }
    }
}

/// QNAM with its ZNAM node.
fn slot_rows(race: &Record) -> Vec<Vec<FieldEntry>> {
    let mut rows = Vec::<Vec<FieldEntry>>::new();
    for entry in &race.fields {
        match entry.sig.as_str() {
            "QNAM" => rows.push(vec![entry.clone()]),
            "ZNAM" => {
                if let Some(row) = rows.last_mut() {
                    row.push(entry.clone());
                }
            }
            _ => {}
        }
    }
    rows
}

fn move_traits_to_npc(npc: &mut Record, traits: RaceTraits, fallout4: crate::sym::Sym, interner: &StringInterner) {
    if let Some(xp) = traits.xp.filter(|xp| *xp != 0) {
        let offset = field(npc, "ACBS").and_then(|acbs| struct_num(acbs, "xp_value_offset", Num::Signed, interner)).unwrap_or(0.0) as i64;
        set_struct_num(npc, "ACBS", "xp_value_offset", (offset + xp).clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as f64, interner);
    }
    let rows = [(HEALTH_ACTOR_VALUE, traits.health), (UNARMED_DAMAGE_ACTOR_VALUE, traits.unarmed_damage), (SPEED_MULT_ACTOR_VALUE, traits.speed_mult)]
        .into_iter()
        .filter_map(|(actor_value, value)| Some((actor_value, value?)));
    upsert_npc_properties(npc, rows, fallout4, interner);
    if let Some(height) = traits.height.filter(|height| (height - 1.0).abs() > 1e-6) {
        let at = npc.fields.iter().rposition(|entry| matches!(entry.sig.as_str(), "DNAM" | "PNAM" | "HCLF" | "BCLF" | "ZNAM" | "GNAM" | "NAM5"))
            .map_or(npc.fields.len(), |index| index + 1);
        npc.fields.insert_many(at, [entry("NAM6", FieldValue::Float(height)), entry("NAM4", FieldValue::Float(height))]);
    }
}

pub fn npc_has_property(npc: &Record, actor_value: u32, interner: &StringInterner) -> bool {
    match field(npc, "PRPS") {
        Some(FieldValue::List(rows)) => rows.iter().any(|row| matches!(struct_member(row, "properties_actor_value", interner), Some(FieldValue::FormKey(key)) if key.local == actor_value)),
        // A built plugin's sheet decodes as raw rows; Fallout4.esm is master 0 of every FO4 target.
        Some(FieldValue::Bytes(rows)) => rows.chunks_exact(8).any(|row| row[..4] == actor_value.to_le_bytes()),
        _ => false,
    }
}

/// Appends Fallout4.esm actor-value rows to the NPC_'s PRPS, creating it in FO4 subrecord order.
pub fn upsert_npc_properties(npc: &mut Record, rows: impl IntoIterator<Item = (u32, f32)>, fallout4: crate::sym::Sym, interner: &StringInterner) {
    let rows = rows.into_iter().collect::<Vec<_>>();
    if let Some(FieldValue::Bytes(existing)) = npc.fields.iter_mut().find(|entry| entry.sig.as_str() == "PRPS").map(|entry| &mut entry.value) {
        for (actor_value, value) in rows {
            existing.extend_from_slice(&actor_value.to_le_bytes());
            existing.extend_from_slice(&value.to_le_bytes());
        }
        return;
    }
    let mut rows = rows
        .into_iter()
        .map(|(actor_value, value)| {
            FieldValue::Struct(vec![
                (interner.intern("properties_actor_value"), FieldValue::FormKey(FormKey { local: actor_value, plugin: fallout4 })),
                (interner.intern("properties_value"), FieldValue::Float(value)),
            ])
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return;
    }
    if let Some(existing) = npc.fields.iter_mut().find(|entry| entry.sig.as_str() == "PRPS") {
        if let FieldValue::List(existing) = &mut existing.value {
            existing.append(&mut rows);
        }
        return;
    }
    let at = npc.fields.iter().rposition(|entry| matches!(entry.sig.as_str(), "RNAM" | "SPCT" | "SPLO" | "WNAM" | "ATKR" | "ATKD" | "ATKE" | "ATKW" | "PRKZ" | "PRKR"))
        .map_or(npc.fields.len(), |index| index + 1);
    npc.fields.insert(at, entry("PRPS", FieldValue::List(rows)));
}

/// Content-identical records of `signature` (EditorID aside) in FNV/FO3 closures share the lowest form id.
fn shared_identical_records(families: &[CreatureRecordFamilyBatch], signature: &str) -> HashMap<u32, FormKey> {
    let mut first = HashMap::<String, FormKey>::new();
    let mut candidates = Vec::new();
    for family in families.iter() {
        for closure in family.closures.iter().filter(|closure| is_legacy(&closure.source_primary_identity.namespace)) {
            for record in closure.closure.records.iter().filter(|record| record.sig.as_str() == signature) {
                let content = record.fields.iter().filter(|entry| entry.sig.as_str() != "EDID").map(|entry| format!("{:?}", entry)).collect::<String>();
                candidates.push((record.form_key, content));
            }
        }
    }
    candidates.sort_by_key(|(form_key, _)| form_key.local);
    let mut remap = HashMap::new();
    for (form_key, content) in candidates {
        match first.get(&content) {
            Some(keeper) => {
                remap.insert(form_key.local, *keeper);
            }
            None => {
                first.insert(content, form_key);
            }
        }
    }
    remap
}

/// A natural attack's WEAP is keyed by its values (`WEAP.creature_unarmed_shared`), so every closure whose
/// creature has that attack carries the same record: the first copy stays. FO4 attacks with the RACE's UNWP
/// alone, so a WEAP no record names goes. Differing records under one id are left for the batch to reject.
fn prune_unarmed_weapons(families: &mut [CreatureRecordFamilyBatch]) {
    let named = referenced_locals(families);
    let mut first = HashMap::<u32, At>::new();
    let mut pruned = BTreeSet::<At>::new();
    for (fi, family) in families.iter().enumerate() {
        for (ci, closure) in family.closures.iter().enumerate() {
            if !is_legacy(&closure.source_primary_identity.namespace) && !closure.source_primary_identity.namespace.eq_ignore_ascii_case("oblivion") {
                continue;
            }
            for (ri, record) in closure.closure.records.iter().enumerate().filter(|(_, record)| record.sig.as_str() == "WEAP") {
                match first.get(&record.form_key.local) {
                    _ if !named.contains(&record.form_key.local) => {
                        pruned.insert((fi, ci, ri));
                    }
                    None => {
                        first.insert(record.form_key.local, (fi, ci, ri));
                    }
                    Some(&(f, c, r)) if families[f].closures[c].closure.records[r].fields == record.fields => {
                        pruned.insert((fi, ci, ri));
                    }
                    Some(_) => {}
                }
            }
        }
    }
    for (fi, family) in families.iter_mut().enumerate() {
        for (ci, closure) in family.closures.iter_mut().enumerate() {
            let mut ri = 0;
            closure.closure.records.retain(|_| {
                ri += 1;
                !pruned.contains(&(fi, ci, ri - 1))
            });
        }
    }
}

fn is_legacy(namespace: &str) -> bool {
    namespace.eq_ignore_ascii_case("fnv") || namespace.eq_ignore_ascii_case("fo3")
}

/// Points every reference at the kept record and drops the folded ones with their projected identities.
fn apply_remap(families: &mut [CreatureRecordFamilyBatch], remap: &HashMap<u32, FormKey>, interner: &StringInterner) {
    if remap.is_empty() {
        return;
    }
    let target = families.iter().flat_map(|family| family.closures.first()).map(|closure| interner.intern(&closure.closure.target_plugin)).next();
    let Some(target) = target else { return };
    remove_records(families, |record| record.form_key.plugin == target && remap.contains_key(&record.form_key.local));
    for family in families.iter_mut() {
        for closure in &mut family.closures {
            for record in &mut closure.closure.records {
                for entry in record.fields.iter_mut() {
                    remap_value(&mut entry.value, target, remap);
                }
            }
            for reference in &mut closure.required_target_records {
                if reference.form_key.plugin.eq_ignore_ascii_case(&closure.closure.target_plugin)
                    && let Some(kept) = remap.get(&reference.form_key.local)
                {
                    reference.form_key.local = kept.local;
                }
            }
            closure.required_target_records.dedup();
        }
    }
}

fn remap_value(value: &mut FieldValue, target: crate::sym::Sym, remap: &HashMap<u32, FormKey>) {
    match value {
        FieldValue::FormKey(form_key) if form_key.plugin == target => {
            if let Some(kept) = remap.get(&form_key.local) {
                *form_key = *kept;
            }
        }
        FieldValue::List(values) => values.iter_mut().for_each(|value| remap_value(value, target, remap)),
        FieldValue::Struct(members) => members.iter_mut().for_each(|(_, value)| remap_value(value, target, remap)),
        _ => {}
    }
}

fn remove_records(families: &mut [CreatureRecordFamilyBatch], drop: impl Fn(&Record) -> bool) {
    for family in families.iter_mut() {
        for closure in family.closures.iter_mut().filter(|closure| is_legacy(&closure.source_primary_identity.namespace)) {
            let removed = closure.closure.records.iter().filter(|record| drop(record)).map(|record| record.form_key.local).collect::<BTreeSet<_>>();
            if removed.is_empty() {
                continue;
            }
            closure.closure.records.retain(|record| !removed.contains(&record.form_key.local));
            closure.projected_identities.retain(|identity| identity.primary || !removed.contains(&identity.target_form_key.local));
        }
    }
}

fn referenced_locals(families: &[CreatureRecordFamilyBatch]) -> BTreeSet<u32> {
    fn walk(value: &FieldValue, out: &mut BTreeSet<u32>) {
        match value {
            FieldValue::FormKey(form_key) => {
                out.insert(form_key.local);
            }
            FieldValue::List(values) => values.iter().for_each(|value| walk(value, out)),
            FieldValue::Struct(members) => members.iter().for_each(|(_, value)| walk(value, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    for family in families {
        for closure in &family.closures {
            for record in &closure.closure.records {
                record.fields.iter().for_each(|entry| walk(&entry.value, &mut out));
            }
            out.extend(closure.required_target_records.iter().map(|reference| reference.form_key.local));
        }
    }
    out
}

fn property(record: &Record, actor_value: u32, interner: &StringInterner) -> Option<f32> {
    let Some(FieldValue::List(rows)) = field(record, "PRPS") else { return None };
    rows.iter().find_map(|row| {
        let FieldValue::FormKey(key) = struct_member(row, "properties_actor_value", interner)? else { return None };
        (key.local == actor_value).then(|| struct_num(row, "properties_value", Num::F32, interner)).flatten().map(|value| value as f32)
    })
}

fn entry(signature: &str, value: FieldValue) -> FieldEntry {
    FieldEntry { sig: SubrecordSig::from_str(signature).expect("static subrecord signature"), value }
}

fn field<'a>(record: &'a Record, signature: &str) -> Option<&'a FieldValue> {
    record.fields.iter().find(|entry| entry.sig.as_str() == signature).map(|entry| &entry.value)
}

fn form_value(record: &Record, signature: &str) -> Option<FormKey> {
    match field(record, signature)? {
        FieldValue::FormKey(form_key) => Some(*form_key),
        _ => None,
    }
}

fn string_value<'a>(record: &Record, signature: &str, interner: &'a StringInterner) -> Option<&'a str> {
    match field(record, signature)? {
        FieldValue::String(value) => interner.resolve(*value),
        _ => None,
    }
}

fn set_value(record: &mut Record, signature: &str, value: FieldValue) {
    if let Some(entry) = record.fields.iter_mut().find(|entry| entry.sig.as_str() == signature) {
        entry.value = value;
    }
}

fn set_string(record: &mut Record, signature: &str, value: &str, interner: &StringInterner) {
    set_value(record, signature, FieldValue::String(interner.intern(value)));
}

fn uint(value: &FieldValue) -> Option<u64> {
    number(value, Num::Unsigned).map(|value| value as u64)
}

/// How a numeric member reads: typed as emitted, or as its codec's little-endian bytes after target normalization.
#[derive(Clone, Copy)]
enum Num {
    F32,
    Signed,
    Unsigned,
}

fn number(value: &FieldValue, kind: Num) -> Option<f64> {
    match (value, kind) {
        (FieldValue::Float(value), _) => Some(f64::from(*value)),
        (FieldValue::Uint(value), _) => Some(*value as f64),
        (FieldValue::Int(value), _) => Some(*value as f64),
        (FieldValue::Bytes(bytes), Num::F32) => Some(f64::from(f32::from_le_bytes(bytes.as_slice().try_into().ok()?))),
        (FieldValue::Bytes(bytes), Num::Signed) => Some(match bytes.len() {
            1 => f64::from(bytes[0] as i8),
            2 => f64::from(i16::from_le_bytes([bytes[0], bytes[1]])),
            4 => f64::from(i32::from_le_bytes(bytes.as_slice().try_into().ok()?)),
            _ => return None,
        }),
        (FieldValue::Bytes(bytes), Num::Unsigned) => Some(match bytes.len() {
            1 => f64::from(bytes[0]),
            2 => f64::from(u16::from_le_bytes([bytes[0], bytes[1]])),
            4 => f64::from(u32::from_le_bytes(bytes.as_slice().try_into().ok()?)),
            _ => return None,
        }),
        _ => None,
    }
}

/// `value` in the representation `like` already has: typed, or little-endian bytes of the same width.
fn number_like(like: &FieldValue, value: f64, float: bool) -> Option<FieldValue> {
    Some(match like {
        FieldValue::Float(_) => FieldValue::Float(value as f32),
        FieldValue::Uint(_) => FieldValue::Uint(value as u64),
        FieldValue::Int(_) => FieldValue::Int(value as i64),
        FieldValue::Bytes(bytes) if float && bytes.len() == 4 => FieldValue::Bytes((value as f32).to_le_bytes().into_iter().collect()),
        FieldValue::Bytes(bytes) if bytes.len() <= 8 => FieldValue::Bytes((value as i64).to_le_bytes()[..bytes.len()].iter().copied().collect()),
        _ => return None,
    })
}

fn struct_member<'a>(value: &'a FieldValue, name: &str, interner: &StringInterner) -> Option<&'a FieldValue> {
    let FieldValue::Struct(members) = value else { return None };
    members.iter().find(|(key, _)| interner.resolve(*key) == Some(name)).map(|(_, value)| value)
}

fn struct_num(value: &FieldValue, name: &str, kind: Num, interner: &StringInterner) -> Option<f64> {
    number(struct_member(value, name, interner)?, kind)
}

fn set_struct_num(record: &mut Record, signature: &str, name: &str, value: f64, interner: &StringInterner) {
    let float = matches!(name, "male_height" | "female_height");
    for entry in record.fields.iter_mut().filter(|entry| entry.sig.as_str() == signature) {
        if let FieldValue::Struct(members) = &mut entry.value
            && let Some((_, slot)) = members.iter_mut().find(|(key, _)| interner.resolve(*key) == Some(name))
        {
            if let Some(encoded) = number_like(slot, value, float) {
                *slot = encoded;
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SigCode;

    const BODY: u64 = 1 << 3;

    fn record(signature: &str, local: u32, fields: Vec<FieldEntry>, interner: &StringInterner) -> Record {
        let mut record = Record::new(SigCode::from_str(signature).unwrap(), FormKey { plugin: interner.intern("T.esm"), local });
        record.fields = fields.into_iter().collect();
        record
    }

    fn skin(local: u32, parts: &[u32], interner: &StringInterner) -> Record {
        let plugin = interner.intern("T.esm");
        let mut fields = vec![entry("BOD2", FieldValue::Uint(BODY))];
        fields.extend(parts.iter().map(|part| entry("MODL", FieldValue::FormKey(FormKey { plugin, local: *part }))));
        record("ARMO", local, fields, interner)
    }

    fn bod2(record: &Record) -> u64 {
        match field(record, "BOD2") {
            Some(FieldValue::Uint(value)) => *value,
            other => panic!("BOD2 {other:?}"),
        }
    }

    #[test]
    fn a_family_race_allows_pc_dialogue_when_any_member_did() {
        let interner = StringInterner::new();
        let (walks, talks) = (u64::from(Fo4RaceFlag::Walks.bit()), u64::from(Fo4RaceFlag::AllowPcDialogue.bit() | Fo4RaceFlag::AllowPickpocket.bit()));
        // The emitter hands DATA over target-normalized: flags are four little-endian bytes.
        let race = |local, flags: u64| record("RACE", local, vec![entry("DATA", FieldValue::Struct(vec![(interner.intern("flags"), FieldValue::Bytes((flags as u32).to_le_bytes().into_iter().collect()))]))], &interner);
        let flags = |race: &Record| struct_num(field(race, "DATA").unwrap(), "flags", Num::Unsigned, &interner).unwrap() as u64;

        // The canonical securitron is a hostile one; Victor, folded into it, carries the source flag.
        let mut family = race(1, walks);
        merge_family_race(&mut family, &[race(2, walks | talks)], "nvsecuritron", &interner);
        assert_eq!(flags(&family), walks | talks);

        let mut silent = race(3, walks);
        merge_family_race(&mut silent, &[race(4, walks)], "deathclaw", &interner);
        assert_eq!(flags(&silent), walks, "a family with no talking member stays closed");
    }

    /// FNV GSCheyenne (10588D) opens doors, the wild dogs do not; FO4 reads "Can't Open Doors" only off the RACE, so a
    /// shared dog RACE kept her in the Prospector Saloon when VCG02 sent her outside.
    #[test]
    fn a_door_opening_creature_gets_its_own_family_race() {
        let interner = StringInterner::new();
        let closed = u64::from(Fo4RaceFlag::CantOpenDoors.bit());
        let race = |local: u32, skeleton: &str, flags: u64| {
            let flags = FieldValue::Bytes((flags as u32).to_le_bytes().into_iter().collect());
            record("RACE", local, vec![
                entry("ANAM", FieldValue::String(interner.intern(&format!("{SKELETON_NAMESPACE_PREFIX}fnv\\{skeleton}")))),
                entry("DATA", FieldValue::Struct(vec![(interner.intern("flags"), flags)])),
            ], &interner)
        };
        let records = vec![
            race(1, "creatures\\dog\\skeleton.nif", closed),
            race(2, "creatures\\dog\\skeleton.nif", closed),
            race(3, "creatures\\dog\\skeleton.nif", 0),
            race(4, "creatures\\deathclaw\\skeleton.nif", 0),
        ];
        let identity = crate::SourceCreatureIdentity { namespace: "fnv".into(), plugin: "FalloutNV.esm".into(), local_form_id: 1 };
        let families = [CreatureRecordFamilyBatch {
            family_id: "f".into(),
            closures: vec![crate::CreatureRecordProjectionClosure {
                equipment_slots: Vec::new(),
                npc_scripts: Vec::new(),
                source_primary_identity: identity,
                projected_identities: Vec::new(),
                required_target_records: Vec::new(),
                closure: crate::CreatureRecordClosure { target_plugin: "T.esm".into(), records },
            }],
            primary_mappings: Vec::new(),
        }];
        let groups = family_race_groups(&families, &interner)
            .into_iter()
            .map(|(slug, members)| (slug, members.iter().map(|member| member.local).collect::<Vec<_>>()))
            .collect::<Vec<_>>();
        assert_eq!(groups, [
            ("deathclaw".to_string(), vec![4]),
            ("dog".to_string(), vec![1, 2]),
            ("dog_Doors".to_string(), vec![3]),
        ], "a family whose members all open doors keeps its plain name");
    }

    #[test]
    fn every_part_of_a_multipart_skin_gets_its_own_biped_slot() {
        let interner = StringInterner::new();
        // 0xA is in all three skins (the securitron body), 0xB/0xC only in one each, as the screens are.
        let mut armas = [0xA, 0xB, 0xC, 0xD].map(|local| record("ARMA", local, vec![entry("BOD2", FieldValue::Uint(BODY))], &interner));
        let mut skins = [skin(1, &[0xB, 0xA, 0xC], &interner), skin(2, &[0xA, 0xD], &interner), skin(3, &[0xA], &interner)];
        let mut records = armas.iter_mut().chain(skins.iter_mut()).collect::<Vec<_>>();
        separate_skin_part_slots(&mut records);

        assert_eq!(bod2(&armas[0]), BODY, "the shared body keeps BODY");
        for part in &armas[1..] {
            assert_ne!(bod2(part), BODY, "a part on BODY would lose to the first ARMA");
        }
        let first = [0, 1, 2].map(|index| bod2(&armas[index]));
        assert_eq!(first.iter().copied().collect::<BTreeSet<_>>().len(), 3, "parts of one skin must not share a slot");
        assert_eq!(bod2(&skins[0]), first[0] | first[1] | first[2], "the ARMO mask is the union of its parts");
        assert_eq!(bod2(&skins[1]), first[0] | bod2(&armas[3]));
        assert_eq!(bod2(&skins[2]), BODY, "a single-part skin stays on BODY");
    }
}
