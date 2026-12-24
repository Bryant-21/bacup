//! FO76-specific repairs on creature NPC_ records (whole-plugin, gated per record on
//! [`creature::npc_is_creature`]); changed records move to the end of the NPC_ group.
//! - TPLT/TPTA slots naming one of the target's LVLNs are resolved to a concrete NPC_ from that list
//!   (preferring the NPC's own race, untemplated NPCs, low levels, list order). Lists with a chance of
//!   nothing and lists whose FO76 source carries an ESS location condition (CTDA function 579) are left
//!   alone.
//! - The TPTA ModelAnimation slot is cleared when it still names an LVLN, or (for NPCs with a skin and a real
//!   race) an NPC of a `DummyActorRace` race.
//! - ACBS template flags are recomputed from the non-null TPTA slots (FO76 sources only: FNV/FO3 actors
//!   template through TPLT alone, and a race-less proxy needs its Use Traits).
//! - AIDT assistance 0 becomes HelpsAllies; a missing AIDT is added. An NPC without TPTA gets
//!   `ActorTypeCreature`. The FO4 creature combat perks are added at rank 1, zero ranks become 1.
//! - FO76-only melee attacks (ATKD/ATKE/ATKT) are dropped for NPCs whose combat race runs
//!   `MeleeBehavior.hkx`, unless FO76 behaviors are ported.
//! - ECOR naming the FO76 `DefaultCombatMasterPackageList` (`04223F`) is pointed at FO4's.

use conv_core::error::ConversionError;
use conv_core::fo4;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::creature::{self, edid, zstring};
use super::{LVLN, NPC_, RACE, u16_at, u32_at};
use super::{BuildCtx, Outcome, Rules, per_record};
use conv_core::engine::RuleFactory;
use super::support::MemberOrder;

pub const FIX_NPC_RECORDS: RuleFactory = RuleFactory { name: "fix_creature_npc_records", build: |c| super::rule_set(build(c)) };

const ACTOR_TYPE_CREATURE: u32 = 0x013795;
const CREATURE_PERKS: [u32; 3] = [0x0A2775, 0x0A2776, 0x1504FC];
const AIDT_LEN: usize = 24;
const AIDT_ASSISTANCE: usize = 5;
const HELPS_ALLIES: u8 = 1;
const ACBS_TEMPLATE_FLAGS: usize = 14;
const TPTA_MODEL_ANIMATION: usize = 6 * 4;
const PRKR_LEN: usize = 5;
const DEFAULT_COMBAT_MASTER_PACKAGE_LIST: u32 = 0x04223F;
const ESS_LOCATION_CONDITION: u16 = 579;
const MELEE_BEHAVIOR: &str = "Actors\\Character\\Behaviors\\MeleeBehavior.hkx";
const UNSUPPORTED_ATTACK_EVENTS: [&str; 6] = [
    "meleeAttackGunFullBody",
    "meleeStop",
    "meleeAttackPowerUpperBody",
    "meleeAttackGun",
    "meleeAttackStartUpperBody",
    "meleeAttackStartUpperBodyBackward",
];

struct NpcRecords {
    order: MemberOrder,
    source_behaviors: bool,
    fo76_source: bool,
}

fn build(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.target_game != "fo4" {
        return Ok(None);
    }
    let source_behaviors = ctx.source_game == "fo76"
        && ctx.target_game == "fo4"
        && ctx.mod_path.is_some()
        && ctx.source_extracted_dir.is_some();
    Ok(Some(Box::new(NpcRecords { order: MemberOrder::for_game(ctx.target_game)?, source_behaviors, fo76_source: ctx.source_game == "fo76" })))
}

impl Rules for NpcRecords {
    fn run(&self, world: &mut World<'_>) -> Outcome {
        let templates = Templates::new(world);
        let mut out = Outcome::default();
        out.moved = per_record(world, &[NPC_], |w, rec| self.fix(&templates, w, rec));
        out.report.changed(FIX_NPC_RECORDS.name, out.moved.len());
        out
    }
}

#[derive(Default)]
struct Templates {
    lvln_by_raw: FxHashMap<u32, FormKey>,
    raw_by_key: FxHashMap<FormKey, u32>,
    lvln_entries: FxHashMap<FormKey, Vec<(u16, FormKey)>>,
    npcs: FxHashMap<FormKey, NpcInfo>,
    location_conditioned: FxHashSet<FormKey>,
    chance_none: FxHashSet<FormKey>,
    melee_races: FxHashSet<FormKey>,
    dummy_races: FxHashSet<FormKey>,
    dummy_race_npc_raws: FxHashSet<u32>,
}

struct NpcInfo {
    race: Option<FormKey>,
    has_tpta: bool,
    template_hint: bool,
}

impl Templates {
    fn new(w: &World) -> Self {
        let mut t = Templates::default();
        if let Some(source) = &w.source {
            for &raw in source.form_ids(&LVLN) {
                let Some(rec) = source.read(raw) else { continue };
                let conditioned =
                    rec.subs.iter().any(|s| s.sig == *b"CTDA" && u16_at(&s.data, 8) == Some(ESS_LOCATION_CONDITION));
                if let Some(target) = conditioned.then(|| w.map_source(w.source_key(raw))).flatten() {
                    t.location_conditioned.insert(target);
                }
            }
        }
        for raw in w.target_form_ids(&LVLN) {
            let key = w.target_key(raw);
            t.lvln_by_raw.insert(raw, key);
            t.raw_by_key.insert(key, raw);
            let Some(rec) = w.target_record(raw) else { continue };
            if has_chance_none(&rec) {
                t.chance_none.insert(key);
            }
            let entries = rec
                .subs
                .iter()
                .filter(|s| s.sig == *b"LVLO")
                .filter_map(|s| Some((u16_at(&s.data, 0)?, lvlo_reference(w, &s.data)?)))
                .collect();
            t.lvln_entries.insert(key, entries);
        }
        loop {
            let parents: Vec<FormKey> = t
                .lvln_entries
                .iter()
                .filter(|(k, e)| !t.chance_none.contains(k) && e.iter().any(|(_, x)| t.chance_none.contains(x)))
                .map(|(k, _)| *k)
                .collect();
            if parents.is_empty() {
                break;
            }
            t.chance_none.extend(parents);
        }
        for raw in w.target_form_ids(&NPC_) {
            let key = w.target_key(raw);
            t.raw_by_key.insert(key, raw);
            let Some(rec) = w.target_record(raw) else { continue };
            let template_hint = edid(&rec).is_some_and(|e| e.to_ascii_lowercase().contains("template"));
            t.npcs.insert(key, NpcInfo { race: first_key(w, &rec, b"RNAM"), has_tpta: rec.has(b"TPTA"), template_hint });
        }
        for raw in w.target_form_ids(&RACE) {
            let key = w.target_key(raw);
            t.raw_by_key.insert(key, raw);
            let Some(rec) = w.target_record(raw) else { continue };
            let melee = rec
                .subs
                .iter()
                .any(|s| s.sig == *b"SGNM" && zstring(&s.data).replace('/', "\\").eq_ignore_ascii_case(MELEE_BEHAVIOR));
            if melee {
                t.melee_races.insert(key);
            }
            if edid(&rec).is_some_and(|e| e.to_ascii_lowercase().contains("dummyactorrace")) {
                t.dummy_races.insert(key);
            }
        }
        for (key, info) in &t.npcs {
            if info.race.is_some_and(|r| t.dummy_races.contains(&r)) {
                t.dummy_race_npc_raws.insert(t.raw_by_key[key]);
            }
        }
        t
    }

    fn replacement(&self, lvln: FormKey, race: Option<FormKey>) -> Option<FormKey> {
        if self.chance_none.contains(&lvln) {
            return None;
        }
        self.pick(lvln, race, &mut FxHashSet::default())
    }

    fn pick(&self, lvln: FormKey, race: Option<FormKey>, visiting: &mut FxHashSet<FormKey>) -> Option<FormKey> {
        if !visiting.insert(lvln) {
            return None;
        }
        let Some(entries) = self.lvln_entries.get(&lvln) else {
            visiting.remove(&lvln);
            return None;
        };
        // (template rank, level, order), lowest wins; the first of equals is kept.
        let mut best_matching: Option<((u8, u16, usize), FormKey)> = None;
        let mut best_any: Option<((u8, u16, usize), FormKey)> = None;
        let mut races = FxHashSet::default();
        for (order, &(level, target)) in entries.iter().enumerate() {
            let candidate = if self.npcs.contains_key(&target) {
                Some(target)
            } else if self.lvln_entries.contains_key(&target) {
                self.pick(target, race, visiting)
            } else {
                None
            };
            let Some((candidate, info)) = candidate.and_then(|c| Some((c, self.npcs.get(&c)?))) else { continue };
            races.extend(info.race);
            let rank = if !info.has_tpta { 0 } else if info.template_hint { 1 } else { 2 };
            let score = (rank, level, order);
            let better = |best: &Option<((u8, u16, usize), FormKey)>| best.is_none_or(|(s, _)| score < s);
            if race.is_some() && info.race == race && better(&best_matching) {
                best_matching = Some((score, candidate));
            }
            if better(&best_any) {
                best_any = Some((score, candidate));
            }
        }
        visiting.remove(&lvln);
        if let Some((_, c)) = best_matching {
            return Some(c);
        }
        if race.is_none() || races.len() <= 1 { best_any.map(|(_, c)| c) } else { None }
    }
}

impl NpcRecords {
    fn fix(&self, t: &Templates, w: &World, mut rec: Rec) -> Option<Rec> {
        if !creature::npc_is_creature(w, &rec) {
            return None;
        }
        let melee = [b"ATKR", b"RNAM"]
            .into_iter()
            .find_map(|sig| first_key(w, &rec, sig))
            .is_some_and(|race| t.melee_races.contains(&race));
        let mut changed = !self.source_behaviors && melee && drop_unsupported_attacks(&mut rec);
        changed |= remap_combat_override(w, &mut rec);
        changed |= resolve_template_slots(t, w, &mut rec);
        if !t.lvln_by_raw.is_empty() {
            changed |= clear_model_animation_slot(&mut rec, |raw| t.lvln_by_raw.contains_key(&raw));
        }
        if !t.dummy_race_npc_raws.is_empty()
            && rec.has(b"WNAM")
            && first_key(w, &rec, b"RNAM").is_some_and(|race| !t.dummy_races.contains(&race))
        {
            changed |= clear_model_animation_slot(&mut rec, |raw| t.dummy_race_npc_raws.contains(&raw));
        }
        changed |= sync_template_flags(&mut rec, self.fo76_source);
        changed |= self.aidt_defaults(&mut rec);
        if !rec.has(b"TPTA") {
            changed |= self.append_creature_keyword(&mut rec);
        }
        changed |= self.append_perks(&mut rec);
        for prkr in rec.subs.iter_mut().filter(|s| s.sig == *b"PRKR" && s.data.len() == PRKR_LEN && s.data[4] == 0) {
            prkr.data[4] = 1;
            changed = true;
        }
        changed |= self.sync_perk_count(&mut rec);
        changed.then_some(rec)
    }

    fn aidt_defaults(&self, rec: &mut Rec) -> bool {
        let Some(aidt) = rec.subs.iter_mut().find(|s| s.sig == *b"AIDT") else {
            let mut data = vec![0; AIDT_LEN];
            data[AIDT_ASSISTANCE] = HELPS_ALLIES;
            self.order.insert(rec, Sub { sig: *b"AIDT", data });
            return true;
        };
        if aidt.data.len() < AIDT_LEN {
            aidt.data.resize(AIDT_LEN, 0);
        }
        if aidt.data[AIDT_ASSISTANCE] != 0 {
            return false;
        }
        aidt.data[AIDT_ASSISTANCE] = HELPS_ALLIES;
        true
    }

    fn append_creature_keyword(&self, rec: &mut Rec) -> bool {
        let count = match rec.subs.iter().position(|s| s.sig == *b"KWDA") {
            Some(i) => {
                let kwda = &mut rec.subs[i].data;
                if kwda.chunks_exact(4).any(|c| u32_at(c, 0).unwrap() & 0x00FF_FFFF == ACTOR_TYPE_CREATURE) {
                    return false;
                }
                kwda.extend_from_slice(&ACTOR_TYPE_CREATURE.to_le_bytes());
                (kwda.len() / 4) as u32
            }
            None => {
                self.order.insert(rec, Sub { sig: *b"KWDA", data: ACTOR_TYPE_CREATURE.to_le_bytes().to_vec() });
                1
            }
        };
        self.set_count(rec, *b"KSIZ", count);
        true
    }

    fn append_perks(&self, rec: &mut Rec) -> bool {
        let mut existing: Vec<u32> = rec
            .subs
            .iter()
            .filter(|s| s.sig == *b"PRKR")
            .filter_map(|s| u32_at(&s.data, 0))
            .map(|raw| raw & 0x00FF_FFFF)
            .collect();
        let mut changed = false;
        for perk in CREATURE_PERKS {
            if existing.contains(&perk) {
                continue;
            }
            let mut data = perk.to_le_bytes().to_vec();
            data.push(1);
            self.order.insert(rec, Sub { sig: *b"PRKR", data });
            existing.push(perk);
            changed = true;
        }
        changed
    }

    fn sync_perk_count(&self, rec: &mut Rec) -> bool {
        let perks = rec.subs.iter().filter(|s| s.sig == *b"PRKR").count() as u32;
        if perks == 0 || rec.first(b"PRKZ").and_then(|d| u32_at(d, 0)) == Some(perks) {
            return false;
        }
        let rows = rec.subs.iter().filter(|s| s.sig == *b"PRKR").map(|s| (s.data.len() / PRKR_LEN) as u32).sum();
        self.set_count(rec, *b"PRKZ", rows);
        true
    }

    fn set_count(&self, rec: &mut Rec, sig: [u8; 4], count: u32) {
        match rec.subs.iter_mut().find(|s| s.sig == sig && s.data.len() >= 4) {
            Some(sub) => sub.data = count.to_le_bytes().to_vec(),
            None => self.order.insert(rec, Sub { sig, data: count.to_le_bytes().to_vec() }),
        }
    }
}

fn formid_key(w: &World, data: &[u8]) -> Option<FormKey> {
    u32_at(data, 0).filter(|raw| *raw != 0).map(|raw| w.target_key(raw)).filter(|k| k.local != 0)
}

fn first_key(w: &World, rec: &Rec, sig: &[u8; 4]) -> Option<FormKey> {
    rec.first(sig).and_then(|d| formid_key(w, d))
}

pub(crate) fn lvlo_reference(w: &World, data: &[u8]) -> Option<FormKey> {
    data.get(4..8).and_then(|d| u32_at(d, 0)).filter(|raw| *raw != 0).map(|raw| w.target_key(raw))
}

pub(crate) fn has_chance_none(lvln: &Rec) -> bool {
    lvln.subs.iter().any(|s| match &s.sig {
        b"LVLD" => s.data.first().is_some_and(|c| *c > 0),
        b"LVLG" => true,
        b"LVLO" => lvlo_has_chance_none(&s.data),
        _ => false,
    })
}

pub(crate) fn lvlo_has_chance_none(data: &[u8]) -> bool {
    data.get(10).is_some_and(|c| *c > 0)
}

fn drop_unsupported_attacks(rec: &mut Rec) -> bool {
    let mut drop = vec![false; rec.subs.len()];
    let mut pending_atkd = None;
    let mut drop_next_atkt = false;
    for (i, sub) in rec.subs.iter().enumerate() {
        if std::mem::take(&mut drop_next_atkt) && sub.sig == *b"ATKT" {
            drop[i] = true;
            continue;
        }
        if sub.sig == *b"ATKD" {
            pending_atkd = Some(i);
            continue;
        }
        if sub.sig != *b"ATKE" {
            continue;
        }
        let event = zstring(&sub.data);
        if UNSUPPORTED_ATTACK_EVENTS.iter().any(|u| event.eq_ignore_ascii_case(u)) {
            drop[i] = true;
            if let Some(atkd) = pending_atkd {
                drop[atkd] = true;
            }
            drop_next_atkt = true;
        }
        pending_atkd = None;
    }
    if !drop.contains(&true) {
        return false;
    }
    let mut i = 0;
    rec.subs.retain(|_| {
        i += 1;
        !drop[i - 1]
    });
    true
}

fn remap_combat_override(w: &World, rec: &mut Rec) -> bool {
    let Some(fallout4) = w.plugin_id("Fallout4.esm") else { return false };
    let own = w.target_key(rec.form_id).plugin;
    let mut changed = false;
    for ecor in rec.subs.iter_mut().filter(|s| s.sig == *b"ECOR") {
        let Some(key) = formid_key(w, &ecor.data) else { continue };
        if key.local != DEFAULT_COMBAT_MASTER_PACKAGE_LIST
            || key.plugin == fallout4
            || !(key.plugin == own || w.name(key).eq_ignore_ascii_case("SeventySix.esm"))
        {
            continue;
        }
        if let Some(raw) = w.target_raw(FormKey { plugin: fallout4, local: key.local }) {
            ecor.data = raw.to_le_bytes().to_vec();
            changed = true;
        }
    }
    changed
}

fn resolve_template_slots(t: &Templates, w: &World, rec: &mut Rec) -> bool {
    if t.lvln_by_raw.is_empty() && t.lvln_entries.is_empty() {
        return false;
    }
    let race = first_key(w, rec, b"RNAM");
    let mut changed = false;
    for sub in rec.subs.iter_mut() {
        if sub.sig == *b"TPLT" {
            let Some(lvln) = formid_key(w, &sub.data) else { continue };
            if t.location_conditioned.contains(&lvln) || !t.lvln_entries.contains_key(&lvln) {
                continue;
            }
            if let Some(raw) = t.replacement(lvln, race).and_then(|npc| w.target_raw(npc)) {
                sub.data = raw.to_le_bytes().to_vec();
                changed = true;
            }
        } else if sub.sig == *b"TPTA" {
            for slot in sub.data.chunks_exact_mut(4) {
                let Some(&lvln) = t.lvln_by_raw.get(&u32_at(slot, 0).unwrap()) else { continue };
                if t.location_conditioned.contains(&lvln) {
                    continue;
                }
                if let Some(raw) = t.replacement(lvln, race).and_then(|npc| t.raw_by_key.get(&npc)) {
                    slot.copy_from_slice(&raw.to_le_bytes());
                    changed = true;
                }
            }
        }
    }
    changed
}

fn clear_model_animation_slot(rec: &mut Rec, clear: impl Fn(u32) -> bool) -> bool {
    let mut changed = false;
    for tpta in rec.subs.iter_mut().filter(|s| s.sig == *b"TPTA") {
        let Some(slot) = tpta.data.get_mut(TPTA_MODEL_ANIMATION..TPTA_MODEL_ANIMATION + 4) else { continue };
        let raw = u32_at(slot, 0).unwrap();
        if raw != 0 && clear(raw) {
            slot.fill(0);
            changed = true;
        }
    }
    changed
}

fn sync_template_flags(rec: &mut Rec, fo76_source: bool) -> bool {
    let tpta = rec.first(b"TPTA").map(|d| fo4::tpta_template_flags(|i| u32_at(d, i * 4).is_some_and(|raw| raw != 0)));
    let current = rec.first(b"ACBS").and_then(|d| u16_at(d, ACBS_TEMPLATE_FLAGS)).unwrap_or(0);
    let Some(flags) = fo4::acbs_template_flags(tpta, current, fo76_source) else { return false };
    let mut changed = false;
    for acbs in rec.subs.iter_mut().filter(|s| s.sig == *b"ACBS" && s.data.len() >= ACBS_TEMPLATE_FLAGS + 2) {
        if u16_at(&acbs.data, ACBS_TEMPLATE_FLAGS) != Some(flags) {
            acbs.data[ACBS_TEMPLATE_FLAGS..ACBS_TEMPLATE_FLAGS + 2].copy_from_slice(&flags.to_le_bytes());
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(subs: &[(&[u8; 4], Vec<u8>)]) -> Rec {
        let subs = subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect();
        Rec { sig: NPC_, form_id: 0x0800_0001, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn drops_unsupported_attack_triplets_only() {
        let mut r = rec(&[
            (b"ATKD", vec![1]),
            (b"ATKE", b"meleeStop\0".to_vec()),
            (b"ATKT", b"x\0".to_vec()),
            (b"ATKD", vec![2]),
            (b"ATKE", b"bite\0".to_vec()),
            (b"ATKT", b"y\0".to_vec()),
        ]);
        assert!(drop_unsupported_attacks(&mut r));
        assert_eq!(r.subs.iter().map(|s| s.data[0]).collect::<Vec<_>>(), vec![2, b'b', b'y']);
    }

    #[test]
    fn template_flags_follow_tpta_slots() {
        let mut tpta = vec![0u8; 52];
        tpta[24] = 1;
        tpta[48] = 1;
        let mut r = rec(&[(b"ACBS", vec![0; 20]), (b"TPTA", tpta)]);
        assert!(sync_template_flags(&mut r, false));
        assert_eq!(u16_at(&r.subs[0].data, 14), Some(0x0040 | 0x1000));
        assert!(!sync_template_flags(&mut r, false));
    }
}
