//! Starfield legendary mods in FO4's legendary roller.
//!
//! Starfield rolls legendaries from `LGDI` records: `BNAM` rows (star rank, OMOD), `CNAM` include filters
//! (star rank, index of the mod among that rank's rows, KYWD: the item needs one of the mod's keywords;
//! the oxygen mods name the helmet and pack, the body mods the body). FO4 rolls them in
//! `LegendaryItemQuest` (`LegendaryItemQuestScript.LegendaryModRules`: struct rows of `LegendaryObjectMod`
//! and an `AllowedKeywords` FLST, any of whose keywords the item must carry; the DLCs append theirs at
//! quest start). [`rules`] reads every converted Starfield legendary armor/weapon mod with the keywords
//! it is allowed on; a mod with no include filter takes its item kind's ([`ARMOR_KEYWORDS`],
//! [`WEAPON_KEYWORDS`]). Keywords that map onto a `Fallout4.esm` one (`HasScope`, `HasScopeRecon`)
//! drop, so the mods only roll on Starfield gear (a filter they empty takes the defaults); [`append_rules`]
//! adds them to the quest's VMAD. The `emit_starfield_runtime_data` phase writes the FLSTs and the
//! `LegendaryItemQuest` override.
//!
//! Starfield's `ap_Legendary_rank_1` is FO4's `ap_Legendary` (both 1E32C8, the mapper seed): rank-1
//! mods attach where FO4's do, so FO4's roller also attaches its own legendaries to Starfield gear.
//! Ranks 2-4 keep their own attach points. Creature/NPC legendaries (`mod_CCT_*`) have no FO4 roller.

use conv_codecs::obts::{OmodData, OmodTarget};
use conv_codecs::vmad::{Member, Object, Script, Value, Vmad, PROPERTY_EDITED};
use conv_codecs::{Codec, Game};
use rustc_hash::FxHashMap;

use crate::catalogs::{by_editor_id, field, subs, u32_at, CatalogSource};

/// Keywords a Starfield legendary armor mod with no include filter is allowed on: the spacesuit pieces.
pub const ARMOR_KEYWORDS: &[&str] = &["ArmorTypeSpacesuitBody", "ArmorTypeSpacesuitHelmet", "ArmorTypeSpacesuitBackpack"];
/// Keywords a Starfield legendary weapon mod with no include filter is allowed on.
pub const WEAPON_KEYWORDS: &[&str] = &["WeaponTypeRanged", "WeaponTypeDisplay_Melee"];

pub const LEGENDARY_QUEST: &str = "LegendaryItemQuest";
pub const LEGENDARY_SCRIPT: &str = "LegendaryItemQuestScript";
const RULES_PROPERTY: &str = "LegendaryModRules";

/// One Starfield legendary mod and the keywords (any of) an item needs for it, as source FormIDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub omod: u32,
    pub keywords: Vec<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Armor,
    Weapon,
}

fn kind(src: &dyn CatalogSource, omod: u32) -> Option<Kind> {
    let data = OmodData::parse(field(&subs(src, omod), b"DATA")?, Game::Starfield)?;
    match &data.target {
        OmodTarget::InstanceData(name) if name == crate::translate::armor::ARMOR_INSTANCE => Some(Kind::Armor),
        OmodTarget::InstanceData(name) if name == crate::translate::weapons::WEAPON_INSTANCE => Some(Kind::Weapon),
        _ => None,
    }
}

/// Every armor/weapon legendary mod of the source's `LGDI`s with the keywords it is allowed on (the
/// union over the lists naming it), sorted by mod.
pub fn rules(src: &dyn CatalogSource) -> Vec<Rule> {
    let keywords = by_editor_id(src, b"KYWD");
    let starfield_only = |raw: u32| src.key(raw).is_some_and(|k| !k.starts_with("Fallout4.esm|"));
    let defaults = |names: &[&str]| -> Vec<u32> { names.iter().filter_map(|n| keywords.get(*n).copied()).filter(|k| starfield_only(*k)).collect() };
    let (armor, weapon) = (defaults(ARMOR_KEYWORDS), defaults(WEAPON_KEYWORDS));
    let mut out: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for list in src.ids(b"LGDI") {
        let s = subs(src, list);
        let mods: Vec<(u32, u32)> = field(&s, b"BNAM").unwrap_or_default().chunks_exact(8).filter_map(|r| Some((u32_at(r, 0)?, u32_at(r, 4)?))).collect();
        let filters: Vec<(u32, u32, u32)> = field(&s, b"CNAM").unwrap_or_default().chunks_exact(12).filter_map(|r| Some((u32_at(r, 0)?, u32_at(r, 4)?, u32_at(r, 8)?))).collect();
        let mut index: FxHashMap<u32, u32> = FxHashMap::default();
        for (rank, omod) in mods {
            let at = index.entry(rank).or_default();
            let own: Vec<u32> = filters.iter().filter(|(r, i, _)| (*r, *i) == (rank, *at)).map(|(.., k)| *k).filter(|k| starfield_only(*k)).collect();
            *at += 1;
            let Some(kind) = kind(src, omod).filter(|_| src.key(omod).is_some()) else { continue };
            let allowed = if own.is_empty() { if kind == Kind::Armor { armor.clone() } else { weapon.clone() } } else { own };
            out.entry(omod).or_default().extend(allowed);
        }
    }
    let mut rules: Vec<Rule> = out
        .into_iter()
        .map(|(omod, mut keywords)| {
            keywords.sort_unstable();
            keywords.dedup();
            Rule { omod, keywords }
        })
        .filter(|r| !r.keywords.is_empty())
        .collect();
    rules.sort_by_key(|r| r.omod);
    rules
}

/// `LegendaryItemQuest`'s VMAD with (mod, allowed-keywords FLST) rows (output FormIDs) appended to
/// `LegendaryModRules`, rows already there skipped. `None` when the script or property is missing.
pub fn append_rules(vmad: &[u8], rows: &[(u32, u32)]) -> Option<Vec<u8>> {
    let mut v = Vmad::parse(vmad, (Game::Fo4, *b"QUST"))?;
    let script: &mut Script = v.scripts.iter_mut().find(|s| s.name.eq_ignore_ascii_case(LEGENDARY_SCRIPT.as_bytes()))?;
    let property = script.properties.iter_mut().find(|p| p.name.eq_ignore_ascii_case(RULES_PROPERTY.as_bytes()))?;
    let Value::StructArray(entries) = &mut property.value else { return None };
    let object = |form_id| Value::Object(Object { form_id, alias: -1, unused: 0 });
    let member = |name: &str, value| Member { name: name.as_bytes().to_vec(), flags: PROPERTY_EDITED, value };
    for &(omod, list) in rows {
        let present = entries.iter().any(|e| e.iter().any(|m| m.value == object(omod)));
        if !present {
            entries.push(vec![member("LegendaryObjectMod", object(omod)), member("AllowedKeywords", object(list))]);
        }
    }
    Some(v.encode())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::tests::{id, z, Mem, Real};
    use conv_codecs::obts::Property;

    fn omod_data(instance: &[u8]) -> Vec<u8> {
        OmodData {
            unknown_bool1: 0,
            unknown_bool2: 0,
            target: OmodTarget::InstanceData(instance.to_vec()),
            max_rank: 0,
            level_tier_scaled_offset: 0,
            attach_point: 0x1E32C8,
            attach_parent_slots: Vec::new(),
            items: Vec::new(),
            includes: Vec::new(),
            properties: Vec::<Property>::new(),
        }
        .encode()
    }

    /// DefaultLegendaryArmor's shape: rank-0 armor mods with no filter, a rank-0 oxygen mod for helmet
    /// and pack, a rank-1 body mod; a weapon list; a creature mod and an unconverted mod drop.
    #[test]
    fn lgdi_rows_become_rules_with_include_filters_or_kind_defaults() {
        let mut m = Mem::default();
        for (raw, eid) in [(0x10, "ArmorTypeSpacesuitBody"), (0x11, "ArmorTypeSpacesuitHelmet"), (0x12, "ArmorTypeSpacesuitBackpack"), (0x13, "WeaponTypeRanged"), (0x14, "WeaponTypeMelee"), (0x15, "HasScope")] {
            m.add(raw, b"KYWD", &[(b"EDID", z(eid))]);
        }
        let armor = crate::translate::armor::ARMOR_INSTANCE;
        for raw in [0x20, 0x21, 0x22, 0x25] {
            m.add(raw, b"OMOD", &[(b"DATA", omod_data(armor))]);
        }
        m.add(0x23, b"OMOD", &[(b"DATA", omod_data(crate::translate::weapons::WEAPON_INSTANCE))]);
        m.add(0x24, b"OMOD", &[(b"DATA", omod_data(b"TESNPC_InstanceData"))]);
        m.unmapped.push(0x25);
        let rows = |r: &[(u32, u32)]| r.iter().flat_map(|(a, b)| [id(*a), id(*b)].concat()).collect::<Vec<u8>>();
        let filters = |r: &[(u32, u32, u32)]| r.iter().flat_map(|(a, b, c)| [id(*a), id(*b), id(*c)].concat()).collect::<Vec<u8>>();
        m.add(0x30, b"LGDI", &[(b"BNAM", rows(&[(0, 0x20), (0, 0x21), (1, 0x22), (0, 0x24), (0, 0x25)])), (b"CNAM", filters(&[(0, 1, 0x11), (0, 1, 0x12), (1, 0, 0x10)]))]);
        m.add(0x31, b"LGDI", &[(b"BNAM", rows(&[(0, 0x23)])), (b"CNAM", filters(&[(0, 0, 0x15)]))]);
        let got = rules(&m);
        assert_eq!(
            got,
            vec![
                Rule { omod: 0x20, keywords: vec![0x10, 0x11, 0x12] },
                Rule { omod: 0x21, keywords: vec![0x11, 0x12] },
                Rule { omod: 0x22, keywords: vec![0x10] },
                Rule { omod: 0x23, keywords: vec![0x15] },
            ]
        );
    }

    #[test]
    fn rules_append_to_the_struct_array_once() {
        let rule = |omod, list| vec![Member { name: b"LegendaryObjectMod".to_vec(), flags: 1, value: Value::Object(Object { form_id: omod, alias: -1, unused: 0 }) }, Member { name: b"AllowedKeywords".to_vec(), flags: 1, value: Value::Object(Object { form_id: list, alias: -1, unused: 0 }) }];
        let vmad = Vmad {
            game: Game::Fo4,
            version: 6,
            object_format: 2,
            scripts: vec![Script { name: b"LegendaryItemQuestScript".to_vec(), flags: 0, properties: vec![conv_codecs::vmad::Property { name: b"LegendaryModRules".to_vec(), flags: 1, value: Value::StructArray(vec![rule(0x1CC2A6, 0x1CCDA6)]) }] }],
            tail: conv_codecs::vmad::Tail::None,
        };
        let out = append_rules(&vmad.encode(), &[(0x0100_0800, 0x0100_0900), (0x1CC2A6, 0x0100_0900)]).unwrap();
        let back = Vmad::parse(&out, (Game::Fo4, *b"QUST")).unwrap();
        let Value::StructArray(entries) = &back.scripts[0].properties[0].value else { panic!() };
        assert_eq!(entries, &vec![rule(0x1CC2A6, 0x1CCDA6), rule(0x0100_0800, 0x0100_0900)], "a mod already ruled keeps its row");
        assert_eq!(append_rules(&[6, 0, 2, 0, 0, 0], &[(1, 2)]), None, "no script");
    }

    #[test]
    #[ignore = "set STARFIELD_ESM to the installed master"]
    fn vanilla_starfield_legendary_rules() {
        let src = Real::open();
        let got = rules(&src);
        let mut lists: Vec<&Vec<u32>> = got.iter().map(|r| &r.keywords).collect();
        lists.sort();
        lists.dedup();
        let named = |raw| crate::catalogs::editor_id(&src, raw);
        let armor = got.iter().filter(|r| kind(&src, r.omod) == Some(Kind::Armor)).count();
        println!("rules {} (armor {armor}, weapon {}), keyword lists {}", got.len(), got.len() - armor, lists.len());
        for l in &lists {
            println!("  {:?}", l.iter().map(|k| named(*k)).collect::<Vec<_>>());
        }
        assert!(armor >= 30 && got.len() - armor >= 30, "every mod_Legendary_Armor/Helmet/Pack/Wep row");
        assert!(got.iter().all(|r| named(r.omod).starts_with("mod_Legendary_")));
    }
}
