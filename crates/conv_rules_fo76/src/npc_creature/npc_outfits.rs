//! `materialize_legacy_npc_outfits` (fo3/fnv/oblivion -> fo4): legacy actors wear their inventory, FO4 actors
//! wear their default outfit. Each source NPC mapped to an own target NPC with no non-null DOFT gets a new
//! OTFT `<plugin stem>_OTFT_<source id>` listing its mapped armor and wearable-only leveled lists, and a DOFT
//! pointing at it. One of each outfit item leaves the NPC's inventory, since the outfit adds it. A list that
//! gives every entry and mixes wearable and other items is spelled out in the NPC's own inventory first (the
//! shared LVLI stays).

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use super::u32_at;
use super::{BuildCtx, Outcome, Rules};
use conv_core::engine::RuleFactory;
use super::support::MemberOrder;

pub const MATERIALIZE_LEGACY_OUTFITS: RuleFactory = RuleFactory { name: "materialize_legacy_npc_outfits", build: |c| super::rule_set(build(c)) };

fn build(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if !matches!(ctx.source_game, "fnv" | "fo3" | "oblivion") || ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(LegacyOutfits(MemberOrder::for_game(ctx.target_game)?))))
}

struct LegacyOutfits(MemberOrder);

impl Rules for LegacyOutfits {
    fn run(&self, w: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        let Some(source) = w.source.clone() else { return out };
        let mut ids = source.form_ids(b"NPC_").to_vec();
        ids.sort_unstable_by_key(|id| id & 0x00FF_FFFF);
        let stem = w.target.name.trim_end_matches(".esm").trim_end_matches(".esp").trim_end_matches(".esl").to_string();
        let (mut outfits, mut npcs) = (Vec::new(), Vec::new());
        for id in ids {
            let source_key = w.source_key(id);
            let Some(target) = w.map_source(source_key).filter(|t| w.is_target_plugin(*t)) else { continue };
            let (Some(source_npc), Some(mut npc)) = (source.read(id), w.target_raw(target).and_then(|raw| w.target_record(raw)))
            else {
                continue;
            };
            if npc.subs.iter().any(|s| s.sig == *b"DOFT" && u32_at(&s.data, 0).is_some_and(|r| r & 0x00FF_FFFF != 0)) {
                continue;
            }
            let mut wearables: Vec<u32> = Vec::new();
            let mut spelled_out: Vec<(u32, Vec<Leaf>)> = Vec::new();
            for cnto in source_npc.subs.iter().filter(|s| s.sig == *b"CNTO") {
                let Some(item) = u32_at(&cnto.data, 0).and_then(|raw| strict_source_key(w, raw)) else { continue };
                if let Some(raw) = outfit_item(w, item, &mut Vec::new()) {
                    wearables.push(raw);
                } else if let Some(leaves) = every_entry(w, item, &mut Vec::new()).filter(|l| l.iter().any(|leaf| leaf.wearable))
                    && let Some(list) = w.map_source(item).and_then(|t| w.target_raw(t))
                {
                    wearables.extend(leaves.iter().filter(|leaf| leaf.wearable).map(|leaf| leaf.raw));
                    spelled_out.push((list, leaves));
                }
            }
            let mut armor: Vec<u32> = Vec::new();
            for raw in wearables {
                if !armor.contains(&raw) {
                    armor.push(raw);
                }
            }
            if armor.is_empty() {
                continue;
            }
            let key = conv_core::converter_ids::ConverterKey::new("OTFT.legacy", conv_core::converter_ids::form(w.name(source_key), source_key.local));
            let synthetic = FormKey { plugin: w.intern(&format!("__legacy_outfit__:{key}")), local: 1 };
            let outfit = match w.allocate_keyed(synthetic, &key).map(|fk| w.target_raw(fk)) {
                Ok(Some(raw)) => raw,
                Ok(None) => continue,
                Err(error) => {
                    out.report.fail(MATERIALIZE_LEGACY_OUTFITS.name, error.to_string());
                    return out;
                }
            };
            let edid = format!("{stem}_OTFT_{:06X}\0", id & 0x00FF_FFFF).into_bytes();
            let inam = armor.iter().flat_map(|r| r.to_le_bytes()).collect::<Vec<u8>>();
            outfits.push(Rec {
                sig: *b"OTFT",
                form_id: outfit,
                flags: 0,
                version_control: 0,
                form_version: 131,
                version2: 0,
                subs: vec![Sub { sig: *b"EDID", data: edid }, Sub { sig: *b"INAM", data: inam }],
            });
            for (list, leaves) in &spelled_out {
                spell_out_list(&mut npc, *list, leaves);
            }
            take_outfit_items_from_inventory(&mut npc, &armor);
            npc.remove_all(b"DOFT");
            self.0.insert(&mut npc, Sub { sig: *b"DOFT", data: outfit.to_le_bytes().to_vec() });
            npcs.push(npc);
        }
        out.report.changed(MATERIALIZE_LEGACY_OUTFITS.name, npcs.len());
        for outfit in outfits {
            w.add(outfit);
        }
        w.commit(npcs);
        out
    }
}

/// One of each outfit item leaves the inventory (with its COED once none is left): the outfit adds it. FO4
/// marks a COED-free inventory copy of an outfit item as worn, and once any item is marked
/// (`TESObjectREFR::HasOutfitItems`) adds none of the others, so an outfit item whose copy carries a COED
/// stayed in the bag (Lucas Simms' duster beside his worn hat).
fn take_outfit_items_from_inventory(npc: &mut Rec, outfit: &[u32]) {
    let mut pending = outfit.to_vec();
    let mut drop = vec![false; npc.subs.len()];
    for at in 0..npc.subs.len() {
        let sub = &mut npc.subs[at];
        if sub.sig != *b"CNTO" || sub.data.len() < 8 {
            continue;
        }
        let Some(i) = u32_at(&sub.data, 0).and_then(|item| pending.iter().position(|p| *p == item)) else { continue };
        pending.swap_remove(i);
        let count = i32::from_le_bytes(sub.data[4..8].try_into().expect("8-byte CNTO")) - 1;
        if count > 0 {
            sub.data[4..8].copy_from_slice(&count.to_le_bytes());
            continue;
        }
        drop[at] = true;
        if npc.subs.get(at + 1).is_some_and(|s| s.sig == *b"COED") {
            drop[at + 1] = true;
        }
    }
    let mut drop = drop.into_iter();
    npc.subs.retain(|_| !drop.next().unwrap_or(false));
    let items = npc.subs.iter().filter(|s| s.sig == *b"CNTO").count() as u32;
    for coct in npc.subs.iter_mut().filter(|s| s.sig == *b"COCT") {
        coct.data = items.to_le_bytes().to_vec();
    }
    if items == 0 {
        npc.remove_all(b"COCT");
    }
}

fn spell_out_list(npc: &mut Rec, list: u32, leaves: &[Leaf]) {
    let mut at = 0;
    while at < npc.subs.len() {
        let sub = &npc.subs[at];
        if sub.sig != *b"CNTO" || sub.data.len() < 8 || u32_at(&sub.data, 0) != Some(list) {
            at += 1;
            continue;
        }
        let count = i32::from_le_bytes(sub.data[4..8].try_into().expect("8-byte CNTO"));
        let rows = leaves.iter().map(|leaf| Sub { sig: *b"CNTO", data: [leaf.raw.to_le_bytes(), (leaf.count * count).to_le_bytes()].concat() });
        npc.subs.splice(at..=at, rows);
        at += leaves.len();
    }
}

struct Leaf {
    raw: u32,
    count: i32,
    wearable: bool,
}

/// What one copy of a list that gives every entry hands out, through nested such lists that are not
/// wearable-only: target FormID, count and whether an outfit can hold it. None for any other item.
/// shortcut: a list the FO3/FNV split moved into FNV.esm is not spelled out (no FO3 NPC carries a mixed
/// one); give it `moved_outfit_item`'s master-space walk if one ever does.
fn every_entry(w: &World, item: FormKey, visiting: &mut Vec<FormKey>) -> Option<Vec<Leaf>> {
    if visiting.len() >= 128 || visiting.contains(&item) { return None; }
    let source = w.source_record(item)?;
    if source.sig != *b"LVLI" || !gives_every_entry(&source) { return None; }
    visiting.push(item);
    let mut leaves = Vec::new();
    for entry in source.subs.iter().filter(|s| s.sig == *b"LVLO") {
        let Some(child) = u32_at(&entry.data, 4).and_then(|raw| strict_source_key(w, raw)) else { continue };
        let count = entry.data.get(8..10).map_or(1, |c| u16::from_le_bytes([c[0], c[1]]) as i32);
        let wearable = outfit_item(w, child, &mut Vec::new()).is_some();
        if !wearable && let Some(nested) = every_entry(w, child, visiting) {
            leaves.extend(nested.into_iter().map(|leaf| Leaf { count: leaf.count * count, ..leaf }));
        } else if let Some(raw) = w.map_source(child).and_then(|t| w.target_raw(t)) {
            leaves.push(Leaf { raw, count, wearable });
        }
    }
    visiting.pop();
    Some(leaves)
}

/// Use All with no chance of nothing.
fn gives_every_entry(list: &Rec) -> bool {
    let byte = |sig: &[u8; 4]| list.first(sig).and_then(|d| d.first().copied()).unwrap_or(0);
    byte(b"LVLF") & 0x04 != 0
        && byte(b"LVLD") == 0
        && list.first(b"LVLG").and_then(|g| u32_at(g, 0)).unwrap_or(0) == 0
        && list.subs.iter().filter(|s| s.sig == *b"LVLO").all(|e| e.data.get(..2).is_some_and(|l| u16::from_le_bytes([l[0], l[1]]) <= 1))
}

fn outfit_item(w: &World, item: FormKey, visiting: &mut Vec<FormKey>) -> Option<u32> {
    if visiting.len() >= 128 || visiting.contains(&item) { return None; }
    let target = w.map_source(item)?;
    let Some(source) = w.source_record(item) else {
        return if w.is_target_plugin(target) { None } else { moved_outfit_item(w, target, visiting) };
    };
    if matches!(&source.sig, b"ARMO" | b"CLOT") { return target_armo(w, target); }
    if source.sig != *b"LVLI" || w.record(target)?.sig != *b"LVLI" { return None; }
    visiting.push(item);
    let entries: Vec<_> = source.subs.iter().filter(|s| s.sig == *b"LVLO").collect();
    let wearable = !entries.is_empty() && entries.iter().all(|entry| {
        u32_at(&entry.data, 4).and_then(|raw| strict_source_key(w, raw))
            .and_then(|child| outfit_item(w, child, visiting)).is_some()
    });
    visiting.pop();
    wearable.then(|| w.target_raw(target)).flatten()
}

fn moved_outfit_item(w: &World, target: FormKey, visiting: &mut Vec<FormKey>) -> Option<u32> {
    if visiting.len() >= 128 || visiting.contains(&target) { return None; }
    let rec = w.record(target)?;
    if rec.sig == *b"ARMO" { return target_armo(w, target); }
    if rec.sig != *b"LVLI" { return None; }
    let owner = w.masters.iter().find(|m| m.name.eq_ignore_ascii_case(w.name(target)))?;
    visiting.push(target);
    let entries: Vec<_> = rec.subs.iter().filter(|s| s.sig == *b"LVLO").collect();
    let wearable = !entries.is_empty() && entries.iter().all(|entry| {
        let Some(raw) = u32_at(&entry.data, 4).filter(|raw| *raw != 0) else { return false };
        let name = owner.masters.get((raw >> 24) as usize).unwrap_or(&owner.name);
        w.plugin_id(name)
            .and_then(|plugin| moved_outfit_item(w, FormKey { plugin, local: raw & 0x00FF_FFFF }, visiting))
            .is_some()
    });
    visiting.pop();
    wearable.then(|| w.target_raw(target)).flatten()
}

fn strict_source_key(w: &World, raw: u32) -> Option<FormKey> {
    let source = w.source.as_ref()?;
    (raw != 0 && raw >> 24 <= source.own_index()).then(|| w.source_key(raw))
}

fn target_armo(w: &World, fk: FormKey) -> Option<u32> {
    let raw = w.target_raw(fk)?;
    let rec = if w.is_target_plugin(fk) {
        w.target_record(raw)?
    } else {
        let master = w.masters.iter().find(|m| m.name.eq_ignore_ascii_case(w.name(fk)))?;
        master.read((master.own_index() << 24) | fk.local)?
    };
    (rec.sig == *b"ARMO").then_some(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::npc_creature::test_plugin::{plugin, rec, sub};
    use conv_core::mapper::MapperTable;
    use std::sync::Arc;

    fn outfit_ids(npcs: &[u32], registry: conv_core::converter_ids::Registry) -> Vec<conv_core::converter_ids::RegistryEntry> {
        let cnto = || sub(b"CNTO", [0x801u32.to_le_bytes(), 1i32.to_le_bytes()].concat());
        let mut source_records = vec![rec(b"CLOT", 0x801, vec![])];
        let mut target_records = vec![rec(b"ARMO", 0x01000801, vec![])];
        for &npc in npcs {
            source_records.push(rec(b"NPC_", npc, vec![cnto()]));
            target_records.push(rec(b"NPC_", 0x01000000 | npc, vec![]));
        }
        let source = plugin("Oblivion.esm", &[], &source_records);
        let target = plugin("Out.esm", &["Fallout4.esm"], &target_records);
        let registry = Arc::new(registry);
        let map = npcs.iter().chain(&[0x801]).map(|id| (("Oblivion.esm".into(), *id), ("Out.esm".into(), *id))).collect();
        let table = MapperTable { map, next_object_id: registry.cursor_start("Out.esm"), floor: 0x900, ..Default::default() };
        let mut w = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&table).with_converter_ids(conv_core::converter_ids::ConverterIds::new(registry));
        let rules = build(&BuildCtx { source_game: "oblivion", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        rules.run(&mut w);
        w.into_output().converter_ids
    }

    #[test]
    fn outfits_keep_their_ids_when_another_npc_comes_first() {
        use conv_core::converter_ids::Registry;
        let first = outfit_ids(&[0x810, 0x820], Registry::default());
        assert_eq!(first.len(), 2);
        let second = outfit_ids(&[0x805, 0x810, 0x820], Registry::from_entries(first.clone()).unwrap());
        assert_eq!(second.len(), 3);
        assert!(first.iter().all(|entry| second.contains(entry)), "{first:?} vs {second:?}");
    }

    #[test]
    fn use_all_lists_give_their_armor_to_the_outfit_and_keep_the_rest() {
        let cnto = |raw: u32| sub(b"CNTO", [raw.to_le_bytes(), 1i32.to_le_bytes()].concat());
        let row = |id: u32| sub(b"LVLO", [1u32.to_le_bytes(), id.to_le_bytes(), 1u32.to_le_bytes()].concat());
        let list = |id: u32, flags: u8, rows: &[u32]| {
            let head = [sub(b"LVLD", vec![0]), sub(b"LVLF", vec![flags])];
            rec(b"LVLI", id, head.into_iter().chain(rows.iter().map(|r| row(*r))).collect())
        };
        let items = |base: u32| vec![rec(b"WEAP", base | 1, vec![]), rec(b"ARMO", base | 2, vec![]), rec(b"ARMO", base | 3, vec![])];
        let lists = |base: u32| {
            vec![list(base | 0x10, 4, &[base | 0x11, base | 3]), list(base | 0x11, 4, &[base | 1, base | 2]), list(base | 0x12, 0, &[base | 1, base | 2])]
        };
        let source = plugin("Fallout3.esm", &[], &[
            &[rec(b"NPC_", 0x800, vec![cnto(0x810)]), rec(b"NPC_", 0x820, vec![cnto(0x812)])][..], &items(0x800), &lists(0x800),
        ].concat());
        let target = plugin("Out.esm", &["Fallout4.esm"], &[
            &[rec(b"NPC_", 0x0100_0800, vec![cnto(0x0100_0810)]), rec(b"NPC_", 0x0100_0820, vec![cnto(0x0100_0812)])][..],
            &items(0x0100_0800), &lists(0x0100_0800),
        ].concat());
        let table = MapperTable { map: (0x800..=0x820).map(|id| (("Fallout3.esm".into(), id), ("Out.esm".into(), id))).collect(), next_object_id: 0x900, ..Default::default() };
        let mut w = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&table);
        let rules = build(&BuildCtx { source_game: "fo3", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        assert_eq!(rules.run(&mut w).report.total_changed(), 1);
        let outfit = w.target_record(0x0100_0900).unwrap();
        assert_eq!(outfit.first(b"INAM"), Some([0x0100_0802u32.to_le_bytes(), 0x0100_0803u32.to_le_bytes()].concat().as_slice()));
        let inventory = |id: u32| w.target_record(id).unwrap().subs.iter().filter(|s| s.sig == *b"CNTO").map(|s| s.data.clone()).collect::<Vec<_>>();
        assert_eq!(inventory(0x0100_0800), [[0x0100_0801u32.to_le_bytes(), 1i32.to_le_bytes()].concat()]);
        assert_eq!(inventory(0x0100_0820), [[0x0100_0812u32.to_le_bytes(), 1i32.to_le_bytes()].concat()]);
        assert_eq!(w.target_record(0x0100_0810).unwrap().subs.len(), 4, "the shared list keeps its entries");
    }

    #[test]
    fn outfit_items_leave_the_inventory_with_their_coed() {
        let cnto = |raw: u32, count: i32| sub(b"CNTO", [raw.to_le_bytes(), count.to_le_bytes()].concat());
        let coed = || sub(b"COED", [0u32.to_le_bytes(), 0u32.to_le_bytes(), 0.4f32.to_le_bytes()].concat());
        let inventory = |base: u32| vec![cnto(base | 1, 1), cnto(base | 2, 2), coed(), cnto(base | 3, 1), cnto(base | 4, 1), coed()];
        let source = plugin("Mod.esm", &[], &[
            rec(b"NPC_", 0x800, inventory(0x900)),
            rec(b"KEYM", 0x901, vec![]), rec(b"ARMO", 0x902, vec![]), rec(b"WEAP", 0x903, vec![]), rec(b"ARMO", 0x904, vec![]),
        ]);
        let target = plugin("Out.esm", &[], &[
            rec(b"NPC_", 0x800, inventory(0x900)),
            rec(b"KEYM", 0x901, vec![]), rec(b"ARMO", 0x902, vec![]), rec(b"WEAP", 0x903, vec![]), rec(b"ARMO", 0x904, vec![]),
        ]);
        let table = MapperTable { map: (0x800..=0x904).map(|id| (("Mod.esm".into(), id), ("Out.esm".into(), id))).collect(), next_object_id: 0xA00, ..Default::default() };
        let mut w = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&table);
        let rules = build(&BuildCtx { source_game: "fo3", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        assert_eq!(rules.run(&mut w).report.total_changed(), 1);
        let npc = w.target_record(0x800).unwrap();
        let rows: Vec<([u8; 4], u32, u32)> = npc.subs.iter().filter(|s| matches!(&s.sig, b"CNTO" | b"COED")).map(|s| (s.sig, u32_at(&s.data, 0).unwrap(), u32_at(&s.data, 4).unwrap())).collect();
        assert_eq!(rows, [(*b"CNTO", 0x901, 1), (*b"CNTO", 0x902, 1), (*b"COED", 0, 0), (*b"CNTO", 0x903, 1)]);
        let outfit = w.target_record(0xA00).unwrap();
        assert_eq!(outfit.first(b"INAM"), Some([0x902u32.to_le_bytes(), 0x904u32.to_le_bytes()].concat().as_slice()));
    }

    #[test]
    fn outfits_preserve_wearable_lists_but_reject_mixed_empty_and_cyclic_lists() {
        let row = |id: u32| sub(b"LVLO", [1u32.to_le_bytes(), id.to_le_bytes(), 1u32.to_le_bytes()].concat());
        let records = [rec(b"CLOT", 0x800, vec![]), rec(b"WEAP", 0x801, vec![]),
            rec(b"LVLI", 0x802, vec![row(0x800)]), rec(b"LVLI", 0x803, vec![row(0x802)]),
            rec(b"LVLI", 0x804, vec![row(0x800), row(0x801)]), rec(b"LVLI", 0x805, vec![]),
            rec(b"LVLI", 0x806, vec![row(0x806)]), rec(b"LVLI", 0x807, vec![row(0x999)])];
        let source = plugin("Oblivion.esm", &[], &records);
        let mut target_records = records.to_vec();
        target_records[0].sig = *b"ARMO";
        let target = plugin("Out.esm", &[], &target_records);
        let table = MapperTable { map: (0x800..=0x807).map(|id| (("Oblivion.esm".into(), id), ("Out.esm".into(), id))).collect(), ..Default::default() };
        let w = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&table);
        for id in 0x800..=0x807 {
            assert_eq!(outfit_item(&w, w.source_key(id), &mut vec![]).is_some(), matches!(id, 0x800 | 0x802 | 0x803), "{id:x}");
        }
    }

    #[test]
    fn gives_legacy_npcs_an_outfit_of_their_mapped_armor() {
        let cnto = |raw: u32| sub(b"CNTO", [raw.to_le_bytes(), 1i32.to_le_bytes()].concat());
        let source = plugin(
            "Mod.esm",
            &["FalloutNV.esm"],
            &[
                rec(b"NPC_", 0x0100_1001, vec![cnto(0x0100_2001), cnto(0x0100_3001), cnto(0x0100_2001), cnto(0x0000_9999)]),
                rec(b"NPC_", 0x0100_1002, vec![cnto(0x0100_2001)]),
                rec(b"ARMO", 0x0100_2001, vec![]),
                rec(b"WEAP", 0x0100_3001, vec![]),
            ],
        );
        let target = plugin(
            "Out.esm",
            &["Fallout4.esm"],
            &[
                rec(b"NPC_", 0x0100_0801, vec![sub(b"EDID", b"A\0".to_vec()), sub(b"RNAM", 0u32.to_le_bytes().to_vec())]),
                rec(b"NPC_", 0x0100_0802, vec![sub(b"DOFT", 0x0100_0999u32.to_le_bytes().to_vec())]),
                rec(b"ARMO", 0x0100_0803, vec![]),
                rec(b"WEAP", 0x0100_0804, vec![]),
            ],
        );
        let map = |s: u32, t: u32| (("Mod.esm".to_string(), s), ("Out.esm".to_string(), t));
        let table = MapperTable {
            map: vec![map(0x1001, 0x801), map(0x1002, 0x802), map(0x2001, 0x803), map(0x3001, 0x804)],
            next_object_id: 0x900,
            ..Default::default()
        };
        let mut w = World::new(target, Vec::new(), Some(Arc::new(source))).with_mapper(&table);
        let rules = build(&BuildCtx { source_game: "fnv", target_game: "fo4", ..Default::default() })
            .unwrap()
            .unwrap();
        assert_eq!(rules.run(&mut w).report.total_changed(), 1);
        let npc = w.target_record(0x0100_0801).unwrap();
        assert_eq!(npc.first(b"DOFT"), Some(&0x0100_0900u32.to_le_bytes()[..]));
        let outfit = w.target_record(0x0100_0900).unwrap();
        assert_eq!(outfit.first(b"EDID"), Some(&b"Out_OTFT_001001\0"[..]));
        assert_eq!(outfit.first(b"INAM"), Some(&0x0100_0803u32.to_le_bytes()[..]));
        assert_eq!(w.target_record(0x0100_0802).unwrap().first(b"DOFT"), Some(&0x0100_0999u32.to_le_bytes()[..]));
    }
}
