//! An actor is a creature when `ActorTypeCreature` (`Fallout4.esm:013795`) is in its own KWDA or its race's;
//! keywords match on the low 24 bits. A traits-template NPC (ACBS `UseTraits`) takes its race from TPLT, so
//! the template chain is followed (NPC_ recursively, RACE by keyword, LVLN when any entry is a creature).
//! Only target records resolve, so an unresolved race is `Unknown` and the NPC is left alone.

use conv_core::plugin::Rec;
use conv_core::world::World;

use super::{LVLN, NPC_, RACE, u16_at, u32_at};

pub const ACTOR_TYPE_CREATURE: u32 = 0x013795;
pub const ACTOR_TYPE_NPC: u32 = 0x013794;
pub const ACTOR_TYPE_SUPER_MUTANT: u32 = 0x06D7B6;
/// FO76-local `ActorTypeHumanlike` (`SeventySix.esm:5F1198`); whole-plugin runs keep local ids.
pub const ACTOR_TYPE_HUMANLIKE: u32 = 0x5F1198;

const ACBS_TEMPLATE_FLAGS: usize = 14;
const USE_TRAITS: u16 = 0x0001;
const MAX_TEMPLATE_DEPTH: u32 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Creature,
    NotCreature,
    Unknown,
}

pub fn keywords(rec: &Rec) -> impl Iterator<Item = u32> + '_ {
    rec.subs
        .iter()
        .filter(|s| s.sig == *b"KWDA")
        .flat_map(|s| s.data.chunks_exact(4))
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]) & 0x00FF_FFFF)
}

pub fn has_keyword(rec: &Rec, low24: u32) -> bool {
    keywords(rec).any(|k| k == low24)
}

fn own_verdict(rec: &Rec) -> Verdict {
    if has_keyword(rec, ACTOR_TYPE_CREATURE) {
        Verdict::Creature
    } else if has_keyword(rec, ACTOR_TYPE_NPC) {
        Verdict::NotCreature
    } else {
        Verdict::Unknown
    }
}

/// A target `formid` field: null is absent, and the reference is normalized through the target's master table
/// so it finds overrides too.
pub fn reference(w: &World, raw: u32) -> Option<u32> {
    (raw != 0).then(|| w.target_raw(w.target_key(raw))).flatten()
}

fn first_formid(w: &World, rec: &Rec, sig: &[u8; 4]) -> Option<u32> {
    rec.first(sig).and_then(|d| u32_at(d, 0)).and_then(|raw| reference(w, raw))
}

pub fn npc_is_creature(w: &World, npc: &Rec) -> bool {
    classify_actor(w, npc, MAX_TEMPLATE_DEPTH) == Verdict::Creature
}

fn classify_actor(w: &World, npc: &Rec, depth: u32) -> Verdict {
    match own_verdict(npc) {
        Verdict::Unknown => {}
        v => return v,
    }
    if depth == 0 {
        return Verdict::Unknown;
    }
    let flags = npc.first(b"ACBS").and_then(|d| u16_at(d, ACBS_TEMPLATE_FLAGS));
    if flags.is_some_and(|f| f & USE_TRAITS != 0) {
        let Some(id) = first_formid(w, npc, b"TPLT") else { return Verdict::Unknown };
        let Some(template) = w.target_record(id) else { return Verdict::Unknown };
        return match template.sig {
            NPC_ => classify_actor(w, &template, depth - 1),
            RACE => own_verdict(&template),
            LVLN => classify_lvln(w, &template, depth - 1),
            _ => Verdict::Unknown,
        };
    }
    match first_formid(w, npc, b"RNAM").and_then(|id| w.target_record(id)) {
        Some(race) => own_verdict(&race),
        None => Verdict::Unknown,
    }
}

fn classify_lvln(w: &World, lvln: &Rec, depth: u32) -> Verdict {
    if depth == 0 {
        return Verdict::Unknown;
    }
    let mut saw_not_creature = false;
    for id in lvln_entries(w, lvln) {
        let Some(entry) = w.target_record(id) else { continue };
        let verdict = match entry.sig {
            NPC_ => classify_actor(w, &entry, depth - 1),
            RACE => own_verdict(&entry),
            LVLN => classify_lvln(w, &entry, depth - 1),
            _ => Verdict::Unknown,
        };
        match verdict {
            Verdict::Creature => return Verdict::Creature,
            Verdict::NotCreature => saw_not_creature = true,
            Verdict::Unknown => {}
        }
    }
    if saw_not_creature { Verdict::NotCreature } else { Verdict::Unknown }
}

/// LVLN entry references.
fn lvln_entries(w: &World, lvln: &Rec) -> Vec<u32> {
    lvln.subs
        .iter()
        .filter(|s| s.sig == *b"LVLO")
        .filter_map(|s| {
            let raw = u32_at(&s.data, 4)?;
            if s.data.len() == 12 {
                reference(w, raw)
            } else {
                (raw != 0).then_some((lvln.form_id & 0xFF00_0000) | (raw & 0x00FF_FFFF))
            }
        })
        .collect()
}

/// RACE gate for the RACE creature rules: skip humanoids (`ActorTypeNPC`) and generated additive races.
pub fn race_rule_applies(rec: &Rec) -> bool {
    !edid(rec).is_some_and(|e| e.contains("RaceAdditive")) && !has_keyword(rec, ACTOR_TYPE_NPC)
}

pub fn edid(rec: &Rec) -> Option<String> {
    rec.first(b"EDID").map(zstring)
}

pub fn zstring(data: &[u8]) -> String {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    match std::str::from_utf8(&data[..end]) {
        Ok(s) => s.to_string(),
        Err(_) => data[..end].iter().map(|&b| b as char).collect(),
    }
}

pub fn likely_creature_weapon_editor_id(eid_lower: &str) -> bool {
    eid_lower.starts_with("cr")
        || eid_lower.contains("crrobot")
        || eid_lower.contains("creature")
        || eid_lower.contains("unarmed")
        || likely_ranged_creature_weapon_editor_id(eid_lower)
        || eid_lower.contains("bite")
        || eid_lower.contains("claw")
}

pub fn likely_ranged_creature_weapon_editor_id(eid_lower: &str) -> bool {
    ["spit", "barf", "breath", "fireball", "stare"].iter().any(|k| eid_lower.contains(k))
}

pub fn master_record(w: &World, fk: conv_core::world::FormKey) -> Option<Rec> {
    let name = w.name(fk);
    w.masters.iter().find_map(|m| {
        let index = match m.masters.iter().position(|n| n.eq_ignore_ascii_case(name)) {
            Some(i) => i as u32,
            None if m.name.eq_ignore_ascii_case(name) => m.own_index(),
            None => return None,
        };
        m.read((index << 24) | fk.local)
    })
}
