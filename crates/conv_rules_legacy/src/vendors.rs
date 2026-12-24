//! FO3/FNV merchants on FO4's vendor factions. A merchant is a placed NPC (`ACHR`) or creature (`ACRE`) whose `XMRC` names its
//! merchant container, a persistent chest holding the stock and caps. FO4 has no `XMRC`: barter trades from the container (`VENC`)
//! of the actor's vendor faction, so without one the menu opens with nothing to trade and 0 caps. Each merchant container gets a
//! vendor faction shaped like `Fallout4.esm`'s `ServicesDrumlinDinerTrudy`, and each merchant's base joins it. A base that takes
//! its factions from its template would ignore its own, so it gets the template's factions and drops the flag.
//!
//! A base placed with several chests joins one faction per chest, each gated by `GetIsReference` on the refs that trade from it:
//! `Actor::CalculateCurrentVendorFaction` takes the first faction whose vendor conditions hold with the actor as subject. A base
//! per chest would lose the dialogue, whose barter lines check `GetIsID` of the shared base.
//!
//! The `AIDT` buy/sell category flags are not mapped: those games ignore them for buying, and FO4's one `VEND` list filters both
//! directions. Runs after the creature corpus, which gives a creature merchant's `ACRE` its NPC_ base.
//!
//! Oblivion's `ACHR` names its merchant chest the same way. TES4 pays from the merchant's own barter gold (`ACBS`), not from the
//! chest, so each of its chests gets a copy of its container holding that gold as caps: chest bases are generic.

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_core::world::World;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::radio::{editor_id_of, first_u32, sub, u32_at, zstring};
use crate::speech::{fo4_form, new_rec};

pub const WIRE_VENDORS: RuleFactory = RuleFactory { name: "wire_legacy_vendors", build };

const VENDOR_ITEMS_MISC: u32 = 0x02_2CE5;
const CAPS: u32 = 0x00_000F;
const TES4_BARTER_GOLD: usize = 8;
const FACTION_VENDOR: u32 = 0x4000;
const ACBS_TEMPLATE_FLAGS: usize = 14;
const TEMPLATE_FACTIONS: u16 = 0x0004;
/// `ServicesDrumlinDinerTrudy`'s crime values (arrest, attack on sight), vendor values (0-24 h, radius 1024, buys
/// stolen, everything not in the list, non-stolen) and location (near self).
const CRVA: [u8; 20] = [1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const VENV: [u8; 12] = [0, 0, 24, 0, 0, 4, 0, 0, 1, 1, 1, 0];
const PLVD: [u8; 16] = [12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const GET_IS_REFERENCE: u16 = 136;
const CTDA_OR: u8 = 0x01;

pub(crate) fn is_reference(placed: u32, or: bool) -> Vec<u8> {
    let mut ctda = vec![0u8; 32];
    ctda[0] = if or { CTDA_OR } else { 0 };
    ctda[4..8].copy_from_slice(&1f32.to_le_bytes());
    ctda[8..10].copy_from_slice(&GET_IS_REFERENCE.to_le_bytes());
    ctda[12..16].copy_from_slice(&placed.to_le_bytes());
    ctda[28..32].copy_from_slice(&(-1i32).to_le_bytes());
    ctda
}

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let oblivion = run.source_game.eq_ignore_ascii_case("oblivion");
    let legacy = oblivion || run.source_game.eq_ignore_ascii_case("fnv") || run.source_game.eq_ignore_ascii_case("fo3");
    Ok((legacy && run.target_game.eq_ignore_ascii_case("fo4")).then(|| Box::new(Rules { oblivion }) as Box<dyn RuleSet>))
}

struct Rules {
    oblivion: bool,
}

fn barter_gold(source: &conv_core::plugin::Plugin, placed: &Rec) -> u16 {
    let acbs = first_u32(placed, b"NAME").and_then(|base| source.read(base)).and_then(|base| base.first(b"ACBS").map(<[u8]>::to_vec));
    acbs.and_then(|a| a.get(TES4_BARTER_GOLD..TES4_BARTER_GOLD + 2).map(|g| u16::from_le_bytes([g[0], g[1]]))).unwrap_or(0)
}

fn stock_caps(world: &mut World<'_>, chest: u32, container_id: &str, gold: u16, caps: u32, editor_id: &str) -> Option<()> {
    let mut placed = world.target_record(chest)?;
    let mut copy = world.target_record(first_u32(&placed, b"NAME")?).filter(|base| base.sig == *b"CONT" && base.has(b"COCT"))?;
    copy.subs.retain(|s| s.sig != *b"EDID");
    copy.subs.insert(0, sub(b"EDID", zstring(editor_id)));
    let at = copy.subs.iter().rposition(|s| s.sig == *b"CNTO" || s.sig == *b"COCT")? + 1;
    copy.subs.insert(at, sub(b"CNTO", [caps.to_le_bytes(), u32::from(gold).to_le_bytes()].concat()));
    let items = copy.subs.iter().filter(|s| s.sig == *b"CNTO").count() as u32;
    copy.first_mut(b"COCT")?.copy_from_slice(&items.to_le_bytes());
    copy.form_id = crate::keyed_id(world, "CONT.vendor_chest", container_id);
    placed.first_mut(b"NAME")?.copy_from_slice(&copy.form_id.to_le_bytes());
    world.add(copy);
    world.commit(vec![placed]);
    Some(())
}

/// The factions (FO4 `SNAM` payloads) an NPC_ actually has: its own, or through the `Factions` template flag its
/// template's, a leveled list's being all its entries'. `None` when a link is not a target NPC_ or LVLN.
fn effective_factions(world: &World<'_>, raw: u32, seen: &mut FxHashSet<u32>) -> Option<Vec<Vec<u8>>> {
    if !seen.insert(raw) {
        return Some(Vec::new());
    }
    let rec = world.target_record(raw)?;
    match &rec.sig {
        b"NPC_" if uses_template_factions(&rec) => effective_factions(world, first_u32(&rec, b"TPLT")?, seen),
        b"NPC_" => Some(rec.subs.iter().filter(|s| s.sig == *b"SNAM").map(|s| s.data.clone()).collect()),
        b"LVLN" => {
            let entries = rec.subs.iter().filter(|s| s.sig == *b"LVLO" && s.data.len() >= 8).map(|s| u32_at(&s.data, 4));
            entries.map(|entry| effective_factions(world, entry, seen)).collect::<Option<Vec<_>>>().map(|f| f.concat())
        }
        _ => None,
    }
}

fn uses_template_factions(npc: &Rec) -> bool {
    npc.first(b"ACBS").and_then(|d| d.get(ACBS_TEMPLATE_FLAGS..ACBS_TEMPLATE_FLAGS + 2)).is_some_and(|f| u16::from_le_bytes([f[0], f[1]]) & TEMPLATE_FACTIONS != 0)
}

fn join_vendor_factions(world: &World<'_>, npc: &mut Rec, factions: &[u32]) -> Option<()> {
    if uses_template_factions(npc) {
        let mut seen = FxHashSet::from_iter([npc.form_id]);
        let mut inherited = effective_factions(world, first_u32(npc, b"TPLT")?, &mut seen)?;
        let mut ids = FxHashSet::default();
        inherited.retain(|f| f.len() >= 4 && ids.insert(u32_at(f, 0)));
        let acbs = npc.first_mut(b"ACBS")?;
        let flags = u16::from_le_bytes([acbs[ACBS_TEMPLATE_FLAGS], acbs[ACBS_TEMPLATE_FLAGS + 1]]) & !TEMPLATE_FACTIONS;
        acbs[ACBS_TEMPLATE_FLAGS..ACBS_TEMPLATE_FLAGS + 2].copy_from_slice(&flags.to_le_bytes());
        npc.subs.retain(|s| s.sig != *b"SNAM");
        let at = npc.subs.iter().position(|s| s.sig == *b"ACBS")? + 1;
        npc.subs.splice(at..at, inherited.into_iter().map(|f| sub(b"SNAM", f)));
    }
    let at = npc.subs.iter().rposition(|s| s.sig == *b"SNAM" || s.sig == *b"ACBS")? + 1;
    npc.subs.splice(at..at, factions.iter().map(|f| sub(b"SNAM", [f.to_le_bytes().as_slice(), &[0]].concat())));
    Some(())
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = WIRE_VENDORS.name;
        let mut report = Report::default();
        let Some(source) = world.source.clone() else {
            report.fail(name, "missing source".into());
            return report;
        };
        let Some(buy_sell_list) = fo4_form(world, VENDOR_ITEMS_MISC) else {
            report.warn(name, "output does not master Fallout4.esm".into());
            return report;
        };
        let own = source.own_index();
        let target_own = world.target.own_index();
        let to_target = |world: &World<'_>, raw: u32| {
            let raw = ((raw >> 24).min(own) << 24) | (raw & 0x00FF_FFFF);
            world.map_source(world.source_key(raw)).filter(|fk| world.is_target_plugin(*fk)).map(|fk| (target_own << 24) | fk.local)
        };
        let target_sig = |world: &World<'_>, raw: u32| world.target_record(raw).map(|r| r.sig);

        let mut merchants: Vec<(u32, u32, u32)> = Vec::new();
        let mut gold: FxHashMap<u32, u16> = FxHashMap::default();
        let mut container_ids: FxHashMap<u32, String> = FxHashMap::default();
        for sig in [b"ACHR", b"ACRE"] {
            for &raw in source.form_ids(sig) {
                let Some(source_placed) = source.read(raw) else { continue };
                let Some(source_container) = first_u32(&source_placed, b"XMRC") else { continue };
                let placed = to_target(world, raw);
                let base = placed.and_then(|p| world.target_record(p)).and_then(|p| first_u32(&p, b"NAME"));
                let base = base.filter(|b| target_sig(world, *b) == Some(*b"NPC_"));
                let container = to_target(world, source_container).filter(|c| target_sig(world, *c) == Some(*b"REFR"));
                match (placed, base, container) {
                    (Some(placed), Some(base), Some(container)) => {
                        merchants.push((placed, base, container));
                        let normalized = ((source_container >> 24).min(own) << 24) | (source_container & 0x00FF_FFFF);
                        container_ids.entry(container).or_insert_with(|| crate::source_form(world, normalized));
                        if self.oblivion {
                            let most = gold.entry(container).or_default();
                            *most = (*most).max(barter_gold(&source, &source_placed));
                        }
                    }
                    _ => report.warn(name, format!("merchant {raw:08X}: no converted ref, NPC_ base or merchant container REFR")),
                }
            }
        }
        let first_seen = |items: &mut Vec<u32>, item: u32| {
            if !items.contains(&item) {
                items.push(item);
            }
        };
        let (mut containers, mut bases) = (Vec::new(), Vec::new());
        for &(_, base, container) in &merchants {
            first_seen(&mut containers, container);
            first_seen(&mut bases, base);
        }
        let chests_of = |base: u32| {
            let mut chests = Vec::new();
            merchants.iter().filter(|m| m.1 == base).for_each(|m| first_seen(&mut chests, m.2));
            chests
        };
        let several_chests: FxHashSet<u32> = bases.iter().copied().filter(|b| chests_of(*b).len() > 1).collect();

        let mut faction_of: FxHashMap<u32, u32> = FxHashMap::default();
        let mut editor_ids: FxHashMap<String, usize> = FxHashMap::default();
        let (prefix, caps) = if self.oblivion { ("B21_OB_Vendor", fo4_form(world, CAPS)) } else { ("B21_LotW_Vendor", None) };
        let mut stocked = 0;
        for &container in &containers {
            let users: Vec<&(u32, u32, u32)> = merchants.iter().filter(|m| m.2 == container).collect();
            let editor_id = world.target_record(users[0].1).and_then(|npc| npc.first(b"EDID").map(editor_id_of)).unwrap_or_else(|| format!("{container:08X}"));
            let copy = editor_ids.entry(editor_id.clone()).and_modify(|n| *n += 1).or_insert(1);
            let suffix = if *copy > 1 { copy.to_string() } else { String::new() };
            if let (Some(caps), Some(&gold)) = (caps, gold.get(&container).filter(|g| **g > 0)) {
                match stock_caps(world, container, &container_ids[&container], gold, caps, &format!("{prefix}Chest{editor_id}{suffix}")) {
                    Some(()) => stocked += 1,
                    None => report.warn(name, format!("merchant chest {container:08X}: its base is no converted CONT, so it has no barter gold")),
                }
            }
            let faction = match crate::try_keyed_id(world, "FACT.vendor", &container_ids[&container]) {
                Ok(id) => id,
                Err(error) => return crate::failed(report, name, error),
            };
            let mut subs: Vec<(&[u8; 4], Vec<u8>)> = vec![
                (b"EDID", zstring(&format!("{prefix}{editor_id}{suffix}"))),
                (b"DATA", FACTION_VENDOR.to_le_bytes().to_vec()),
                (b"CRVA", CRVA.to_vec()),
                (b"VEND", buy_sell_list.to_le_bytes().to_vec()),
                (b"VENC", container.to_le_bytes().to_vec()),
                (b"VENV", VENV.to_vec()),
                (b"PLVD", PLVD.to_vec()),
            ];
            if users.iter().any(|m| several_chests.contains(&m.1)) {
                let mut refs = Vec::new();
                users.iter().for_each(|m| first_seen(&mut refs, m.0));
                subs.push((b"CITC", (refs.len() as u32).to_le_bytes().to_vec()));
                subs.extend(refs.iter().enumerate().map(|(i, r)| (b"CTDA", is_reference(*r, i + 1 < refs.len()))));
            }
            world.add(new_rec(b"FACT", faction, subs));
            faction_of.insert(container, faction);
        }
        report.added(name, containers.len() + stocked);

        let mut changed = Vec::new();
        for &base in &bases {
            let mut npc = world.target_record(base).unwrap();
            let factions: Vec<u32> = chests_of(base).iter().map(|c| faction_of[c]).collect();
            match join_vendor_factions(world, &mut npc, &factions) {
                Some(()) => changed.push(npc),
                None => report.warn(name, format!("vendor {base:08X}: its template's factions do not resolve in the output")),
            }
        }
        report.changed(name, changed.len() + stocked);
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::new_rec;
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::Plugin;
    use std::sync::Arc;

    fn id(raw: u32) -> Vec<u8> {
        raw.to_le_bytes().to_vec()
    }

    fn acbs(template_flags: u16) -> Vec<u8> {
        let mut acbs = vec![0; 20];
        acbs[ACBS_TEMPLATE_FLAGS..ACBS_TEMPLATE_FLAGS + 2].copy_from_slice(&template_flags.to_le_bytes());
        acbs
    }

    fn snam(faction: u32) -> (&'static [u8; 4], Vec<u8>) {
        (b"SNAM", [id(faction), vec![0]].concat())
    }

    fn placed(sig: &[u8; 4], raw: u32, base: u32, container: Option<u32>) -> Rec {
        let mut subs = vec![(b"NAME", id(base))];
        subs.extend(container.map(|c| (b"XMRC", id(c))));
        new_rec(sig, raw, subs)
    }

    #[test]
    fn merchant_containers_get_vendor_factions_their_merchants_join() {
        let source = Plugin::from_records(
            "FalloutNV.esm",
            &[],
            &[
                placed(b"ACHR", 0x920, 0x900, Some(0x910)),
                placed(b"ACHR", 0x921, 0x901, Some(0x910)),
                placed(b"ACHR", 0x923, 0x900, Some(0x911)),
                placed(b"ACHR", 0x924, 0x903, Some(0x911)),
                placed(b"ACHR", 0x925, 0x904, Some(0x912)),
                placed(b"ACHR", 0x926, 0x905, None),
                placed(b"ACRE", 0x922, 0x902, Some(0x911)),
                new_rec(b"REFR", 0x910, vec![(b"NAME", id(0x940))]),
                new_rec(b"REFR", 0x911, vec![(b"NAME", id(0x940))]),
                new_rec(b"REFR", 0x912, vec![(b"NAME", id(0x940))]),
            ],
        )
        .unwrap();
        let out = |local: u32| 0x0100_0000 | local;
        let npc = |local: u32, edid: &str, flags: u16, mut rest: Vec<(&'static [u8; 4], Vec<u8>)>| {
            let mut subs = vec![(b"EDID", zstring(edid)), (b"ACBS", acbs(flags))];
            subs.append(&mut rest);
            subs.push((b"RNAM", id(0x13746)));
            new_rec(b"NPC_", out(local), subs)
        };
        let lvlo = |entry: u32| (b"LVLO", [vec![1, 0, 0, 0], id(entry), vec![1, 0, 0, 0]].concat());
        let target = Plugin::from_records(
            "FNV.esm",
            &["Fallout4.esm"],
            &[
                npc(0x900, "GSTrudy", 0, vec![snam(out(0xF00)), snam(out(0xF01))]),
                npc(0x901, "GSTrudyAfter", 0, vec![]),
                npc(0xA02, "B21_Creature_fnv_000902_Npc", 0, vec![snam(out(0xF02))]),
                npc(0x903, "VCaravanMerchant", TEMPLATE_FACTIONS | 0x0001, vec![snam(out(0xF09)), (b"TPLT", id(out(0x930)))]),
                npc(0x904, "GSChet", 0, vec![]),
                npc(0x905, "GSSunny", 0, vec![]),
                npc(0x931, "TravellerA", 0, vec![snam(out(0xF03)), snam(out(0xF04))]),
                npc(0x932, "TravellerB", 0, vec![snam(out(0xF04)), snam(out(0xF05))]),
                new_rec(b"LVLN", out(0x930), vec![lvlo(out(0x931)), lvlo(out(0x932))]),
                new_rec(b"REFR", out(0x910), vec![(b"NAME", id(out(0x940)))]),
                new_rec(b"REFR", out(0x911), vec![(b"NAME", id(out(0x940)))]),
                new_rec(b"REFR", out(0x912), vec![(b"NAME", id(out(0x940)))]),
                placed(b"ACHR", out(0x926), out(0x905), None),
                placed(b"ACHR", out(0x920), out(0x900), None),
                placed(b"ACHR", out(0x921), out(0x901), None),
                placed(b"ACHR", out(0x922), out(0xA02), None),
                placed(b"ACHR", out(0x923), out(0x900), None),
                placed(b"ACHR", out(0x924), out(0x903), None),
                placed(b"ACHR", out(0x925), out(0x904), None),
            ],
        )
        .unwrap();
        let map = [0x910, 0x911, 0x912, 0x920, 0x921, 0x922, 0x923, 0x924, 0x925, 0x926].map(|local| (("FalloutNV.esm".to_string(), local), ("FNV.esm".to_string(), local))).to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "fnv", target_game: "fo4", ..Default::default() };
        let report = (WIRE_VENDORS.build)(&run).unwrap().unwrap().run(&mut world);
        let entry = &report.rules[0];
        assert!(entry.error.is_none(), "{report:?}");
        assert!(entry.warnings.is_empty(), "{report:?}");
        assert_eq!((entry.added, entry.changed), (3, 5));

        let factions: Vec<Rec> = world.target_form_ids(b"FACT").into_iter().map(|raw| world.target_record(raw).unwrap()).collect();
        let [first_chest, second_chest, chet_shop] = factions.as_slice() else { panic!("{factions:?}") };
        let sigs = |rec: &Rec| rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>();
        let vendor = [*b"EDID", *b"DATA", *b"CRVA", *b"VEND", *b"VENC", *b"VENV", *b"PLVD"];
        assert_eq!(sigs(chet_shop), vendor, "a base with one chest trades from it unconditionally");
        assert_eq!(chet_shop.first(b"EDID").unwrap(), zstring("B21_LotW_VendorGSChet"));
        assert_eq!(chet_shop.first(b"DATA").unwrap(), [0x00, 0x40, 0, 0]);
        assert_eq!(chet_shop.first(b"VEND").unwrap(), id(VENDOR_ITEMS_MISC));
        assert_eq!(chet_shop.first(b"VENC").unwrap(), id(out(0x912)));

        // Trudy trades from two chests, so each chest's faction is open only to the refs that trade from it.
        let ctdas = |rec: &Rec| rec.subs.iter().filter(|s| s.sig == *b"CTDA").map(|s| s.data.clone()).collect::<Vec<_>>();
        assert_eq!(sigs(first_chest), [vendor.as_slice(), &[*b"CITC", *b"CTDA", *b"CTDA"]].concat());
        assert_eq!(first_chest.first(b"EDID").unwrap(), zstring("B21_LotW_VendorGSTrudy"));
        assert_eq!(first_chest.first(b"VENC").unwrap(), id(out(0x910)));
        assert_eq!(first_chest.first(b"CITC").unwrap(), id(2));
        assert_eq!(ctdas(first_chest), [is_reference(out(0x920), true), is_reference(out(0x921), false)]);
        assert_eq!(second_chest.first(b"EDID").unwrap(), zstring("B21_LotW_VendorGSTrudy2"));
        assert_eq!(second_chest.first(b"VENC").unwrap(), id(out(0x911)));
        assert_eq!(second_chest.first(b"CITC").unwrap(), id(3));
        assert_eq!(ctdas(second_chest), [is_reference(out(0x923), true), is_reference(out(0x924), true), is_reference(out(0x922), false)]);
        let row = is_reference(out(0x920), true);
        assert_eq!((row[0], f32::from_le_bytes(row[4..8].try_into().unwrap()), u16::from_le_bytes([row[8], row[9]]), u32_at(&row, 20)), (CTDA_OR, 1.0, 136, 0), "== 1 on the subject");

        let snams = |local: u32| world.target_record(out(local)).unwrap().subs.iter().filter(|s| s.sig == *b"SNAM").map(|s| u32_at(&s.data, 0)).collect::<Vec<_>>();
        let (first, second, chet) = (first_chest.form_id, second_chest.form_id, chet_shop.form_id);
        assert_eq!(snams(0x900), [out(0xF00), out(0xF01), first, second]);
        assert_eq!(snams(0x901), [first]);
        assert_eq!(snams(0xA02), [out(0xF02), second]);
        assert_eq!(snams(0x903), [out(0xF03), out(0xF04), out(0xF05), second], "the leveled list's factions, not its own stale one");
        assert_eq!(snams(0x904), [chet]);
        assert!(snams(0x905).is_empty());

        let caravan = world.target_record(out(0x903)).unwrap();
        assert!(!uses_template_factions(&caravan));
        assert_eq!(u16::from_le_bytes(caravan.first(b"ACBS").unwrap()[ACBS_TEMPLATE_FLAGS..][..2].try_into().unwrap()), 0x0001, "other template flags stay");
        assert_eq!(caravan.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"ACBS", *b"SNAM", *b"SNAM", *b"SNAM", *b"SNAM", *b"TPLT", *b"RNAM"]);
        let added = world.target_record(out(0x901)).unwrap();
        assert_eq!(added.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"ACBS", *b"SNAM", *b"RNAM"], "a base without factions gets SNAM after ACBS");
    }

    /// Oblivion: Jensine (NPC_ 0x900, 600 barter gold) trades from her chest 0x910, whose generic base 0x940 also stands
    /// elsewhere (0x911); the chest gets its own copy of the base holding her gold as caps.
    #[test]
    fn oblivion_merchants_get_vendor_factions_and_their_barter_gold_as_caps() {
        let mut tes4_acbs = vec![0u8; 16];
        tes4_acbs[TES4_BARTER_GOLD..TES4_BARTER_GOLD + 2].copy_from_slice(&600u16.to_le_bytes());
        let source = Plugin::from_records(
            "Oblivion.esm",
            &[],
            &[
                new_rec(b"NPC_", 0x900, vec![(b"EDID", zstring("Jensine")), (b"ACBS", tes4_acbs)]),
                placed(b"ACHR", 0x920, 0x900, Some(0x910)),
                new_rec(b"REFR", 0x910, vec![(b"NAME", id(0x940))]),
            ],
        )
        .unwrap();
        let out = |local: u32| 0x0100_0000 | local;
        let cnto = |item: u32, count: u32| [id(item), id(count)].concat();
        let target = Plugin::from_records(
            "Oblivion.esm",
            &["Fallout4.esm"],
            &[
                new_rec(b"NPC_", out(0x900), vec![(b"EDID", zstring("Jensine")), (b"ACBS", acbs(0)), (b"RNAM", id(0x13746))]),
                new_rec(b"CONT", out(0x940), vec![(b"EDID", zstring("ChestVendorPawnbrokerLow01")), (b"COCT", id(1)), (b"CNTO", cnto(out(0x950), 6)), (b"DATA", vec![2, 0, 0, 0, 0])]),
                new_rec(b"REFR", out(0x910), vec![(b"NAME", id(out(0x940)))]),
                new_rec(b"REFR", out(0x911), vec![(b"NAME", id(out(0x940)))]),
                placed(b"ACHR", out(0x920), out(0x900), None),
            ],
        )
        .unwrap();
        let map = [0x910, 0x920].map(|local| (("Oblivion.esm".to_string(), local), ("Oblivion.esm".to_string(), local))).to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "oblivion", target_game: "fo4", ..Default::default() };
        let report = (WIRE_VENDORS.build)(&run).unwrap().unwrap().run(&mut world);
        let entry = &report.rules[0];
        assert!(entry.error.is_none() && entry.warnings.is_empty(), "{report:?}");
        assert_eq!((entry.added, entry.changed), (2, 2), "a faction and a chest copy; Jensine and her chest");

        let [shop] = world.target_form_ids(b"FACT").into_iter().map(|raw| world.target_record(raw).unwrap()).collect::<Vec<_>>().try_into().unwrap();
        assert_eq!(shop.first(b"EDID").unwrap(), zstring("B21_OB_VendorJensine"));
        assert_eq!(shop.first(b"VENC").unwrap(), id(out(0x910)));
        let jensine = world.target_record(out(0x900)).unwrap();
        assert_eq!(jensine.subs.iter().filter(|s| s.sig == *b"SNAM").map(|s| u32_at(&s.data, 0)).collect::<Vec<_>>(), [shop.form_id]);

        let chest_base = first_u32(&world.target_record(out(0x910)).unwrap(), b"NAME").unwrap();
        assert_ne!(chest_base, out(0x940));
        let copy = world.target_record(chest_base).unwrap();
        assert_eq!(copy.first(b"EDID").unwrap(), zstring("B21_OB_VendorChestJensine"));
        assert_eq!(copy.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"COCT", *b"CNTO", *b"CNTO", *b"DATA"]);
        assert_eq!(copy.first(b"COCT").unwrap(), id(2));
        let caps = copy.subs.iter().filter(|s| s.sig == *b"CNTO").nth(1).unwrap();
        assert_eq!(caps.data, cnto(CAPS, 600), "Fallout4.esm Caps001, master index 0");
        assert_eq!(first_u32(&world.target_record(out(0x911)).unwrap(), b"NAME"), Some(out(0x940)), "the base's other refs keep it");
        assert_eq!(world.target_record(out(0x940)).unwrap().first(b"COCT").unwrap(), id(1));
    }
}
