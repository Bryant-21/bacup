//! Actor-side rules of lane C: biped slots, NPC/CONT raw FormIDs, CONT and MSTT destruction data, two NPC
//! fixes and the W05 nuke-reaction outfit property.

use rustc_hash::FxHashMap;

use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};

use super::fields::{edit, take, put, Entry, FO76_MASTER, V};
use super::furniture::{vmad_contains_name, VMAD_PROPERTY_FLAG_EDITED};
use super::lane_c::{eid, fitted_ref, own_key, plugin_name, raw, set_int, source_form_key, to_i64};

const FO76_UPPER_BODY_SKIN_BIPED_MASK: u64 = (1 << (41 - 30)) | (1 << (42 - 30)) | (1 << (43 - 30)) | (1 << (44 - 30)) | (1 << (45 - 30));
const FO76_ARMA_XFLG_HAS_UPPER_BODY_SKIN: u64 = 1 << 1;
const FO4_BODY_BIPED_MASK: u64 = 1 << (33 - 30);
const FO4_PIPBOY_BIPED_MASK: u64 = 1 << (60 - 30);
const FO4_HUMAN_CHILD_RACE_FORM_ID: u32 = 0x11D83F;
const DESTRUCTIBLE_GROUP_SIGS: &[[u8; 4]] = &[*b"DEST", *b"DAMC", *b"DSTD", *b"DSTA", *b"DMDL", *b"DMDT", *b"DMDC", *b"DMDS", *b"DSTF", *b"HGLB", *b"ENLT", *b"ENLS", *b"AUUV"];
const DSTD_FLAGS_OFFSET: usize = 3;
const DSTD_EXPLOSION_OFFSET: usize = 8;
const DSTD_CAP_DAMAGE: u8 = 0x01;
const DSTD_DESTROY: u8 = 0x04;
const DSTD_IGNORE_EXTERNAL_DAMAGE: u8 = 0x08;
const RD01_ENC04_ASSASSIN_NPC_FORM_ID: u32 = 0x78BD9B;
const CS_RAIDER_01_MELEE_FORM_ID: u32 = 0x047165;
const CS_RAIDER_RANGED_FORM_ID: u32 = 0x03183B;
const W05_ACTOR_NUKE_REACTION_SCRIPT: &str = "W05_ActorNukeReactionScript";
const W05_ACTOR_NUKE_BASE_OUTFIT_PROPERTY: &str = "BaseOutfit";

fn first_mut<'a>(f: &'a mut [Entry], sig: &[u8; 4]) -> Option<&'a mut Entry> {
    f.iter_mut().find(|e| e.is(sig))
}

fn remove_biped_slots(e: &mut Entry, slots: u64) {
    match e.v() {
        V::Uint(mask) => set_int(e, mask & !slots),
        V::Int(mask) if mask >= 0 => set_int(e, (mask & !(slots as i64)) as u64),
        _ => {}
    }
}

pub fn strip_bee_swarm_ant_limb_replacements(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"BPTD" && c.rec.key.local == 0x52501A && eid(c).as_deref() == Some("HoneyBeastBeeSwarmBodyPartData") {
        edit(c, |f| f.retain(|e| !e.is(b"NAM1")));
    }
    Outcome::KEEP
}

pub fn normalize_arma_upper_body_skin_slots(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"ARMA" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let skin = f.iter().any(|e| {
            e.is(b"XFLG")
                && match e.v() {
                    V::Uint(flags) => flags & FO76_ARMA_XFLG_HAS_UPPER_BODY_SKIN != 0,
                    V::Int(flags) if flags >= 0 => (flags as u64) & FO76_ARMA_XFLG_HAS_UPPER_BODY_SKIN != 0,
                    _ => false,
                }
        });
        if skin && let Some(e) = first_mut(f, b"BOD2") {
            match e.v() {
                V::Uint(mask) => set_int(e, upper_body_skin_slots(mask)),
                V::Int(mask) if mask >= 0 => set_int(e, upper_body_skin_slots(mask as u64)),
                _ => {}
            }
        }
    });
    Outcome::KEEP
}

/// The armour slots go so FO4 armour can be worn over the outfit. A piece without the body (Grelok's forearm
/// gloves) keeps them as FO4's underarmour slots (41..45 -> 36..40): FO76 shared it through the Coverall slot
/// FO4 lacks, so they are the only slots it has left.
fn upper_body_skin_slots(mask: u64) -> u64 {
    let armour = mask & FO76_UPPER_BODY_SKIN_BIPED_MASK;
    let rest = mask & !FO76_UPPER_BODY_SKIN_BIPED_MASK;
    if mask & FO4_BODY_BIPED_MASK == 0 { rest | armour >> 5 } else { rest }
}

pub fn normalize_child_underarmor_slots(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"ARMO" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        if !f.iter().any(|e| e.is(b"RNAM") && e.fk_key().is_some_and(|race| race.local == FO4_HUMAN_CHILD_RACE_FORM_ID)) {
            return;
        }
        let Some(e) = first_mut(f, b"BOD2") else { return };
        match e.v() {
            V::Uint(mask) if mask != 0 && mask & !FO76_UPPER_BODY_SKIN_BIPED_MASK == 0 => set_int(e, FO4_BODY_BIPED_MASK),
            V::Int(mask) if mask > 0 && (mask as u64) & !FO76_UPPER_BODY_SKIN_BIPED_MASK == 0 => set_int(e, FO4_BODY_BIPED_MASK),
            _ => {}
        }
    });
    Outcome::KEEP
}

pub fn normalize_chinese_stealth_arma_pipboy_slot(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"ARMA" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let named = f.iter().any(|e| {
            e.is(b"EDID")
                && match e.v() {
                    V::Str(_) => super::lane_c::text(e).as_deref() == Some("AA_ArmorChineseStealth"),
                    _ => raw(e).and_then(|b| std::str::from_utf8(b).ok()).is_some_and(|t| t.trim_end_matches('\0') == "AA_ArmorChineseStealth"),
                }
        });
        if named && let Some(e) = first_mut(f, b"BOD2") {
            remove_biped_slots(e, FO4_PIPBOY_BIPED_MASK);
        }
    });
    Outcome::KEEP
}

pub fn normalize_npc_perk_entries(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"NPC_" {
        return Outcome::KEEP;
    }
    let mut f = take(c);
    for e in f.iter_mut().filter(|e| e.is(b"PRKR")) {
        let (raw_id, rank) = match e.v() {
            V::Uint(v) => match u32::try_from(v) {
                Ok(r) => (r, 0),
                Err(_) => continue,
            },
            V::Int(v) => match u32::try_from(v) {
                Ok(r) => (r, 0),
                Err(_) => continue,
            },
            _ => match raw(e).filter(|b| b.len() >= 4) {
                Some(b) => (u32::from_le_bytes(b[..4].try_into().unwrap()), b.get(4).copied().unwrap_or(0)),
                None => continue,
            },
        };
        *e = fitted_ref(b"PRKR", own_key(c, raw_id), &[rank]);
    }
    put(c, f);
    Outcome::KEEP
}

/// NPC_ faction (`SNAM`, 5 bytes), item (`CNTO`, 8 bytes) and `INAM` raw FormIDs become FormRefs; the MoM
/// mistress corpse loses its separate dress drop.
pub fn normalize_npc_raw_form_refs(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"NPC_" {
        return Outcome::KEEP;
    }
    let editor_id = eid(c);
    let mut f = take(c);
    for e in f.iter_mut() {
        match &e.sig {
            b"SNAM" => {
                if let Some(b) = raw(e).filter(|b| b.len() == 5) {
                    let (id, rank) = (u32::from_le_bytes(b[..4].try_into().unwrap()), b[4]);
                    *e = fitted_ref(b"SNAM", own_key(c, id), &[rank]);
                }
            }
            b"CNTO" => cnto_to_ref(c, e),
            b"INAM" => {
                if !matches!(e.v(), V::Fk(_))
                    && let Some(key) = source_form_key(c, e)
                {
                    *e = Entry::fk(b"INAM", key);
                }
            }
            _ => {}
        }
    }
    mom_mistress_corpse(world, c, editor_id.as_deref(), &mut f);
    put(c, f);
    Outcome::KEEP
}

fn cnto_to_ref(c: &Cand, e: &mut Entry) {
    if let Some(b) = raw(e).filter(|b| b.len() == 8) {
        let (id, count) = (u32::from_le_bytes(b[..4].try_into().unwrap()), b[4..8].to_vec());
        *e = fitted_ref(b"CNTO", own_key(c, id), &count);
    }
}

fn mom_mistress_corpse(world: &World, c: &Cand, editor_id: Option<&str>, f: &mut Vec<Entry>) {
    let fo76 = |k: FormKey| plugin_name(world, k).eq_ignore_ascii_case(FO76_MASTER);
    if c.rec.key.local != 0x345D7E || !fo76(c.rec.key) || editor_id != Some("MoMMistressCorpse") {
        return;
    }
    let is_source = |k: Option<FormKey>, local| k.is_some_and(|k| k.local == local && fo76(k));
    let outfits: Vec<&Entry> = f.iter().filter(|e| e.is(b"DOFT")).collect();
    if outfits.len() != 1 || !is_source(source_form_key(c, outfits[0]), 0x345D80) {
        return;
    }
    let dresses: Vec<usize> = (0..f.len())
        .filter(|&i| f[i].is(b"CNTO") && f[i].kind == conv_translate::default::Kind::Fitted)
        .filter(|&i| is_source(f[i].sites.iter().find(|(o, _)| *o == 0).and_then(|(_, s)| if let SiteKind::FormRef(k) = s { Some(*k) } else { None }), 0x3CD17A))
        .collect();
    let [index] = dresses[..] else { return };
    if f[index].data.get(4..8) != Some(&[1, 0, 0, 0]) {
        return;
    }
    // FO4 exposes the worn outfit on this corpse as loot, unlike FO76's separate dress drop.
    f.remove(index);
    let count = f.iter().filter(|e| e.is(b"CNTO")).count() as u32;
    for e in f.iter_mut().filter(|e| e.is(b"COCT")) {
        *e = Entry::uint(b"COCT", count);
    }
}

pub fn normalize_cont_raw_form_refs(_: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.rec.sig, b"CONT" | b"FURN") {
        return Outcome::KEEP;
    }
    let mut f = take(c);
    for e in f.iter_mut().filter(|e| e.is(b"CNTO")) {
        cnto_to_ref(c, e);
    }
    put(c, f);
    Outcome::KEEP
}

pub fn normalize_rd01_assassin_combat_style(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"NPC_" || c.rec.key.local != RD01_ENC04_ASSASSIN_NPC_FORM_ID || eid(c).as_deref() != Some("RD01_Enc04_Assassin") {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        for e in f.iter_mut().filter(|e| e.is(b"ZNAM")) {
            if let Some(mut key) = e.fk_key()
                && key.local == CS_RAIDER_01_MELEE_FORM_ID
            {
                key.local = CS_RAIDER_RANGED_FORM_ID;
                *e = Entry::fk(&e.sig, key);
            }
        }
    });
    Outcome::KEEP
}

const AIDT_AGGRESSIVE: u8 = 1;
const AIDT_AGGRO_RADIUS_BEHAVIOR: usize = 6;
const AIDT_AGGRO_RADII: std::ops::Range<usize> = 8..20;
const FO4_HUMAN_RACE_FORM_ID: u32 = 0x013746;

/// Each target-master race's aggro radii (warn, warn-attack, attack as stored), the set most of its NPCs that
/// use the aggro radius carry.
pub struct VanillaAggroRadii(FxHashMap<FormKey, [u8; 12]>);

impl VanillaAggroRadii {
    pub fn from_masters(world: &World) -> Self {
        let mut counts: FxHashMap<(FormKey, [u8; 12]), u32> = FxHashMap::default();
        for master in &world.masters {
            for &id in master.form_ids(b"NPC_") {
                let Some(rec) = master.read(id) else { continue };
                let (Some(race), Some(aidt)) = (rec.first(b"RNAM").filter(|d| d.len() >= 4), rec.first(b"AIDT").filter(|d| d.len() >= AIDT_AGGRO_RADII.end)) else { continue };
                let radii: [u8; 12] = aidt[AIDT_AGGRO_RADII].try_into().unwrap();
                if aidt[AIDT_AGGRO_RADIUS_BEHAVIOR] == 0 || radii == [0; 12] {
                    continue;
                }
                let raw = u32::from_le_bytes(race[..4].try_into().unwrap());
                let plugin = master.masters.get((raw >> 24) as usize).unwrap_or(&master.name);
                let local = raw & 0x00FF_FFFF;
                if matches!(local, FO4_HUMAN_RACE_FORM_ID | FO4_HUMAN_CHILD_RACE_FORM_ID) && plugin.eq_ignore_ascii_case("Fallout4.esm") {
                    continue;
                }
                let Some(plugin) = world.names.get(plugin) else { continue };
                *counts.entry((FormKey { plugin, local }, radii)).or_default() += 1;
            }
        }
        let mut best: FxHashMap<FormKey, ([u8; 12], u32)> = FxHashMap::default();
        for ((race, radii), n) in counts {
            let slot = best.entry(race).or_insert((radii, 0));
            if n > slot.1 || (n == slot.1 && radii < slot.0) {
                *slot = (radii, n);
            }
        }
        VanillaAggroRadii(best.into_iter().map(|(race, (radii, _))| (race, radii)).collect())
    }
}

/// FO76 makes its creatures hostile through faction relations and leaves the aggro radii at 0; the vanilla
/// factions they map onto (MoleRatFaction) rely on the aggro radius instead, so the creature never turns on
/// the player. An aggressive NPC with the radius on and no radii takes its race's vanilla radii.
pub fn fill_vanilla_aggro_radii(world: &World, radii: &VanillaAggroRadii, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"NPC_" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let Some(race) = f.iter().find(|e| e.is(b"RNAM")).and_then(Entry::fk_key) else { return };
        let Some(vanilla) = radii.0.get(world.mapper.get(&race).unwrap_or(&race)) else { return };
        if let Some(aidt) = first_mut(f, b"AIDT").filter(|e| e.raw().is_some()) {
            fill_aggro_radii(&mut aidt.data, vanilla);
        }
    });
    Outcome::KEEP
}

fn fill_aggro_radii(aidt: &mut [u8], vanilla: &[u8; 12]) -> bool {
    if aidt.len() < AIDT_AGGRO_RADII.end || aidt[0] < AIDT_AGGRESSIVE || aidt[AIDT_AGGRO_RADIUS_BEHAVIOR] == 0 || aidt[AIDT_AGGRO_RADII] != [0; 12] {
        return false;
    }
    aidt[AIDT_AGGRO_RADII].copy_from_slice(vanilla);
    true
}

const ACBS_TEMPLATE_FLAGS: std::ops::Range<usize> = 14..16;
const TEMPLATE_USE_SPELL_LIST: u16 = 0x08;

/// Per FO76 race that ships as its FO4 namesake (same EditorID and id), the FO76 race's actor effects the FO4
/// race lacks: `AbRaceBrahmin` (milking), the disease and boss-loot chances.
pub struct RemappedRaceSpells(FxHashMap<FormKey, Vec<FormKey>>);

impl RemappedRaceSpells {
    pub fn from_world(world: &World) -> Self {
        let spells = |rec: &conv_core::plugin::Rec| -> Vec<u32> {
            rec.subs.iter().filter(|s| s.sig == *b"SPLO" && s.data.len() >= 4).map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())).collect()
        };
        let mut races = FxHashMap::default();
        for &id in world.source.form_ids(b"RACE") {
            let Some(rec) = world.source.read(id) else { continue };
            let Some(editor_id) = rec.first(b"EDID") else { continue };
            let vanilla = world.masters.iter().find_map(|m| {
                m.read((m.own_index() << 24) | (id & 0x00FF_FFFF)).filter(|v| v.sig == *b"RACE" && v.first(b"EDID").is_some_and(|e| zstr_eq(e, editor_id)))
            });
            let Some(vanilla) = vanilla else { continue };
            let vanilla_locals: Vec<u32> = spells(&vanilla).iter().map(|raw| raw & 0x00FF_FFFF).collect();
            let extra: Vec<FormKey> =
                spells(&rec).into_iter().filter(|raw| !vanilla_locals.contains(&(raw & 0x00FF_FFFF))).filter_map(|raw| world.source_key(raw)).collect();
            if let (false, Some(race)) = (extra.is_empty(), world.source_key(id)) {
                races.insert(race, extra);
            }
        }
        RemappedRaceSpells(races)
    }
}

fn zstr_eq(a: &[u8], b: &[u8]) -> bool {
    let text = |d: &[u8]| d.split(|&c| c == 0).next().unwrap_or(&[]).to_ascii_lowercase();
    text(a) == text(b)
}

/// The FO76 race record never ships (its NPCs take the FO4 race), so its own abilities go on each NPC that
/// keeps its own spell list.
pub fn carry_remapped_race_spells(spells: &RemappedRaceSpells, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"NPC_" {
        return Outcome::KEEP;
    }
    let mut f = take(c);
    carry_spells(c, spells, &mut f);
    put(c, f);
    Outcome::KEEP
}

fn carry_spells(c: &Cand, spells: &RemappedRaceSpells, f: &mut Vec<Entry>) {
    let Some(race) = f.iter().find(|e| e.is(b"RNAM")).and_then(|e| source_form_key(c, e)) else { return };
    let Some(extra) = spells.0.get(&race) else { return };
    let template_spells = f
        .iter()
        .find(|e| e.is(b"ACBS"))
        .and_then(|e| e.data.get(ACBS_TEMPLATE_FLAGS))
        .is_some_and(|b| u16::from_le_bytes([b[0], b[1]]) & TEMPLATE_USE_SPELL_LIST != 0);
    if template_spells {
        return;
    }
    let missing: Vec<FormKey> = extra.iter().copied().filter(|s| !f.iter().any(|e| e.is(b"SPLO") && e.fk_key() == Some(*s))).collect();
    if missing.is_empty() {
        return;
    }
    let count = f.iter().filter(|e| e.is(b"SPLO")).count() + missing.len();
    let at = match f.iter().position(|e| e.is(b"SPCT")) {
        Some(spct) => {
            f[spct].set_u32_count(count as u32);
            f.iter().rposition(|e| e.is(b"SPLO")).unwrap_or(spct) + 1
        }
        None => {
            let at = f.iter().position(|e| e.is(b"RNAM")).unwrap() + 1;
            f.insert(at, Entry::uint(b"SPCT", count as u32));
            at + 1
        }
    };
    f.splice(at..at, missing.into_iter().map(|s| Entry::fk(b"SPLO", s)));
}

const ACBS_PC_LEVEL_MULT: u32 = 0x80;
const ACBS_LEVEL: std::ops::Range<usize> = 6..8;
const ACBS_CALC_MIN: std::ops::Range<usize> = 8..10;
const ACBS_CALC_MAX: std::ops::Range<usize> = 10..12;
const PC_LEVEL_MULT_ONE: i16 = 1000;

/// FO76's per-actor level band (AJLN/AJLX, or the AJNG/AJXG globals FO76 sets them through), read at
/// conversion. FO76 scales every banded actor to the player within it; FO4 only scales PC-level-mult actors,
/// so a band left behind made the actor its placeholder ACBS level.
pub struct ActorLevelBands(FxHashMap<FormKey, (u16, u16)>);

impl ActorLevelBands {
    pub fn from_world(world: &World) -> Self {
        let u32_of = |d: &[u8]| d.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let global = |raw: u32| {
            let rec = world.source.read(raw).filter(|r| r.sig == *b"GLOB")?;
            let v = f32::from_le_bytes(rec.first(b"FLTV")?.get(..4)?.try_into().ok()?);
            Some(v.round().clamp(0.0, f32::from(u16::MAX)) as u32)
        };
        let field = |rec: &conv_core::plugin::Rec, literal: &[u8; 4], via: &[u8; 4]| {
            rec.first(via).and_then(u32_of).filter(|&raw| raw != 0).and_then(global).or_else(|| rec.first(literal).and_then(u32_of))
        };
        let mut bands = FxHashMap::default();
        for &id in world.source.form_ids(b"NPC_") {
            let Some(rec) = world.source.read(id) else { continue };
            let (Some(min), max) = (field(&rec, b"AJLN", b"AJNG"), field(&rec, b"AJLX", b"AJXG").unwrap_or(0)) else { continue };
            if let Some(key) = world.source_key(id) {
                bands.insert(key, (min.min(u32::from(u16::MAX)) as u16, max.min(u32::from(u16::MAX)) as u16));
            }
        }
        ActorLevelBands(bands)
    }
}

// shortcut: FO76's level offset (AJLO/AJOG, 269 actors) has no FO4 field and is dropped; a native level hook would carry it.
pub fn scale_actors_to_their_fo76_level_band(bands: &ActorLevelBands, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"NPC_" {
        return Outcome::KEEP;
    }
    let Some(&(min, max)) = bands.0.get(&c.source) else { return Outcome::KEEP };
    edit(c, |f| {
        if let Some(acbs) = first_mut(f, b"ACBS").filter(|e| e.raw().is_some()) {
            apply_level_band(&mut acbs.data, min, max);
        }
    });
    Outcome::KEEP
}

fn apply_level_band(acbs: &mut [u8], min: u16, max: u16) {
    if acbs.len() < ACBS_CALC_MAX.end {
        return;
    }
    let flags = u32::from_le_bytes(acbs[..4].try_into().unwrap());
    if flags & ACBS_PC_LEVEL_MULT == 0 {
        acbs[..4].copy_from_slice(&(flags | ACBS_PC_LEVEL_MULT).to_le_bytes());
        acbs[ACBS_LEVEL].copy_from_slice(&PC_LEVEL_MULT_ONE.to_le_bytes());
    }
    acbs[ACBS_CALC_MIN].copy_from_slice(&min.to_le_bytes());
    acbs[ACBS_CALC_MAX].copy_from_slice(&max.to_le_bytes());
}

fn destructible_header_health(e: &Entry) -> Option<i64> {
    match raw(e) {
        Some(b) if b.len() >= 4 => Some(i64::from(i32::from_le_bytes(b[..4].try_into().unwrap()))),
        _ => to_i64(e),
    }
}

pub fn strip_zero_health_cont_destructibles(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"CONT" {
        return Outcome::KEEP;
    }
    edit(c, |f| strip_destructible_groups(f, |dest| destructible_header_health(dest) == Some(0)));
    Outcome::KEEP
}

pub(super) fn strip_destructible_groups(f: &mut Vec<Entry>, strip: impl Fn(&Entry) -> bool) {
    let mut dropping = false;
    f.retain(|e| {
        if e.is(b"DEST") {
            dropping = strip(e);
            return !dropping;
        }
        if dropping {
            if DESTRUCTIBLE_GROUP_SIGS.contains(&e.sig) {
                return false;
            }
            dropping = false;
        }
        true
    });
}

pub fn normalize_explosive_mstt_destruction_flags(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"MSTT" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        fn dstd(e: &Entry) -> Option<&[u8]> {
            if e.is(b"DSTD") { raw(e) } else { None }
        }
        let explosive = f.iter().filter_map(dstd).any(|b| {
            b.len() >= DSTD_EXPLOSION_OFFSET + 4
                && b[DSTD_FLAGS_OFFSET] & (DSTD_CAP_DAMAGE | DSTD_DESTROY) == DSTD_CAP_DAMAGE | DSTD_DESTROY
                && b[DSTD_EXPLOSION_OFFSET..DSTD_EXPLOSION_OFFSET + 4].iter().any(|x| *x != 0)
        });
        let terminal_ignore = f.iter().filter_map(dstd).any(|b| b.len() > DSTD_FLAGS_OFFSET && b[0] == 0 && b[DSTD_FLAGS_OFFSET] & DSTD_IGNORE_EXTERNAL_DAMAGE != 0);
        if !explosive || !terminal_ignore {
            return;
        }
        for e in f.iter_mut().filter(|e| e.is(b"DSTD")) {
            let Some(b) = super::lane_c::raw_mut(e).filter(|b| b.len() > DSTD_FLAGS_OFFSET) else { continue };
            let terminal = b[0] == 0;
            let flags = &mut b[DSTD_FLAGS_OFFSET];
            if *flags & (DSTD_CAP_DAMAGE | DSTD_DESTROY) == DSTD_CAP_DAMAGE | DSTD_DESTROY {
                *flags &= !DSTD_CAP_DAMAGE;
            }
            if terminal {
                *flags &= !DSTD_IGNORE_EXTERNAL_DAMAGE;
            }
        }
    });
    Outcome::KEEP
}

pub fn ensure_w05_nuke_reaction_base_outfit(world: &World, masters: &[String], c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"NPC_" {
        return Outcome::KEEP;
    }
    let mut f = take(c);
    if let Some(updated) = w05_outfit_vmad(world, masters, c, &f) {
        let vmad = f.iter_mut().find(|e| e.is(b"VMAD")).unwrap();
        vmad.data = updated;
    }
    put(c, f);
    Outcome::KEEP
}

fn w05_outfit_vmad(world: &World, masters: &[String], c: &Cand, f: &[Entry]) -> Option<Vec<u8>> {
    use esp_authoring_core::plugin_runtime::build_vmad_bytes_from_payload;
    let [outfit] = f.iter().filter(|e| e.is(b"DOFT")).collect::<Vec<_>>()[..] else { return None };
    let outfit = source_form_key(c, outfit).filter(|k| k.local != 0)?;
    let [vmad] = f.iter().filter(|e| e.is(b"VMAD")).collect::<Vec<_>>()[..] else { return None };
    let bytes = raw(vmad)?;
    if !vmad_contains_name(bytes, W05_ACTOR_NUKE_REACTION_SCRIPT) {
        return None;
    }
    let mut payload = esp_authoring_core::plugin_runtime::authoring::authoring_serialize::compact_vmad_payload_json(bytes, masters, FO76_MASTER, Some("NPC_"))?;
    if build_vmad_bytes_from_payload(&payload, masters, FO76_MASTER).as_deref() != Some(bytes) {
        return None;
    }
    let scripts = payload.get_mut("Scripts")?.as_array_mut()?;
    let matching: Vec<usize> = (0..scripts.len())
        .filter(|&i| scripts[i].get("ScriptName").and_then(serde_json::Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(W05_ACTOR_NUKE_REACTION_SCRIPT)))
        .collect();
    let [index] = matching[..] else { return None };
    let properties = scripts[index].get_mut("Properties")?.as_array_mut()?;
    if properties.iter().any(|p| p.get("propertyName").and_then(serde_json::Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(W05_ACTOR_NUKE_BASE_OUTFIT_PROPERTY))) {
        return None;
    }
    properties.push(serde_json::json!({
        "propertyName": W05_ACTOR_NUKE_BASE_OUTFIT_PROPERTY,
        "Type": "Object",
        "Flags": VMAD_PROPERTY_FLAG_EDITED,
        "Value": {
            "Alias": -1,
            "FormID": { "reference": { "plugin": plugin_name(world, outfit), "object_id": format!("{:06X}", outfit.local) } },
        },
    }));
    build_vmad_bytes_from_payload(&payload, masters, FO76_MASTER)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use conv_core::plugin::Plugin;
    use conv_translate::world::RunConfig;

    fn record(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let payload: Vec<u8> = subs.iter().flat_map(|(s, d)| [s.as_slice(), &(d.len() as u16).to_le_bytes(), d].concat()).collect();
        [sig.as_slice(), &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &form_id.to_le_bytes(), &[0; 8], &payload].concat()
    }

    fn aidt(aggression: u8, radius_on: bool, radii: [u32; 3]) -> Vec<u8> {
        let mut d = vec![aggression, 3, 50, 0, 0, 1, u8::from(radius_on), 0];
        radii.iter().for_each(|r| d.extend(r.to_le_bytes()));
        d.extend([0; 4]);
        d
    }

    #[test]
    fn only_aggressive_npcs_with_the_radius_on_and_no_radii_are_filled() {
        let vanilla: [u8; 12] = aidt(1, true, [1250, 1000, 750])[AIDT_AGGRO_RADII].try_into().unwrap();
        let mut fo76_mole_rat = aidt(1, true, [0, 0, 0]);
        assert!(fill_aggro_radii(&mut fo76_mole_rat, &vanilla));
        assert_eq!(fo76_mole_rat, aidt(1, true, [1250, 1000, 750]));
        for mut kept in [aidt(0, true, [0, 0, 0]), aidt(1, false, [0, 0, 0]), aidt(2, true, [10, 20, 30])] {
            let before = kept.clone();
            assert!(!fill_aggro_radii(&mut kept, &vanilla));
            assert_eq!(kept, before);
        }
    }

    #[test]
    fn upper_body_skin_gloves_keep_their_arms_as_underarmour_and_bodies_drop_them() {
        let slots = |list: &[u64]| list.iter().fold(0, |mask, slot| mask | 1 << (slot - 30));
        assert_eq!(upper_body_skin_slots(slots(&[42, 43, 57, 60])), slots(&[37, 38, 57, 60]));
        assert_eq!(upper_body_skin_slots(slots(&[33, 41, 42, 43, 44, 45, 57, 60])), slots(&[33, 57, 60]));
    }

    #[test]
    fn npcs_of_a_remapped_race_carry_the_fo76_race_abilities_fo4_lacks() {
        const BRAHMIN_RACE: u32 = 0x02047E;
        const SHARED_SPELL: u32 = 0x1CCDA3;
        const AB_RACE_BRAHMIN: u32 = 0x3F2B94;
        let header = record(b"TES4", 0, &[(b"HEDR", vec![0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0])]);
        let group = |sig: &[u8; 4], records: Vec<u8>| [b"GRUP".as_slice(), &((records.len() + 24) as u32).to_le_bytes(), sig, &0i32.to_le_bytes(), &[0; 8], &records].concat();
        let race = |spells: &[u32]| {
            let mut subs = vec![(b"EDID", b"BrahminRace\0".to_vec())];
            subs.extend(spells.iter().map(|s| (b"SPLO", s.to_le_bytes().to_vec())));
            record(b"RACE", BRAHMIN_RACE, &subs)
        };
        let acbs = |template_flags: u16| {
            let mut d = vec![0; 20];
            d[ACBS_TEMPLATE_FLAGS].copy_from_slice(&template_flags.to_le_bytes());
            d
        };
        let npc = |id: u32, flags: u16| record(b"NPC_", id, &[(b"EDID", b"Brahmin\0".to_vec()), (b"ACBS", acbs(flags)), (b"RNAM", BRAHMIN_RACE.to_le_bytes().to_vec())]);
        let fo4 = Plugin::from_bytes("Fallout4.esm", [header.clone(), group(b"RACE", race(&[SHARED_SPELL]))].concat()).unwrap();
        let source = Plugin::from_bytes(
            "SeventySix.esm",
            [header, group(b"RACE", race(&[SHARED_SPELL, AB_RACE_BRAHMIN])), group(b"NPC_", [npc(0x900, 0), npc(0x901, TEMPLATE_USE_SPELL_LIST)].concat())].concat(),
        )
        .unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "SeventySix.esm".into(), target_localized: true };
        let world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap();
        let spells = RemappedRaceSpells::from_world(&world);
        let decoder = conv_translate::default::Decoder::new(&world);
        let spell_list = |id: u32| {
            let d = decoder.decode(&world, &world.source.read(id).unwrap());
            let mut c = Cand::new(d.trec.key, d.trec, d.kinds);
            carry_remapped_race_spells(&spells, &mut c);
            edit(&mut c, |f| (f.iter().find(|e| e.is(b"SPCT")).and_then(Entry::u32), f.iter().filter(|e| e.is(b"SPLO")).filter_map(|e| e.fk_key()).map(|k| k.local).collect::<Vec<_>>()))
        };
        assert_eq!(spell_list(0x900), (Some(1), vec![AB_RACE_BRAHMIN]));
        assert_eq!(spell_list(0x901), (None, vec![]));
    }

    #[test]
    fn banded_actors_scale_with_the_player_inside_their_fo76_band() {
        let mut fixed = vec![0u8; 20];
        fixed[ACBS_LEVEL].copy_from_slice(&15i16.to_le_bytes());
        apply_level_band(&mut fixed, 5, 50);
        assert_eq!(u32::from_le_bytes(fixed[..4].try_into().unwrap()) & ACBS_PC_LEVEL_MULT, ACBS_PC_LEVEL_MULT);
        assert_eq!(i16::from_le_bytes(fixed[ACBS_LEVEL].try_into().unwrap()), PC_LEVEL_MULT_ONE);
        assert_eq!((u16::from_le_bytes(fixed[ACBS_CALC_MIN].try_into().unwrap()), u16::from_le_bytes(fixed[ACBS_CALC_MAX].try_into().unwrap())), (5, 50));

        let mut scaled = vec![0u8; 20];
        scaled[..4].copy_from_slice(&ACBS_PC_LEVEL_MULT.to_le_bytes());
        scaled[ACBS_LEVEL].copy_from_slice(&1500i16.to_le_bytes());
        apply_level_band(&mut scaled, 1, 5);
        assert_eq!(i16::from_le_bytes(scaled[ACBS_LEVEL].try_into().unwrap()), 1500, "an existing multiplier is kept");
    }

    #[test]
    fn level_bands_read_their_globals_from_the_source() {
        let header = record(b"TES4", 0, &[(b"HEDR", vec![0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0])]);
        let group = |sig: &[u8; 4], records: Vec<u8>| [b"GRUP".as_slice(), &((records.len() + 24) as u32).to_le_bytes(), sig, &0i32.to_le_bytes(), &[0; 8], &records].concat();
        let glob = |id: u32, v: f32| record(b"GLOB", id, &[(b"FNAM", b"f".to_vec()), (b"FLTV", v.to_le_bytes().to_vec())]);
        let npcs = [
            record(b"NPC_", 0x900, &[(b"AJNG", 0x800u32.to_le_bytes().to_vec()), (b"AJXG", 0x801u32.to_le_bytes().to_vec())]),
            record(b"NPC_", 0x901, &[(b"AJLN", 3u32.to_le_bytes().to_vec()), (b"AJLX", 9u32.to_le_bytes().to_vec())]),
            record(b"NPC_", 0x902, &[(b"EDID", b"Unbanded\0".to_vec())]),
        ]
        .concat();
        let source = Plugin::from_bytes("SeventySix.esm", [header.clone(), group(b"GLOB", [glob(0x800, 5.0), glob(0x801, 50.0)].concat()), group(b"NPC_", npcs)].concat()).unwrap();
        let fo4 = Plugin::from_bytes("Fallout4.esm", header).unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "SeventySix.esm".into(), target_localized: true };
        let world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap();
        let bands = ActorLevelBands::from_world(&world);
        let band = |id: u32| world.source_key(id).and_then(|k| bands.0.get(&k).copied());
        assert_eq!(band(0x900), Some((5, 50)));
        assert_eq!(band(0x901), Some((3, 9)));
        assert_eq!(band(0x902), None);
    }

    #[test]
    fn the_hook_rewrites_a_decoded_npc_acbs() {
        let header = record(b"TES4", 0, &[(b"HEDR", vec![0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0])]);
        let group = |sig: &[u8; 4], records: Vec<u8>| [b"GRUP".as_slice(), &((records.len() + 24) as u32).to_le_bytes(), sig, &0i32.to_le_bytes(), &[0; 8], &records].concat();
        let mut acbs = vec![0u8; 20];
        acbs[ACBS_LEVEL].copy_from_slice(&15i16.to_le_bytes());
        let npc = record(b"NPC_", 0x900, &[(b"EDID", b"Angler\0".to_vec()), (b"ACBS", acbs), (b"AJLN", 5u32.to_le_bytes().to_vec()), (b"AJLX", 50u32.to_le_bytes().to_vec())]);
        let source = Plugin::from_bytes("SeventySix.esm", [header.clone(), group(b"NPC_", npc)].concat()).unwrap();
        let fo4 = Plugin::from_bytes("Fallout4.esm", header).unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "SeventySix.esm".into(), target_localized: true };
        let world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap();
        let bands = ActorLevelBands::from_world(&world);
        let d = conv_translate::default::Decoder::new(&world).decode(&world, &world.source.read(0x900).unwrap());
        let mut c = Cand::new(d.trec.key, d.trec, d.kinds);
        scale_actors_to_their_fo76_level_band(&bands, &mut c);
        let acbs = edit(&mut c, |f| f.iter().find(|e| e.is(b"ACBS")).and_then(|e| e.raw().map(<[u8]>::to_vec))).unwrap();
        assert_eq!(i16::from_le_bytes(acbs[ACBS_LEVEL].try_into().unwrap()), PC_LEVEL_MULT_ONE);
        assert_eq!(u16::from_le_bytes(acbs[ACBS_CALC_MIN].try_into().unwrap()), 5);
    }
}
