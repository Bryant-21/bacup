//! Expands ARMA additional races from RACE armor compatibility. FO76 custom humanoid races can use a vanilla
//! armor race (`LostRace` -> `HumanRace`), but FO4 does not reliably apply an armor addon to the custom race
//! when only the armor race is in `ARMA.RNAM`/`MODL`. An ARMA that supports the armor race therefore gains
//! the custom race in its additional-race `MODL` list. `SRAC` shares animation, not armor: a shared addon an
//! armor names explicitly also gains the subgraph race, but only where it does not overlap the slots of an
//! addon made for that race. From FO76 only, master addons that gain a race are added as overrides; no other
//! converted plugin may override an FO4 record.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use crate::family::{Ctx, Tally, u32_at};

const HUMAN_RACE: u32 = 0x01_3746;
const HUMAN_CHILD_RACE: u32 = 0x11_D83F;

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let mut expansions: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
    let mut subgraph_races: FxHashMap<FormKey, FormKey> = FxHashMap::default();
    if matches!(ctx.source_game.as_str(), "fnv" | "fo3" | "skyrimse")
        && let Some(plugin) = world.plugin_id("Fallout4.esm")
    {
        expansions.insert(FormKey { plugin, local: HUMAN_RACE }, vec![FormKey { plugin, local: HUMAN_CHILD_RACE }]);
    }
    for raw in world.target_form_ids(b"RACE") {
        let Some(rec) = world.target_record(raw) else { continue };
        let race = world.target_key(raw);
        if let Some(armor_race) = reference(world, &rec, b"RNAM").filter(|r| *r != race) {
            let races = expansions.entry(armor_race).or_default();
            if !races.contains(&race) {
                races.push(race);
            }
        } else if let Some(parent) = reference(world, &rec, b"SRAC").filter(|r| *r != race) {
            subgraph_races.insert(race, parent);
        }
    }
    if expansions.is_empty() && subgraph_races.is_empty() {
        return Ok(tally);
    }

    let arma_ids = world.target_form_ids(b"ARMA");
    let existing: FxHashSet<FormKey> = arma_ids.iter().map(|raw| world.target_key(*raw)).collect();
    let (referenced, addon_races) = referenced_addons(world, &subgraph_races)?;

    for raw in arma_ids {
        let Some(mut rec) = world.target_record(raw) else { continue };
        let key = world.target_key(raw);
        let added = augment(world, &mut rec, &expansions, addon_races.get(&key).map(Vec::as_slice).unwrap_or(&[]));
        if added > 0 {
            tally.changed += 1;
            tally.added += added;
            tally.upserts.push(world.encode_target_record(rec)?);
        }
    }

    if ctx.source_game != "fo76" {
        return Ok(tally);
    }
    // shortcut: overrides are added in FormKey order.
    let mut masters: Vec<FormKey> = referenced.into_iter().filter(|fk| !existing.contains(fk)).collect();
    masters.sort_by(|a, b| (world.name(*a).to_ascii_lowercase(), a.local).cmp(&(world.name(*b).to_ascii_lowercase(), b.local)));
    for fk in masters {
        let Ok(mut rec) = world.master_record_for_target(fk) else {
            tally.warnings.push("expand_arma_races_from_armor_race:referenced_master_arma_read_err".into());
            continue;
        };
        if rec.sig != *b"ARMA" {
            continue;
        }
        if augment(world, &mut rec, &expansions, addon_races.get(&fk).map(Vec::as_slice).unwrap_or(&[])) > 0 {
            tally.upserts.push(world.encode_target_record(rec)?);
            tally.added += 1;
        }
    }
    Ok(tally)
}

fn reference(world: &World<'_>, rec: &Rec, sig: &[u8; 4]) -> Option<FormKey> {
    let raw = u32_at(rec.first(sig)?, 0)?;
    Some(world.target_key(raw)).filter(|fk| fk.local != 0 && raw != 0)
}

fn supported_races(world: &World<'_>, rec: &Rec) -> Vec<FormKey> {
    rec.subs
        .iter()
        .filter(|s| matches!(&s.sig, b"RNAM" | b"MODL"))
        .filter_map(|s| u32_at(&s.data, 0).filter(|raw| *raw != 0))
        .map(|raw| world.target_key(raw))
        .collect()
}

fn biped_slots(rec: &Rec) -> u64 {
    rec.first(b"BOD2").and_then(|d| u32_at(d, 0)).map_or(0, u64::from)
}

fn referenced_addons(world: &mut World<'_>, subgraph_races: &FxHashMap<FormKey, FormKey>) -> Result<(FxHashSet<FormKey>, FxHashMap<FormKey, Vec<FormKey>>), ConversionError> {
    let mut referenced = FxHashSet::default();
    let mut addon_races: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
    for raw in world.target_form_ids(b"ARMO") {
        let Some(armor) = world.target_record(raw) else { continue };
        let addon_keys: Vec<FormKey> = armor
            .subs
            .iter()
            .filter(|s| s.sig == *b"MODL")
            .filter_map(|s| u32_at(&s.data, 0).filter(|r| *r != 0))
            .map(|r| world.target_key(r))
            .filter(|fk| fk.local != 0)
            .collect();
        referenced.extend(addon_keys.iter().copied().filter(|fk| !world.is_target_plugin(*fk)));
        let Some(race) = reference(world, &armor, b"RNAM") else { continue };
        let Some(parent) = subgraph_races.get(&race).copied() else { continue };
        let mut addons = Vec::new();
        for addon in addon_keys {
            let rec = match world.target_raw(addon).and_then(|r| world.target_record(r)) {
                Some(rec) => Some(rec),
                None if !world.is_target_plugin(addon) => world.master_record_for_target(addon).ok(),
                None => None,
            };
            if let Some(rec) = rec.filter(|r| r.sig == *b"ARMA") {
                addons.push((addon, rec));
            }
        }
        let covered = addons.iter().filter(|(_, a)| supported_races(world, a).contains(&race)).fold(0, |mask, (_, a)| mask | biped_slots(a));
        for (key, addon) in &addons {
            let races = supported_races(world, addon);
            if !races.contains(&race) && races.contains(&parent) && biped_slots(addon) & covered == 0 {
                let entry = addon_races.entry(*key).or_default();
                if !entry.contains(&race) {
                    entry.push(race);
                }
            }
        }
    }
    Ok((referenced, addon_races))
}

/// Adds the races the addon should also support as `MODL`s after its last `MODL` (else before the first
/// post-race subrecord); returns how many.
fn augment(world: &World<'_>, rec: &mut Rec, expansions: &FxHashMap<FormKey, Vec<FormKey>>, additional: &[FormKey]) -> u32 {
    let applicable: Vec<FormKey> = supported_races(world, rec).into_iter().filter(|fk| fk.local != 0).collect();
    let mut to_add: Vec<FormKey> = additional.iter().copied().filter(|r| !applicable.contains(r)).collect();
    let mut seen = FxHashSet::default();
    for race in applicable.iter().filter(|r| seen.insert(**r)) {
        for expanded in expansions.get(race).into_iter().flatten() {
            if !applicable.contains(expanded) && !to_add.contains(expanded) {
                to_add.push(*expanded);
            }
        }
    }
    let encoded: Vec<u32> = to_add.iter().filter_map(|fk| world.target_raw(*fk)).collect();
    if encoded.is_empty() {
        return 0;
    }
    let mut at = rec.subs.iter().rposition(|s| s.sig == *b"MODL").map(|i| i + 1).unwrap_or_else(|| {
        rec.subs.iter().position(|s| matches!(&s.sig, b"SNDD" | b"ONAM" | b"BSMP" | b"BSMB" | b"BSMS" | b"BSMR")).unwrap_or(rec.subs.len())
    });
    for raw in &encoded {
        rec.subs.insert(at, Sub { sig: *b"MODL", data: raw.to_le_bytes().to_vec() });
        at += 1;
    }
    encoded.len() as u32
}

#[cfg(test)]
mod tests {
    use conv_core::plugin::Plugin;

    use super::*;

    fn rec(sig: &[u8; 4], form_id: u32, refs: &[(&[u8; 4], u32)]) -> Rec {
        Rec {
            sig: *sig,
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: refs.iter().map(|(sig, raw)| Sub { sig: **sig, data: raw.to_le_bytes().to_vec() }).collect(),
        }
    }

    #[test]
    fn children_wear_the_human_armor_of_games_without_fo4_child_addons() {
        let records = [rec(b"ARMA", 0x0100_0901, &[(b"RNAM", HUMAN_RACE)]), rec(b"ARMA", 0x0100_0902, &[(b"RNAM", 0x0100_0900)])];
        for (source_game, children) in [("fnv", true), ("fo3", true), ("skyrimse", true), ("fo76", false), ("starfield", false)] {
            let mut host = crate::misc::armor_hand_slots::tests::Passthrough;
            let mut world = World::new(Plugin::from_records("Out.esm", &["Fallout4.esm"], &records).unwrap(), vec![], None).with_host(&mut host);
            let tally = run(&mut world, &Ctx { source_game: source_game.into(), ..Ctx::default() }).unwrap();
            let gained: Vec<_> = tally.upserts.iter().map(|r| (r.form_id, r.first(b"MODL").and_then(|d| u32_at(d, 0)))).collect();
            assert_eq!(gained, if children { vec![(0x0100_0901, Some(HUMAN_CHILD_RACE))] } else { vec![] }, "{source_game}");
        }
    }

    #[test]
    fn only_fo76_overrides_master_addons() {
        let records = [rec(b"RACE", 0x0100_0900, &[(b"RNAM", HUMAN_RACE)]), rec(b"ARMO", 0x0100_0902, &[(b"RNAM", HUMAN_RACE), (b"MODL", 0x0D67)])];
        for (source_game, overrides) in [("fo76", true), ("skyrimse", false), ("fnv", false), ("fo3", false), ("oblivion", false), ("starfield", false)] {
            let mut world = World::new(Plugin::from_records("Out.esm", &["Fallout4.esm"], &records).unwrap(), vec![], None);
            let tally = run(&mut world, &Ctx { source_game: source_game.into(), ..Ctx::default() }).unwrap();
            assert_eq!(!tally.warnings.is_empty(), overrides, "{source_game}");
            assert!(tally.upserts.is_empty(), "{source_game}");
        }
    }
}
