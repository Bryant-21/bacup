//! FO4 spells, enchantments and perks in Starfield's layouts, and what carries them: actors, races, armor and weapons.
//!
//! - `SPEL.SPIT` and `ENCH.ENIT` 36 → 27 bytes; every effect of a `SPEL`, `ENCH` or `ALCH` gets its flags and its number.
//! - `PERK`: Starfield keeps every rank in the record as a `PRRK` … `PRRF` block, FO4 tags each entry with its rank. A
//!   FO4 perk of several records (`NNAM` names the next) stays several perks, which FO4's scripts and conditions name.
//!   Its perk category is none, so the skills menu leaves it out: that menu has a fixed place for each of its own skills.

use conv_core::plugin::{Rec, Sig};
use conv_rules_fo76::translate::fields::{edit, put, take, Entry};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, Warning, World};

use super::actor::leveled_stats;
use super::behaviour::provider;
use super::creature::Rebuilt;
use super::effects::{Block, FO4_FEET_TO_METERS};
use super::relayout::{fitted, link_at, u32_at, FO4_TO_SF_SPATIAL};
use super::vmad::converted_object;
use crate::translate::perks::REUSED_ENTRY_POINTS;

const FO4_ITEM_LEN: usize = 36;
const SF_ITEM_LEN: usize = 27;
const EFFECT_FLAGS: u32 = 0;

const EPFT_LEVELED_ITEM: u8 = 3;
const EPFT_SPELL: u8 = 5;
const EPFT_ACTOR_VALUE: u8 = 8;

fn item_data(world: &World, sig: &Sig, d: &[u8]) -> Entry {
    let mut b = Block::new(world, sig, d, SF_ITEM_LEN);
    b.copy(&[(0, 0), (4, 4)]);
    if sig == b"SPIT" {
        b.links(&[(32, 23)]);
        b.copy(&[(12, 9), (24, 15)]);
        b.scale(&[(28, 19)], FO4_TO_SF_SPATIAL);
        b.put(8, &[d[8]]);
        b.put(13, &[d[16], d[20]]);
    } else {
        b.links(&[(28, 19), (32, 23)]);
        b.copy(&[(12, 9), (24, 15)]);
        b.put(8, &[d[8]]);
        b.put(13, &[d[16], d[20]]);
    }
    b.done()
}

/// `pre`: the payloads, with their FormIDs as sites for the mapper.
pub fn payloads(world: &World, c: &mut Cand) -> Outcome {
    match &c.source_sig {
        b"SPEL" | b"ENCH" | b"ALCH" => edit(c, |entries| {
            for e in entries {
                match &e.sig {
                    b"SPIT" | b"ENIT" if e.data.len() == FO4_ITEM_LEN => *e = item_data(world, &e.sig, &e.data),
                    b"EFIT" if e.data.len() == 12 => {
                        let area = u32_at(&e.data, 4) as f32 * FO4_FEET_TO_METERS;
                        e.data[4..8].copy_from_slice(&area.to_le_bytes());
                        *e = fitted(b"EFIT", std::mem::take(&mut e.data));
                    }
                    _ => {}
                }
            }
        }),
        b"PERK" => edit(c, |entries| {
            let (mut kind, mut ability) = (0, false);
            for e in entries {
                match &e.sig {
                    b"PRKE" => ability = e.data.first() == Some(&PERK_ABILITY),
                    b"DATA" if ability => link_at(world, e, 0),
                    b"EPFT" => kind = e.data.first().copied().unwrap_or(0),
                    b"EPFD" if matches!(kind, EPFT_LEVELED_ITEM | EPFT_SPELL | EPFT_ACTOR_VALUE) => link_at(world, e, 0),
                    _ => {}
                }
            }
        }),
        _ => {}
    }
    Outcome::KEEP
}

/// The effects of a spell, enchantment or consumable: `EFID`, `EFIT`, its conditions, then its flags and number.
pub(super) fn effects(entries: Vec<Entry>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut count = 0u32;
    let close = |out: &mut Vec<Entry>, count: u32| {
        if count > 0 {
            out.push(fitted(b"EFIF", EFFECT_FLAGS.to_le_bytes().to_vec()));
            out.push(fitted(b"MUID", count.to_le_bytes().to_vec()));
        }
    };
    for e in entries {
        if e.is(b"EFID") {
            close(&mut out, count);
            count += 1;
        }
        out.push(e);
    }
    close(&mut out, count);
    out
}

/// Whether `e` belongs to an effect.
pub(super) fn of_effect(e: &Entry) -> bool {
    matches!(&e.sig, b"EFID" | b"EFIT" | b"CTDA" | b"CIS1" | b"CIS2" | b"MNAM" | b"ZNAM" | b"EFIF" | b"MUID")
}

/// `post`: the subrecord order the record kernel does not know, written as a rebuilt record.
pub fn arrange(_: &World, c: &mut Cand) -> Outcome {
    let mut outcome = Outcome::KEEP;
    match &c.rec.sig {
        b"SPEL" | b"ENCH" => {
            let entries = take(c);
            let first = entries.iter().position(|e| e.is(b"EFID")).unwrap_or(entries.len());
            let mut head = entries;
            let tail = head.split_off(first);
            if !head.iter().any(|e| e.is(b"ODTY")) {
                let at = head.iter().position(|e| e.is(b"OBND")).map_or(0, |at| at + 1);
                head.insert(at, fitted(b"ODTY", vec![0; 4]));
            }
            head.extend(effects(tail));
            put(c, head);
        }
        b"PERK" => {
            let entries = take(c);
            let (entries, warnings) = perk(entries);
            outcome.warnings = warnings;
            put(c, entries);
        }
        _ => return outcome,
    }
    c.reports.push(Box::new(Rebuilt(c.rec.clone())));
    outcome
}

/// The effect type whose `DATA` is the spell it gives.
const PERK_ABILITY: u8 = 1;
/// Perks both games' tools place in no skill group.
const PERK_CATEGORY_NONE: u8 = 0;
/// The value every vanilla rank has.
const PERK_RANK: u32 = 2;

fn perk(entries: Vec<Entry>) -> (Vec<Entry>, Vec<Warning>) {
    let (mut head, mut conditions, mut description, mut warnings) = (Vec::new(), Vec::new(), None, Vec::new());
    let (mut data, mut effect): ([u8; 5], Vec<Entry>) = ([0; 5], Vec::new());
    let mut effects: Vec<(u8, Vec<Entry>)> = Vec::new();
    for e in entries {
        if !effect.is_empty() || e.is(b"PRKE") {
            let closes = e.is(b"PRKF");
            effect.push(e);
            if closes {
                let effect = std::mem::take(&mut effect);
                let head = &effect[0].data;
                let entry_point = effect.iter().find(|e| e.is(b"DATA")).and_then(|e| e.data.first().copied());
                match REUSED_ENTRY_POINTS.iter().find(|(id, ..)| head[0] == 2 && Some(*id) == entry_point) {
                    Some((_, sf, fo4)) => warnings.push(Warning::new("fo4_perk_entry_dropped", format!("{fo4} is Starfield's {sf}"))),
                    None => effects.push((head.get(1).copied().unwrap_or(0), effect)),
                }
            }
            continue;
        }
        match &e.sig {
            b"DATA" => e.data.iter().zip(&mut data).for_each(|(from, to)| *to = *from),
            b"CTDA" | b"CIS1" | b"CIS2" => conditions.push(e),
            b"DESC" => {
                description = Some(e.clone());
                head.push(e);
            }
            // The next perk, the pick sound and the Vault Boy clip have no place in a Starfield perk.
            b"NNAM" | b"SNAM" | b"FNAM" => {}
            _ => head.push(e),
        }
    }
    let [trait_, _, ranks, playable, hidden] = data;
    head.push(fitted(b"DATA", vec![PERK_CATEGORY_NONE, 0, 0, u8::from(trait_ != 0) | u8::from(playable != 0) << 1 | u8::from(hidden != 0) << 2]));
    let ranks = effects.iter().map(|(rank, _)| rank.saturating_add(1)).max().unwrap_or(1).max(ranks).max(1);
    for rank in 0..ranks {
        head.push(fitted(b"PRRK", Vec::new()));
        head.append(&mut conditions);
        for (_, effect) in effects.iter_mut().filter(|(r, _)| *r == rank) {
            head.append(effect);
        }
        head.extend(description.clone());
        head.push(fitted(b"PRUC", PERK_RANK.to_le_bytes().to_vec()));
        head.push(fitted(b"PRRF", Vec::new()));
    }
    (head, warnings)
}

/// `ACBS` use-template flag and `TPTA` slot of an actor's spells and perks.
const SPELL_LIST: usize = 3;

/// `post`, after the rebuild on a vanilla record: the FO4 enchantment of armor and weapons, and the FO4 spells and perks
/// of races and actors on top of the template's own.
pub fn carriers(world: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.source_sig, b"ARMO" | b"WEAP" | b"RACE" | b"NPC_") || world.names.name(c.source.plugin) != world.source.name {
        return Outcome::KEEP;
    }
    let Some(own) = world.source.read(world.source.own_index() << 24 | c.source.local) else { return Outcome::KEEP };
    let link = |data: &[u8]| data.get(..4).and_then(|d| converted_object(world, u32_at(d, 0)));
    let forms = |rec: &Rec, sig: &Sig| -> Vec<(FormKey, u8)> { rec.subs.iter().filter(|s| s.sig == *sig).filter_map(|s| Some((link(&s.data)?, s.data.get(4).copied().unwrap_or(0)))).collect() };
    let after = |entries: &[Entry], sigs: &[&Sig]| entries.iter().rposition(|e| sigs.contains(&&e.sig)).map_or(entries.len(), |at| at + 1);
    match &c.source_sig {
        b"ARMO" | b"WEAP" => {
            let enchantment = own.first(b"EITM").and_then(link);
            let amount = own.first(b"EAMT").filter(|d| enchantment.is_some() && d.len() == 2).map(|d| fitted(b"EAMT", d.to_vec()));
            if enchantment.is_none() && c.rec.position(b"EITM").is_none() {
                return Outcome::KEEP;
            }
            let anchors: &[&Sig] = if c.source_sig == *b"ARMO" { &[b"EDID", b"OBND", b"ODTY", b"PTT2", b"FULL"] } else { &[b"EDID", b"OBND", b"ODTY", b"FULL", b"FLLD"] };
            edit(c, |entries| {
                entries.retain(|e| !matches!(&e.sig, b"EITM" | b"EAMT"));
                let objects = entries.iter().position(|e| matches!(&e.sig, b"OBTE" | b"ETYP" | b"MOD2")).unwrap_or(entries.len());
                let at = after(&entries[..objects], anchors);
                entries.splice(at..at, enchantment.map(|key| Entry::fk(b"EITM", key)).into_iter().chain(amount));
            });
        }
        b"RACE" => {
            let spells = forms(&own, b"SPLO");
            edit(c, |entries| add_spells(entries, &spells, &[b"EDID", b"FULL", b"DESC", b"SPLO"]));
        }
        _ => {
            if leveled_stats(world, &own).is_some() {
                return Outcome::KEEP;
            }
            let list = provider(world, own, SPELL_LIST);
            let (spells, perks) = (forms(&list, b"SPLO"), forms(&list, b"PRKR"));
            if spells.is_empty() && perks.is_empty() {
                return Outcome::KEEP;
            }
            edit(c, |entries| {
                add_spells(entries, &spells, &[b"RNAM", b"SPLO"]);
                let have: Vec<_> = entries.iter().filter(|e| e.is(b"PRKR")).map(form_of).collect();
                let own: Vec<Entry> = entries.iter().filter(|e| e.is(b"PRKR")).cloned().collect();
                let added = perks.iter().filter(|(key, _)| !have.contains(&Some(*key))).map(|(key, rank)| {
                    let data = [&key.local.to_le_bytes()[..], &[*rank]].concat();
                    Entry { sites: vec![(0, SiteKind::FormRef(*key))], ..fitted(b"PRKR", data) }
                });
                let rows: Vec<Entry> = own.into_iter().chain(added).collect();
                entries.retain(|e| !matches!(&e.sig, b"PRKZ" | b"PRKR"));
                let count = (!rows.is_empty()).then(|| fitted(b"PRKZ", (rows.len() as u32).to_le_bytes().to_vec()));
                let at = after(entries, &[b"RNAM", b"SPLO", b"WNAM", b"ECOR"]);
                entries.splice(at..at, count.into_iter().chain(rows));
                if let Some(acbs) = entries.iter_mut().find(|e| e.is(b"ACBS") && e.data.len() >= 16) {
                    acbs.data[14] &= !(1 << SPELL_LIST);
                }
            });
        }
    }
    Outcome::KEEP
}

fn form_of(e: &Entry) -> Option<FormKey> {
    e.sites.iter().find_map(|(at, kind)| match kind {
        SiteKind::FormRef(key) if *at == 0 => Some(*key),
        _ => None,
    })
}

fn add_spells(entries: &mut Vec<Entry>, spells: &[(FormKey, u8)], after: &[&Sig]) {
    let have: Vec<_> = entries.iter().filter(|e| e.is(b"SPLO")).map(form_of).collect();
    let at = entries.iter().rposition(|e| after.contains(&&e.sig)).map_or(entries.len(), |at| at + 1);
    entries.splice(at..at, spells.iter().filter(|(key, _)| !have.contains(&Some(*key))).map(|(key, _)| Entry::fk(b"SPLO", *key)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(sig: &Sig, d: &[u8]) -> Entry {
        Entry::bytes(sig, d)
    }

    #[test]
    fn a_perk_groups_its_entries_by_rank() {
        let effect = |rank: u8, entry_point: u8| vec![b(b"PRKE", &[2, rank, 0]), b(b"DATA", &[entry_point, 3, 1]), b(b"PRKF", &[])];
        let mut entries = vec![Entry::str(b"EDID", "Gun"), b(b"DESC", &[1, 0, 0, 0]), b(b"CTDA", &[0; 32]), b(b"DATA", &[0, 0, 3, 1, 0]), b(b"NNAM", &[9; 4])];
        entries.extend([effect(1, 35), effect(0, 36), effect(0, 155)].concat());
        let (out, warnings) = perk(entries);
        let sigs: Vec<_> = out.iter().map(|e| std::str::from_utf8(&e.sig).unwrap()).collect();
        let rank = ["DESC", "PRUC", "PRRF"];
        let want: Vec<&str> = ["EDID", "DESC", "DATA", "PRRK", "CTDA", "PRKE", "DATA", "PRKF"].into_iter().chain(rank).chain(["PRRK", "PRKE", "DATA", "PRKF"]).chain(rank).chain(["PRRK"]).chain(rank).collect();
        assert_eq!(sigs, want);
        assert_eq!((out[2].data.as_slice(), out[6].data[0]), ([0, 0, 0, 2].as_slice(), 36));
        assert_eq!(warnings.len(), 1, "Starfield reuses entry point 155");
    }

    #[test]
    fn every_effect_is_flagged_and_numbered_after_its_conditions() {
        let out = effects(vec![b(b"EFID", &[1; 4]), b(b"EFIT", &[0; 12]), b(b"CTDA", &[0; 32]), b(b"EFID", &[2; 4]), b(b"EFIT", &[0; 12])]);
        let sigs: Vec<_> = out.iter().map(|e| std::str::from_utf8(&e.sig).unwrap()).collect();
        assert_eq!(sigs, ["EFID", "EFIT", "CTDA", "EFIF", "MUID", "EFID", "EFIT", "EFIF", "MUID"]);
        assert_eq!((out[4].data[0], out[8].data[0]), (1, 2));
    }
}
