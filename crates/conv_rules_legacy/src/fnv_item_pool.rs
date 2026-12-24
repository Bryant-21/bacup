//! FO3 leveled item lists take FNV's item pool. The FO3 conversion masters the converted FNV.esm, and FalloutNV.esm inherited
//! Fallout3.esm's lists under the same object ids: each FO3 list gains the entries its FNV.esm copy has and it lacks (a
//! multiset union). Nothing is removed, so FO3-only items stay.
//!
//! An FNV entry naming a record the FO3 plugin also has names the FO3 record instead, so nothing is reached twice. Use All
//! lists are loadouts, every entry given: FNV's copy would add its own version of what FO3's already gives (a second
//! helmet, a second ammo stack). A Use All vendor list (`Vendor*`) still merges: there both games' versions are only more
//! stock. Caps-only lists keep FO3's amounts (FNV pays 2-5x).
//!
//! FNV stocks its vendors from its own tier lists, and its copies of FO3's loadout lists are cut down, so the merge does not
//! reach FNV's vendor goods, weapon mods or gang guns: [`TABLE`] adds those lists to FO3 lists.

use conv_core::engine::{self, Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec, Sub};
use conv_core::world::World;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::radio::{editor_id_of, u32_at};

pub const MERGE_FNV_ITEM_POOL: RuleFactory = RuleFactory { name: "merge_fnv_item_pool", build };

const DEPENDENCY: &str = "FNV.esm";
/// Fallout3.esm and FalloutNV.esm put DLC records from this id up, in overlapping slots: only a lower id is the
/// same record in both games.
const FIRST_DLC_ID: u32 = 0x50_0000;
const LOCAL: u32 = 0x00FF_FFFF;
const CAPS: u32 = 0x00_000F;
const USE_ALL: u8 = 0x04;
/// FO4 `LVLO`: level u16, pad u16, item FormID, count u16, chance none u8, pad u8.
const ENTRY_ITEM: usize = 4;
const ENTRY_COUNT: usize = 8;
const ENTRY_LEN: usize = 12;

/// FO3 list, and the FNV lists it gets as one level 1 entry each (Use All lists included).
const TABLE: [(&str, &[&str]); 14] = [
    (
        "VendorChestWeapons",
        &[
            "VendorWeaponsGunsTier1",
            "VendorWeaponsGunsTier2",
            "VendorWeaponsGunsTier3",
            "VendorWeaponsEnergyTier2",
            "VendorWeaponsExplosivesTier2",
            "VendorWeaponsMeleeTier2",
            "VendorWeaponsUnarmedTier2",
            "VendorAmmoGunsLow",
            "VendorAmmoEnergyLow",
            "VendorAmmoExplosivesLow",
            "GunRunnerStoreWeaponMods",
            "NVDLC05VendorWeapRandom",
            "NVDLC05VendorAmmoRandom",
            "NVDLC05VendorModRandom",
        ],
    ),
    ("VendorChestArmor", &["VendorArmorTier3"]),
    ("Raider1WeaponGun", &["LL2Tier1GunsPowderGangerRenegade"]),
    ("Raider2WeaponGun", &["LL2Tier2GunsPowderGanger"]),
    ("Raider3WeaponGun", &["Fiend2WeaponGunNV"]),
    ("RaiderWeaponMelee", &["LL2Tier1MeleePowderGanger", "FiendWeaponMelee"]),
    ("Raider1Helmet20", &["LootArmorFiendHelmetAll"]),
    ("Raider2Helmet20", &["LootArmorFiendHelmetAll"]),
    ("Raider3Helmet20", &["LootArmorFiendHelmetAll"]),
    ("Talon1WeaponGun", &["LL2Tier2GunsMercenary"]),
    ("Talon2WeaponGun", &["LL2Tier2GunsMercenary"]),
    ("Talon3WeaponGun", &["LL2Tier3GunsMercenary"]),
    ("TalonWeaponMelee", &["LL2Tier2MeleeMercenary"]),
    ("WastelanderWeapon", &["LL2Tier2GunsWasteland", "LL2Tier1MeleeWasteland"]),
];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(run.is_pair("fo3", "fo4").then(|| Box::new(Merge) as Box<dyn RuleSet>))
}

struct Merge;

impl RuleSet for Merge {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(fnv) = world.masters.iter().find(|m| m.name.eq_ignore_ascii_case(DEPENDENCY)).cloned() else { return report };
        if !numbered_alike(&world.target, &fnv) {
            report.warn(MERGE_FNV_ITEM_POOL.name, format!("{} does not list {DEPENDENCY}'s masters and then {DEPENDENCY} first: lists not merged", world.target.name));
            return report;
        }
        let merged = engine::per_record(world, &[*b"LVLI"], |w, list| merged(w, &fnv, list));
        let rows = add_table_rows(world, &fnv, &mut report);
        report.changed(MERGE_FNV_ITEM_POOL.name, merged + rows);
        report
    }
}

fn add_table_rows(world: &mut World<'_>, fnv: &Plugin, report: &mut Report) -> usize {
    let fo3_lists = lists_by_editor_id(&world.target, TABLE.iter().map(|(fo3, _)| *fo3));
    let fnv_lists = lists_by_editor_id(fnv, TABLE.iter().flat_map(|(_, fnv)| fnv.iter().copied()));
    let mut changed = Vec::new();
    for (name, sources) in TABLE {
        let Some(mut list) = fo3_lists.get(name).and_then(|raw| world.target_record(*raw)) else {
            report.warn(MERGE_FNV_ITEM_POOL.name, format!("{} has no LVLI {name}", world.target.name));
            continue;
        };
        let named: FxHashSet<u32> = entry_items(&list).collect();
        let mut added = Vec::new();
        for source in sources {
            match fnv_lists.get(source) {
                Some(raw) if !named.contains(raw) => added.push(Sub { sig: *b"LVLO", data: entry(*raw) }),
                Some(_) => {}
                None => report.warn(MERGE_FNV_ITEM_POOL.name, format!("{DEPENDENCY} has no LVLI {source}")),
            }
        }
        if !added.is_empty() {
            append_entries(&mut list, added);
            changed.push(list);
        }
    }
    let count = changed.len();
    world.commit(changed);
    count
}

fn lists_by_editor_id<'a>(plugin: &Plugin, names: impl IntoIterator<Item = &'a str>) -> FxHashMap<&'a str, u32> {
    let wanted: FxHashSet<&str> = names.into_iter().collect();
    let mut found = FxHashMap::default();
    for &raw in plugin.form_ids(b"LVLI") {
        let editor_id = plugin.read(raw).and_then(|rec| rec.first(b"EDID").map(editor_id_of));
        if let Some(name) = editor_id.and_then(|e| wanted.get(e.as_str()).copied()) {
            found.insert(name, raw);
        }
    }
    found
}

fn entry(item: u32) -> Vec<u8> {
    let mut entry = vec![0; ENTRY_LEN];
    entry[0..2].copy_from_slice(&1u16.to_le_bytes());
    entry[ENTRY_ITEM..ENTRY_ITEM + 4].copy_from_slice(&item.to_le_bytes());
    entry[ENTRY_COUNT..ENTRY_COUNT + 2].copy_from_slice(&1u16.to_le_bytes());
    entry
}

/// FNV.esm's FormIDs read the same in the target: its master table starts with FNV.esm's, then FNV.esm.
fn numbered_alike(target: &Plugin, fnv: &Plugin) -> bool {
    target.masters.get(fnv.masters.len()).is_some_and(|m| m.eq_ignore_ascii_case(&fnv.name))
        && target.masters.iter().zip(&fnv.masters).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn merged(world: &World<'_>, fnv: &Plugin, mut list: Rec) -> Option<Rec> {
    let local = list.form_id & LOCAL;
    if list.form_id >> 24 != world.target.own_index() || local >= FIRST_DLC_ID {
        return None;
    }
    let twin = fnv.read((fnv.own_index() << 24) | local).filter(|twin| twin.sig == *b"LVLI")?;
    if (use_all(&list) && !vendor_stock(&list)) || caps_only(&list) || caps_only(&twin) {
        return None;
    }
    let mut have: Vec<&[Sub]> = entry_blocks(&list).collect();
    let mut added = Vec::new();
    for block in entry_blocks(&twin).map(|block| inherited(world, fnv, block)) {
        match have.iter().position(|h| *h == block.as_slice()) {
            Some(at) => {
                have.swap_remove(at);
            }
            None => added.extend(block),
        }
    }
    if added.is_empty() {
        return None;
    }
    append_entries(&mut list, added);
    Some(list)
}

fn append_entries(list: &mut Rec, entries: Vec<Sub>) {
    let at = match list.subs.iter().rposition(|s| matches!(&s.sig, b"LVLO" | b"COED")) {
        Some(last) => last + 1,
        None => list.subs.iter().position(|s| matches!(&s.sig, b"LLKC" | b"LVSG" | b"ONAM")).unwrap_or(list.subs.len()),
    };
    list.subs.splice(at..at, entries);
    let count = list.subs.iter().filter(|s| s.sig == *b"LVLO").count().min(usize::from(u8::MAX)) as u8;
    list.set_or_insert_before(*b"LLCT", &[count], &[*b"LVLO"]);
}

fn entry_blocks(list: &Rec) -> impl Iterator<Item = &[Sub]> {
    list.subs.chunk_by(|_, next| next.sig == *b"COED").filter(|block| block[0].sig == *b"LVLO")
}

fn inherited(world: &World<'_>, fnv: &Plugin, block: &[Sub]) -> Vec<Sub> {
    let mut block = block.to_vec();
    let entry = &mut block[0].data;
    if let Some(item) = entry.get(ENTRY_ITEM..ENTRY_ITEM + 4).map(|d| u32_at(d, 0)) {
        let own = (world.target.own_index() << 24) | (item & LOCAL);
        if item >> 24 == fnv.own_index() && item & LOCAL < FIRST_DLC_ID && world.contains(own) {
            entry[ENTRY_ITEM..ENTRY_ITEM + 4].copy_from_slice(&own.to_le_bytes());
        }
    }
    block
}

fn use_all(list: &Rec) -> bool {
    list.first(b"LVLF").and_then(<[u8]>::first).is_some_and(|flags| flags & USE_ALL != 0)
}

fn vendor_stock(list: &Rec) -> bool {
    list.first(b"EDID").is_some_and(|editor_id| editor_id.starts_with(b"Vendor"))
}

fn entry_items(list: &Rec) -> impl Iterator<Item = u32> + '_ {
    list.subs.iter().filter(|s| s.sig == *b"LVLO" && s.data.len() >= ENTRY_ITEM + 4).map(|s| u32_at(&s.data, ENTRY_ITEM))
}

fn caps_only(list: &Rec) -> bool {
    let mut items = entry_items(list).peekable();
    items.peek().is_some() && items.all(|item| item == CAPS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radio::zstring;
    use crate::speech::new_rec;
    use std::path::Path;
    use std::sync::Arc;

    const FNV: u32 = 0x0100_0000;
    const FO3: u32 = 0x0200_0000;

    fn list(form_id: u32, flags: u8, items: &[u32]) -> Rec {
        let mut subs = vec![(b"LVLF", vec![flags]), (b"LLCT", vec![items.len() as u8])];
        subs.extend(items.iter().map(|item| (b"LVLO", entry(*item))));
        new_rec(b"LVLI", form_id, subs)
    }

    fn named(editor_id: &str, mut list: Rec) -> Rec {
        list.subs.insert(0, Sub { sig: *b"EDID", data: zstring(editor_id) });
        list
    }

    fn items(world: &World<'_>, raw: u32) -> Vec<u32> {
        entry_items(&world.target_record(raw).unwrap()).collect()
    }

    fn merge(fo3: &[Rec], fnv: &[Rec]) -> (World<'static>, Report) {
        let fnv = Plugin::from_records("FNV.esm", &["Fallout4.esm"], fnv).unwrap();
        let fo3 = Plugin::from_records("FO3.esm", &["Fallout4.esm", "FNV.esm"], fo3).unwrap();
        let mut world = World::new(fo3, vec![Arc::new(fnv)], None);
        let report = Merge.run(&mut world);
        (world, report)
    }

    #[test]
    fn a_list_takes_the_entries_its_fnv_copy_adds_once() {
        let fo3 = [list(FO3 | 0x800, 0, &[FO3 | 0x901, FO3 | 0x902]), list(FO3 | 0x810, 0, &[FO3 | 0x902]), new_rec(b"MISC", FO3 | 0x901, vec![])];
        let fnv = [list(FNV | 0x800, 0, &[FNV | 0x901, FNV | 0x900, FNV | 0x900, FNV | 0x810]), list(FNV | 0x810, 0, &[FO3 | 0x902])];
        let (world, report) = merge(&fo3, &fnv);
        assert_eq!(items(&world, FO3 | 0x800), [FO3 | 0x901, FO3 | 0x902, FNV | 0x900, FNV | 0x900, FO3 | 0x810]);
        assert_eq!(world.target_record(FO3 | 0x800).unwrap().first(b"LLCT"), Some(&[5][..]));
        assert_eq!(report.rules[0].changed, 1);
    }

    #[test]
    fn use_all_caps_only_and_dlc_slot_lists_are_left_alone() {
        let fo3 = [list(FO3 | 0x820, USE_ALL, &[FO3 | 0x902]), list(FO3 | 0x830, 0, &[CAPS]), list(FO3 | 0x50_0800, 0, &[FO3 | 0x902])];
        let fnv = [list(FNV | 0x820, USE_ALL, &[FNV | 0x900]), list(FNV | 0x830, 0, &[CAPS, CAPS]), list(FNV | 0x50_0800, 0, &[FNV | 0x900])];
        let (_, report) = merge(&fo3, &fnv);
        assert_eq!(report.rules[0].changed, 0);
        {
            let fo3 = [named("VendorAmmo10mm", list(FO3 | 0x820, USE_ALL, &[FO3 | 0x902]))];
            let fnv = [named("VendorAmmo10mm", list(FNV | 0x820, USE_ALL, &[FNV | 0x900]))];
            let (world, _) = merge(&fo3, &fnv);
            assert_eq!(items(&world, FO3 | 0x820), [FO3 | 0x902, FNV | 0x900]);
        }
    }

    #[test]
    fn a_table_row_adds_its_fnv_list_once() {
        let fo3 = [named("Raider1WeaponGun", list(FO3 | 0x840, 0, &[FO3 | 0x902]))];
        let fnv = [named("LL2Tier1GunsPowderGangerRenegade", list(FNV | 0x940, 0, &[FNV | 0x900]))];
        let (mut world, report) = merge(&fo3, &fnv);
        assert_eq!(items(&world, FO3 | 0x840), [FO3 | 0x902, FNV | 0x940]);
        assert!(report.rules[0].warnings.iter().any(|w| w.ends_with("has no LVLI VendorChestWeapons")), "{report:?}");
        Merge.run(&mut world);
        assert_eq!(items(&world, FO3 | 0x840), [FO3 | 0x902, FNV | 0x940]);
    }

    fn by_editor_id(plugin: &Plugin, sig: &[u8; 4], editor_id: &str) -> u32 {
        let found = plugin.form_ids(sig).iter().copied().find(|raw| plugin.read(*raw).and_then(|r| r.first(b"EDID").map(editor_id_of)).as_deref() == Some(editor_id));
        found.unwrap_or_else(|| panic!("{} has no {} {editor_id}", plugin.name, String::from_utf8_lossy(sig)))
    }

    fn leaves(world: &World<'_>, fnv: &Plugin, raw: u32, seen: &mut FxHashSet<u32>) -> FxHashSet<u32> {
        if !seen.insert(raw) {
            return FxHashSet::default();
        }
        match if raw >> 24 == fnv.own_index() { fnv.read(raw) } else { world.target_record(raw) } {
            Some(list) if list.sig == *b"LVLI" => entry_items(&list).flat_map(|item| leaves(world, fnv, item, seen)).collect(),
            _ => FxHashSet::from_iter([raw]),
        }
    }

    #[test]
    #[ignore = "needs the converted mods/FO3/FO3.esm and mods/FNV/FNV.esm"]
    fn real_fo3_lists_take_the_fnv_pool() {
        let env_or = |key: &str, default: &str| std::env::var(key).unwrap_or_else(|_| default.to_owned());
        let fo3 = Plugin::open(Path::new(&env_or("FO3_ESM", concat!(env!("CARGO_MANIFEST_DIR"), "/../../mods/FO3/FO3.esm")))).unwrap();
        let fnv = Arc::new(Plugin::open(Path::new(&env_or("FNV_ESM", concat!(env!("CARGO_MANIFEST_DIR"), "/../../mods/FNV/FNV.esm")))).unwrap());
        let mut world = World::new(fo3, vec![fnv.clone()], None);
        let before: Vec<Rec> = world.target_form_ids(b"LVLI").into_iter().filter_map(|raw| world.target_record(raw)).collect();
        let report = Merge.run(&mut world);
        assert!(report.rules.iter().all(|r| r.warnings.is_empty()), "{report:?}");

        let (mut lists, mut added) = (0, 0);
        for old in &before {
            let new = world.target_record(old.form_id).unwrap();
            if new == *old {
                continue;
            }
            assert!((!use_all(old) || vendor_stock(old)) && !caps_only(old), "{:08X} is a Use All loadout or caps only", old.form_id);
            let (old_entries, new_entries): (Vec<_>, Vec<_>) = (entry_blocks(old).collect(), entry_blocks(&new).collect());
            assert_eq!(new_entries[..old_entries.len()], old_entries[..], "{:08X} lost or reordered an entry", old.form_id);
            assert!(new_entries.len() <= 192, "{:08X} has {} entries", old.form_id, new_entries.len());
            lists += 1;
            added += new_entries.len() - old_entries.len();
        }
        eprintln!("{lists} lists gained {added} entries");

        let target = &world.target;
        let rifle = items(&world, by_editor_id(target, b"LVLI", "RaiderWeaponRifle"));
        for gun in ["WithAmmoNVCowboyRepeaterLoot", "WithAmmoNVVarmintRifleLoot"] {
            assert!(rifle.contains(&by_editor_id(&fnv, b"LVLI", gun)), "RaiderWeaponRifle lacks {gun}");
        }
        let reach = |list: u32| leaves(&world, &fnv, list, &mut FxHashSet::default());
        let vendor = reach(by_editor_id(target, b"LVLI", "VendorChestWeapons"));
        let mods = reach(by_editor_id(&fnv, b"LVLI", "GunRunnerStoreWeaponMods"));
        assert!(mods.contains(&by_editor_id(&fnv, b"MISC", "ModNVVarmintRifleExtMags")) && mods.is_subset(&vendor), "VendorChestWeapons lacks FNV's weapon mods");
        assert!(reach(by_editor_id(target, b"LVLI", "Raider1WeaponGun")).contains(&by_editor_id(&fnv, b"WEAP", "WeapNV9mmPistol")), "raiders lack the 9mm pistol");
        let mut seen = FxHashSet::default();
        let reached: FxHashSet<u32> = world.target_form_ids(b"LVLI").into_iter().flat_map(|list| leaves(&world, &fnv, list, &mut seen)).collect();
        let ammo = ["Ammo308ArmorPiercing", "Ammo308HollowPoint", "Ammo5mmArmorPiercing", "Ammo5mmHollowPoint", "AmmoMissileHighExplosive", "AmmoMissileHighVelocity"];
        let food = ["NVFreshBananaYuccaFruit", "NVFreshBarrelCactusFruit", "NVFreshHoneyMesquiteFruit", "NVFreshMaize", "NVGeckoSteak", "NVGrilledMantis", "NVPinyonNuts"];
        for (sig, item) in ammo.map(|a| (b"AMMO", a)).into_iter().chain(food.map(|f| (b"ALCH", f))) {
            assert!(reached.contains(&by_editor_id(&fnv, sig, item)), "no FO3 list reaches {item}");
        }
        let chinese = by_editor_id(target, b"LVLI", "CondChineseAssaultRifleLoot");
        assert_eq!(world.target_record(chinese), target.read(chinese), "the FO3-only rifle list changed");
        assert_eq!(Merge.run(&mut world).rules[0].changed, 0, "a second merge changed lists");
    }
}
