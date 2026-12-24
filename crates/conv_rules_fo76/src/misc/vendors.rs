//! FO4's vendor setup on FO76 merchants, and no lite allies in the denizen spawns. FO76 vendor factions
//! arrive with FO76's trade values (radii of 500 to 12,000 units, and no location or a package or editor
//! one). Each vendor faction an NPC_ belongs to gets what `Fallout4.esm` vendors carry: open 0-24 h within
//! 200 units, location Near Self, selling everything when it has no buy/sell list (FO4 reads a missing list
//! as an empty whitelist and hides the whole chest), and buying unless every
//! `DefaultActivatorVendorFactionScript` binding of the faction is `SellOnly`. Its merchant chest holds
//! `LL_Caps_Vendor_Base` once, respawns, and gets the FO76 chest's items back when the conversion left it
//! empty. The chest is the base of the source faction's `VENC` ref, since placed refs reach the output after
//! the fixups.

use conv_codecs::vmad::{Value, Vmad};
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec, Sig, Sub};
use conv_core::world::World;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::family::{Ctx, Tally, u32_at};
use crate::workshop::{eid_of, fo4_vmad};

const VENDOR: u32 = 0x4000;
const CAPS_LIST: u32 = 0x13_38E9;
const RESPAWNS: u8 = 0x02;
const NEAR_SELF: u32 = 12;
const RADIUS: u16 = 200;
const VENDOR_SCRIPT: &[u8] = b"DefaultActivatorVendorFactionScript";
const LITE_ALLY: [&[u8]; 2] = [b"LCharLiteAlly_", b"W05_COMP_Actor_Lite_"];
const AFTER_VENV: [Sig; 5] = [*b"PLVD", *b"CITC", *b"CTDA", *b"CIS1", *b"CIS2"];
/// What FO4 `CONT` declares after its items; `DATA` and what follows it from index 9.
const AFTER_ITEMS: [Sig; 19] = [
    *b"DEST", *b"DAMC", *b"DSTD", *b"DSTA", *b"DMDL", *b"DMDT", *b"DMDC", *b"DMDS", *b"DSTF", *b"DATA", *b"KSIZ", *b"KWDA", *b"FTYP", *b"NTRM",
    *b"PRPS", *b"SNAM", *b"QNAM", *b"TNAM", *b"ONAM",
];

pub fn run(world: &mut World<'_>, _ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let Some(source) = world.source.clone() else { return Ok(tally) };
    let (members, sell_only) = vendor_actors(world);

    let mut chests: Vec<(u32, u32)> = Vec::new();
    let mut factions = 0;
    for &raw in source.form_ids(b"FACT") {
        let Some(venc) = source.read(raw).and_then(|f| f.first(b"VENC").and_then(|d| u32_at(d, 0))) else { continue };
        let Some(mut fact) = output_record(world, raw).filter(|f| members.contains(&f.form_id) && flags(f) & VENDOR != 0) else { continue };
        let base = source.read(venc).and_then(|r| r.first(b"NAME").and_then(|d| u32_at(d, 0)));
        match base.and_then(|base| Some((output_record(world, base).filter(|c| c.sig == *b"CONT")?.form_id, base))) {
            Some(chest) if !chests.iter().any(|(c, _)| *c == chest.0) => chests.push(chest),
            Some(_) => {}
            None => tally.warnings.push(format!("vendor faction {raw:06X}: its merchant chest's base is no output CONT")),
        }
        let sells_only = sell_only.get(&fact.form_id).copied().unwrap_or(false);
        if normalize_faction(&mut fact, sells_only) {
            factions += 1;
            tally.upserts.push(fact);
        }
    }

    let (mut stocked, mut refilled) = (0, 0);
    if let Some(fo4) = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")) {
        let caps = ((fo4 as u32) << 24) | CAPS_LIST;
        for (raw, base) in chests {
            let Some(mut chest) = world.target_record(raw) else { continue };
            let items = if chest.has(b"CNTO") { Vec::new() } else { source_items(world, &source, base) };
            refilled += u32::from(!items.is_empty());
            if normalize_chest(&mut chest, caps, items) {
                stocked += 1;
                tally.upserts.push(chest);
            }
        }
    }

    let own = world.target.own_index();
    let mut lite_ally: FxHashMap<u32, bool> = FxHashMap::default();
    let mut lists = 0;
    for raw in world.target_form_ids(b"LVLN").into_iter().filter(|raw| raw >> 24 == own) {
        let Some(mut list) = world.target_record(raw).filter(|l| entries(l).nth(1).is_some()) else { continue };
        for entry in entries(&list) {
            lite_ally.entry(entry).or_insert_with(|| is_lite_ally(world, entry));
        }
        if drop_lite_ally_branches(&mut list, |entry| lite_ally[&entry]) {
            lists += 1;
            tally.upserts.push(list);
        }
    }

    tally.changed = factions + stocked + lists;
    tally.message = Some(format!("normalize_fo76_vendors:factions={factions};chests={stocked};refilled={refilled};lite_ally_lists={lists}"));
    Ok(tally)
}

fn vendor_actors(world: &World<'_>) -> (FxHashSet<u32>, FxHashMap<u32, bool>) {
    let mut members = FxHashSet::default();
    let mut sell_only: FxHashMap<u32, bool> = FxHashMap::default();
    for sig in [b"NPC_", b"TACT"] {
        for raw in world.target_form_ids(sig) {
            let Some(rec) = world.target_record(raw) else { continue };
            if rec.sig == *b"NPC_" {
                members.extend(rec.subs.iter().filter(|s| s.sig == *b"SNAM").filter_map(|s| u32_at(&s.data, 0)));
            }
            for (faction, sells_only) in rec.first(b"VMAD").and_then(|d| fo4_vmad(d, rec.sig)).map(vendor_bindings).unwrap_or_default() {
                sell_only.entry(faction).and_modify(|all| *all &= sells_only).or_insert(sells_only);
            }
        }
    }
    (members, sell_only)
}

fn vendor_bindings(vmad: Vmad) -> Vec<(u32, bool)> {
    vmad.scripts
        .iter()
        .filter(|s| s.name.eq_ignore_ascii_case(VENDOR_SCRIPT))
        .filter_map(|s| {
            let property = |name: &[u8]| s.properties.iter().find(|p| p.name.eq_ignore_ascii_case(name)).map(|p| &p.value);
            let Some(Value::Object(faction)) = property(b"TalkingActivatorVendorFaction") else { return None };
            Some((faction.form_id, matches!(property(b"SellOnly"), Some(Value::Bool(b)) if *b != 0)))
        })
        .collect()
}

pub(super) fn output_record(world: &World<'_>, source: u32) -> Option<Rec> {
    let converted = world.map_source(world.source_key(source)).filter(|fk| world.is_target_plugin(*fk))?;
    world.target_record(world.target_raw(converted)?)
}

fn flags(rec: &Rec) -> u32 {
    rec.first(b"DATA").and_then(|d| u32_at(d, 0)).unwrap_or(0)
}

fn padded<'r>(rec: &'r mut Rec, sig: Sig, len: usize, before: &[Sig]) -> &'r mut Vec<u8> {
    let at = rec.subs.iter().position(|s| s.sig == sig).unwrap_or_else(|| {
        let at = rec.subs.iter().position(|s| before.contains(&s.sig)).unwrap_or(rec.subs.len());
        rec.subs.insert(at, Sub { sig, data: Vec::new() });
        at
    });
    let data = &mut rec.subs[at].data;
    if data.len() < len {
        data.resize(len, 0);
    }
    data
}

fn normalize_faction(fact: &mut Rec, sell_only: bool) -> bool {
    let before = fact.subs.clone();
    let has_list = fact.has(b"VEND");
    let venv = padded(fact, *b"VENV", 12, &AFTER_VENV);
    venv[..2].copy_from_slice(&0u16.to_le_bytes());
    venv[2..4].copy_from_slice(&24u16.to_le_bytes());
    venv[4..6].copy_from_slice(&RADIUS.to_le_bytes());
    if !has_list {
        venv[9] = 1;
    }
    venv[10] = u8::from(!sell_only);
    let plvd = padded(fact, *b"PLVD", 16, &AFTER_VENV[1..]);
    plvd[..4].copy_from_slice(&NEAR_SELF.to_le_bytes());
    plvd[4..8].fill(0);
    fact.subs != before
}

fn source_items(world: &World<'_>, source: &Plugin, base: u32) -> Vec<Sub> {
    let Some(chest) = source.read(base) else { return Vec::new() };
    let item = |data: &[u8]| {
        let converted = world.map_source(world.source_key(u32_at(data, 0)?))?;
        world.target_raw(converted).filter(|_| world.exists(converted) == Some(true))
    };
    chest
        .subs
        .iter()
        .filter(|s| s.sig == *b"CNTO" && s.data.len() >= 8)
        .filter_map(|s| {
            let mut data = s.data[..8].to_vec();
            data[..4].copy_from_slice(&item(&s.data)?.to_le_bytes());
            Some(Sub { sig: *b"CNTO", data })
        })
        .collect()
}

fn normalize_chest(chest: &mut Rec, caps: u32, mut items: Vec<Sub>) -> bool {
    let before = chest.subs.clone();
    if !chest.subs.iter().any(|s| s.sig == *b"CNTO" && u32_at(&s.data, 0) == Some(caps)) {
        items.push(Sub { sig: *b"CNTO", data: [caps.to_le_bytes(), 1i32.to_le_bytes()].concat() });
    }
    let at = chest.subs.iter().rposition(|s| matches!(&s.sig, b"COCT" | b"CNTO" | b"COED")).map(|i| i + 1);
    let at = at.or_else(|| chest.subs.iter().position(|s| AFTER_ITEMS.contains(&s.sig))).unwrap_or(chest.subs.len());
    chest.subs.splice(at..at, items);
    let count = chest.subs.iter().filter(|s| s.sig == *b"CNTO").count() as u32;
    chest.set_or_insert_before(*b"COCT", &count.to_le_bytes(), &[*b"CNTO"]);
    padded(chest, *b"DATA", 5, &AFTER_ITEMS[10..])[0] |= RESPAWNS;
    chest.subs != before
}

fn entries(list: &Rec) -> impl Iterator<Item = u32> + '_ {
    list.subs.iter().filter(|s| s.sig == *b"LVLO").filter_map(|s| u32_at(&s.data, 4))
}

fn is_lite_ally(world: &World<'_>, raw: u32) -> bool {
    world.target_record(raw).is_some_and(|r| eid_of(&r).is_some_and(|eid| LITE_ALLY.iter().any(|p| eid.starts_with(p))))
}

fn drop_lite_ally_branches(list: &mut Rec, lite_ally: impl Fn(u32) -> bool) -> bool {
    let ordinary = entries(list).filter(|e| !lite_ally(*e)).count();
    if ordinary == 0 || ordinary == entries(list).count() {
        return false;
    }
    let mut dropping = false;
    list.subs.retain(|s| {
        match &s.sig {
            b"LVLO" => dropping = u32_at(&s.data, 4).is_some_and(&lite_ally),
            b"COED" => {}
            _ => dropping = false,
        }
        !dropping
    });
    if let Some(count) = list.first_mut(b"LLCT").and_then(|c| c.first_mut()) {
        *count = ordinary as u8;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::npc_creature::test_plugin::{plugin, rec, sub};
    use crate::workshop::{object_property, script_vmad};
    use conv_codecs::Codec;
    use conv_codecs::vmad::{Property, Script};
    use conv_core::mapper::MapperTable;
    use std::sync::Arc;

    const OUT: u32 = 0x0100_0000;

    fn id(raw: u32) -> Vec<u8> {
        raw.to_le_bytes().to_vec()
    }

    fn edid(text: &str) -> Sub {
        sub(b"EDID", [text.as_bytes(), &[0]].concat())
    }

    /// FO4 `VENV`: start, end, radius, two unknown bytes, buys stolen, buy/sell everything not in list, buys non-stolen.
    fn venv(end: u16, radius: u16, flags: [u8; 3]) -> Sub {
        sub(b"VENV", [&0u16.to_le_bytes()[..], &end.to_le_bytes(), &radius.to_le_bytes(), &[0, 0], &flags, &[0]].concat())
    }

    fn vendor_script(faction: u32, sell_only: bool) -> Sub {
        let properties = vec![object_property("TalkingActivatorVendorFaction", faction), Property { name: b"SellOnly".to_vec(), flags: 1, value: Value::Bool(sell_only.into()) }];
        sub(b"VMAD", script_vmad(Script { name: VENDOR_SCRIPT.to_vec(), flags: 0, properties }).encode())
    }

    fn cnto(item: u32, count: i32) -> Sub {
        sub(b"CNTO", [id(item), count.to_le_bytes().to_vec()].concat())
    }

    fn lvlo(npc: u32) -> Sub {
        sub(b"LVLO", [&1u16.to_le_bytes()[..], &[0, 0], &id(npc), &1u16.to_le_bytes(), &[0, 0]].concat())
    }

    fn chest_subs(rec: &Rec) -> Vec<(Sig, Vec<u8>)> {
        rec.subs.iter().filter(|s| matches!(&s.sig, b"COCT" | b"CNTO" | b"DATA")).map(|s| (s.sig, s.data.clone())).collect()
    }

    #[test]
    fn vendor_factions_get_fo4_vendor_values_and_their_chests_caps() {
        let source = plugin(
            "SeventySix.esm",
            &[],
            &[
                rec(b"FACT", 0x7F_DC2E, vec![edid("Fishing_TheCaptain_VendorFaction"), sub(b"VENC", id(0x7F_DC34))]),
                rec(b"FACT", 0x3F_EC8D, vec![sub(b"VENC", id(0x3F_EC90))]),
                rec(b"FACT", 0x5F_FDEA, vec![sub(b"VENC", id(0x5F_FDF0))]),
                rec(b"FACT", 0x900, vec![sub(b"VENC", id(0x7F_DC34))]),
                rec(b"FACT", 0x901, vec![sub(b"VENC", id(0x7F_DC34))]),
                rec(b"REFR", 0x7F_DC34, vec![sub(b"NAME", id(0x7F_DC2D))]),
                rec(b"REFR", 0x3F_EC90, vec![sub(b"NAME", id(0x910))]),
                rec(b"REFR", 0x5F_FDF0, vec![sub(b"NAME", id(0x7F_DC2D))]),
                rec(b"CONT", 0x910, vec![sub(b"COCT", id(2)), cnto(0x7B_C5EF, 3), cnto(0x950, 1)]),
            ],
        );
        let crva = sub(b"CRVA", [vec![1, 1], vec![0; 18]].concat());
        let target = plugin(
            "Out.esm",
            &["Fallout4.esm"],
            &[
                rec(b"FACT", OUT | 0x7F_DC2E, vec![edid("Fishing_TheCaptain_VendorFaction"), sub(b"DATA", id(VENDOR)), crva.clone(), sub(b"VENC", id(OUT | 0x7F_DC34)), venv(24, 1024, [1, 1, 1])]),
                rec(b"FACT", OUT | 0x3F_EC8D, vec![sub(b"DATA", id(VENDOR)), sub(b"VENC", id(OUT | 0x3F_EC90)), venv(24, 200, [0, 1, 0]), sub(b"PLVD", [id(NEAR_SELF), vec![0; 12]].concat())]),
                rec(b"FACT", OUT | 0x5F_FDEA, vec![sub(b"DATA", id(VENDOR)), sub(b"VENC", id(OUT | 0x5F_FDF0)), venv(24, 200, [0, 1, 0])]),
                rec(b"FACT", OUT | 0x900, vec![sub(b"DATA", id(VENDOR)), venv(24, 1024, [1, 1, 1])]),
                rec(b"FACT", OUT | 0x901, vec![sub(b"DATA", id(0)), venv(24, 1024, [1, 1, 1])]),
                rec(b"NPC_", OUT | 0x7F_DC30, vec![edid("Fishing_TheCaptain"), sub(b"SNAM", [id(OUT | 0x7F_DC2E), vec![0]].concat())]),
                rec(b"NPC_", OUT | 0x3F_878E, vec![edid("LGV01_MoleMiner"), vendor_script(OUT | 0x3F_EC8D, true), sub(b"SNAM", [id(OUT | 0x3F_EC8D), vec![0]].concat()), sub(b"SNAM", [id(OUT | 0x901), vec![0]].concat())]),
                rec(b"NPC_", OUT | 0x5F_FDEC, vec![vendor_script(OUT | 0x5F_FDEA, true), sub(b"SNAM", [id(OUT | 0x5F_FDEA), vec![0]].concat())]),
                rec(b"NPC_", OUT | 0x60_9DD3, vec![vendor_script(OUT | 0x5F_FDEA, false)]),
                rec(b"CONT", OUT | 0x7F_DC2D, vec![edid("Fishing_VendorChest_TheCaptain"), sub(b"MODL", b"Markers\\EditorMarkers\\ContainerMarker.nif\0".to_vec()), sub(b"COCT", id(1)), cnto(OUT | 0x7B_C5EF, 1), sub(b"DATA", [RESPAWNS, 0, 0, 0, 0]), sub(b"PRPS", vec![0; 8])]),
                rec(b"CONT", OUT | 0x910, vec![sub(b"OBND", vec![0; 12]), sub(b"DATA", [0; 5])]),
                rec(b"MISC", OUT | 0x7B_C5EF, vec![]),
            ],
        );
        let map = [0x7F_DC2E, 0x3F_EC8D, 0x5F_FDEA, 0x900, 0x901, 0x7F_DC2D, 0x910, 0x7B_C5EF].map(|local| (("SeventySix.esm".to_string(), local), ("Out.esm".to_string(), local))).to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let tally = run(&mut world, &Ctx::default()).unwrap();
        assert!(tally.warnings.is_empty(), "{:?}", tally.warnings);
        assert_eq!(tally.message.as_deref(), Some("normalize_fo76_vendors:factions=2;chests=2;refilled=1;lite_ally_lists=0"));
        let upserts: FxHashMap<u32, Rec> = tally.upserts.into_iter().map(|r| (r.form_id, r)).collect();

        let captain = &upserts[&(OUT | 0x7F_DC2E)];
        assert_eq!(captain.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"DATA", *b"CRVA", *b"VENC", *b"VENV", *b"PLVD"]);
        assert_eq!(captain.first(b"VENV").unwrap(), venv(24, RADIUS, [1, 1, 1]).data, "0-24 h, 200 units, buys");
        assert_eq!(captain.first(b"PLVD").unwrap(), [id(NEAR_SELF), vec![0; 12]].concat());
        assert!(!upserts.contains_key(&(OUT | 0x3F_EC8D)), "a sell-only faction already on FO4's values is left alone");
        let minerva = &upserts[&(OUT | 0x5F_FDEA)];
        assert_eq!(minerva.first(b"VENV").unwrap(), venv(24, RADIUS, [0, 1, 1]).data, "one binding buys, so the faction buys");
        assert_eq!(minerva.first(b"PLVD").unwrap(), [id(NEAR_SELF), vec![0; 12]].concat());
        assert!(!upserts.contains_key(&(OUT | 0x900)) && !upserts.contains_key(&(OUT | 0x901)), "no member, no Vendor flag");

        let captain_chest = &upserts[&(OUT | 0x7F_DC2D)];
        let caps = 0x13_38E9;
        assert_eq!(
            chest_subs(captain_chest),
            [(*b"COCT", id(2)), (*b"CNTO", cnto(OUT | 0x7B_C5EF, 1).data), (*b"CNTO", cnto(caps, 1).data), (*b"DATA", vec![RESPAWNS, 0, 0, 0, 0])],
            "Fallout4.esm LL_Caps_Vendor_Base after the chest's own items; shared by two factions, edited once"
        );
        assert_eq!(captain_chest.subs.last().unwrap().sig, *b"PRPS");
        let refilled = &upserts[&(OUT | 0x910)];
        assert_eq!(refilled.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"OBND", *b"COCT", *b"CNTO", *b"CNTO", *b"DATA"]);
        assert_eq!(
            chest_subs(refilled),
            [(*b"COCT", id(2)), (*b"CNTO", cnto(OUT | 0x7B_C5EF, 3).data), (*b"CNTO", cnto(caps, 1).data), (*b"DATA", vec![RESPAWNS, 0, 0, 0, 0])],
            "the FO76 chest's converted items, then caps"
        );

        world.commit(upserts.into_values().collect());
        let again = run(&mut world, &Ctx::default()).unwrap();
        assert_eq!((again.changed, again.upserts.len()), (0, 0), "idempotent");
    }

    #[test]
    fn denizen_lists_drop_their_lite_ally_branches() {
        let source = plugin("SeventySix.esm", &[], &[]);
        let list = |local: u32, eid: &str, branches: &[u32]| {
            let mut subs = vec![edid(eid), sub(b"LVLD", [0]), sub(b"LVLF", [0]), sub(b"LLCT", [branches.len() as u8])];
            for &branch in branches {
                subs.push(lvlo(OUT | branch));
                subs.push(sub(b"COED", vec![0; 12]));
            }
            rec(b"LVLN", OUT | local, subs)
        };
        let target = plugin(
            "Out.esm",
            &["Fallout4.esm"],
            &[
                list(0x59_7642, "LCharDenizen_RaiderBuilderF_or_LiteAlly", &[0x59_762E, 0xB0_636E]),
                list(0x59_762E, "LCharLiteAlly_Any", &[0xB0_61A0, 0xB0_61A4]),
                list(0xB0_636E, "W05_LvlDenizen_RaiderBuilderF01_MAT_LIST_B0636E", &[0xB0_6370]),
                list(0xB0_61A0, "W05_COMP_Actor_Lite_RaiderPunk_Initial_MAT_LIST_B061A0", &[0xB0_6371]),
                list(0xB0_61A4, "W05_COMP_Actor_Lite_Scavenger_Initial_MAT_LIST_B061A4", &[0xB0_6372]),
            ],
        );
        let mut world = World::new(target, vec![], Some(Arc::new(source)));
        let tally = run(&mut world, &Ctx::default()).unwrap();
        assert_eq!(tally.message.as_deref(), Some("normalize_fo76_vendors:factions=0;chests=0;refilled=0;lite_ally_lists=1"));
        let [denizen] = tally.upserts.as_slice() else { panic!("{:?}", tally.upserts) };
        assert_eq!(denizen.form_id, OUT | 0x59_7642);
        assert_eq!(denizen.first(b"LLCT").unwrap(), [1]);
        assert_eq!(entries(denizen).collect::<Vec<_>>(), [OUT | 0xB0_636E]);
        assert_eq!(denizen.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"LVLD", *b"LVLF", *b"LLCT", *b"LVLO", *b"COED"], "the dropped entry's COED goes with it");
    }
}
