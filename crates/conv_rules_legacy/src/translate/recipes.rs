//! FNV `RCPE` recipes → FO4 `COBJ` for the CookingMenu (`B21_LotW_Script.ShowRecipeMenu` opens it on a type-5 bench carrying
//! the recipe's top category keyword). The menu lists a COBJ whose `BNAM` is on the bench, that has an `FNAM` category, whose
//! conditions pass for the player (HasPerk rows excepted: those show as a requirement) and whose `CNAM` has a name. So:
//! `DATA` category → `BNAM`, sub-category → `FNAM`, `RCIL`/`RCQY` → `FVPA`, the first `RCOD` → `CNAM` + `INTV`, and the skill
//! requirement → a leading GetActorValue row that pass A lowers with the source rows. FO4 crafts one created object; the
//! other outputs (ammo breakdown) are added by LotW from the `Recipes` catalog ([`extra_outputs`]).

use conv_translate::default::Kind;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::World;

use super::conditions::LEGACY_CTDA_LEN;
use super::fields::Entry;
use super::lane_a::raw_key;

const GET_ACTOR_VALUE: u16 = 14;
const GREATER_OR_EQUAL: u8 = 3 << 5;

#[derive(Debug, Default, PartialEq)]
pub struct Recipe {
    pub skill: Option<(u32, f32)>,
    pub category: Option<FormKey>,
    pub sub_category: Option<FormKey>,
    pub inputs: Vec<(FormKey, u32)>,
    pub outputs: Vec<(FormKey, u32)>,
}

fn form_at(world: &World, e: &Entry, off: u32) -> Option<FormKey> {
    e.sites.iter().find_map(|(o, s)| match s {
        SiteKind::FormRef(k) if *o == off => Some(*k),
        _ => None,
    })
    .or_else(|| e.data.get(off as usize..off as usize + 4).and_then(|b| raw_key(world, u32::from_le_bytes(b.try_into().unwrap()))))
}

pub fn read(world: &World, entries: &[Entry]) -> Recipe {
    let mut recipe = Recipe::default();
    let mut pending: Option<(bool, FormKey)> = None;
    let push = |recipe: &mut Recipe, item: Option<(bool, FormKey)>, count: u32| {
        if let Some((output, key)) = item {
            if output { recipe.outputs.push((key, count)) } else { recipe.inputs.push((key, count)) }
        }
    };
    for e in entries {
        match &e.sig {
            b"RCIL" | b"RCOD" => {
                push(&mut recipe, pending.take(), 1);
                pending = form_at(world, e, 0).map(|k| (e.is(b"RCOD"), k));
            }
            b"RCQY" => {
                let count = e.data.get(..4).map_or(1, |b| u32::from_le_bytes(b.try_into().unwrap()));
                push(&mut recipe, pending.take(), count);
            }
            b"DATA" if e.data.len() >= 16 => {
                let skill = i32::from_le_bytes(e.data[..4].try_into().unwrap());
                let level = u32::from_le_bytes(e.data[4..8].try_into().unwrap());
                recipe.skill = (skill >= 0 && level > 0).then_some((skill as u32, level as f32));
                recipe.category = form_at(world, e, 8);
                recipe.sub_category = form_at(world, e, 12);
            }
            _ => {}
        }
    }
    push(&mut recipe, pending.take(), 1);
    recipe
}

/// FNV GetActorValue(skill) >= level on the subject (the CookingMenu runs conditions on the player).
fn skill_row(skill: u32, level: f32) -> Entry {
    let mut row = [0_u8; LEGACY_CTDA_LEN];
    row[0] = GREATER_OR_EQUAL;
    row[4..8].copy_from_slice(&level.to_le_bytes());
    row[8..10].copy_from_slice(&GET_ACTOR_VALUE.to_le_bytes());
    row[12..16].copy_from_slice(&skill.to_le_bytes());
    Entry::bytes(b"CTDA", &row)
}

fn form_list(sig: &[u8; 4], keys: &[FormKey]) -> Entry {
    let data = keys.iter().flat_map(|k| k.local.to_le_bytes()).collect();
    let sites = keys.iter().enumerate().map(|(i, &k)| (4 * i as u32, SiteKind::FormRef(k))).collect();
    Entry { sig: *sig, data, kind: Kind::FormIds, sites }
}

pub fn lower(world: &World, entries: &mut Vec<Entry>) {
    let recipe = read(world, entries);
    let source = std::mem::take(entries);
    entries.extend(source.iter().filter(|e| e.is(b"EDID")).cloned());
    if !recipe.inputs.is_empty() {
        let mut data = Vec::with_capacity(8 * recipe.inputs.len());
        let mut refs = Vec::with_capacity(recipe.inputs.len());
        for &(key, count) in &recipe.inputs {
            refs.push((data.len() as u32, key));
            data.extend_from_slice(&key.local.to_le_bytes());
            data.extend_from_slice(&count.to_le_bytes());
        }
        entries.push(Entry::fitted(b"FVPA", data, &refs));
    }
    // Leading and ANDed, so it gates the source rows' OR groups as a whole.
    entries.extend(recipe.skill.map(|(skill, level)| skill_row(skill, level)));
    entries.extend(source.into_iter().filter(|e| e.is(b"CTDA") || e.is(b"CIS1") || e.is(b"CIS2")));
    if let Some(&(created, count)) = recipe.outputs.first() {
        entries.push(Entry::fk(b"CNAM", created));
        let mut intv = (count.min(u32::from(u16::MAX)) as u16).to_le_bytes().to_vec();
        intv.extend_from_slice(&0_u16.to_le_bytes());
        entries.push(Entry::fitted(b"INTV", intv, &[]));
    }
    if let Some(category) = recipe.category {
        entries.push(Entry::fk(b"BNAM", category));
    }
    // The menu drops a recipe without a category.
    if let Some(filter) = recipe.sub_category.or(recipe.category) {
        entries.push(form_list(b"FNAM", &[filter]));
    }
}

/// RCCT → KYWD. A COBJ's `FNAM` is stored as an index into FO4's table of Recipe Filter keywords
/// (`BGSTypedKeywordValueArray<9>::LoadData`): a keyword of another type gets -1, the CK's "Invalid Typed Keyword", and the
/// menu has no category to list the recipe under. A sub-category (`DATA` bit 0) is what `FNAM` names, so it is typed Recipe
/// Filter; a top category is the bench keyword, untyped as in vanilla.
pub fn type_sub_category(entries: &mut Vec<Entry>) {
    const RECIPE_FILTER: u32 = 9;
    if entries.iter().any(|e| e.is(b"DATA") && e.data.first().is_some_and(|flags| flags & 1 != 0)) {
        entries.push(Entry::uint(b"TNAM", RECIPE_FILTER));
    }
}

pub fn extra_outputs(recipe: &Recipe) -> &[(FormKey, u32)] {
    recipe.outputs.get(1..).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;
    use conv_translate::default::Decoder;
    use conv_translate::driver::Cand;
    use conv_translate::world::RunConfig;
    use std::sync::Arc;

    use crate::translate::fields::{edit, view};

    fn source() -> String {
        std::env::var("B21_FNV_ESM").unwrap_or_else(|_| "C:/Games/Fallout New Vegas/Data/FalloutNV.esm".into())
    }

    fn lowered(world: &World, plugin: &Plugin, local: u32) -> (Recipe, Vec<Entry>) {
        let decoded = Decoder::new(world).decode(world, &plugin.read(local).unwrap());
        let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        let recipe = read(world, &view(&c));
        edit(&mut c, |e| lower(world, e));
        (recipe, view(&c))
    }

    /// `B21_FNV_ESM=<FalloutNV.esm> cargo test -p conv_rules_legacy --lib recipes -- --ignored`
    #[test]
    #[ignore = "reads FalloutNV.esm"]
    fn fnv_recipes_lower_to_cooking_menu_cobj() {
        let plugin = Arc::new(Plugin::open(std::path::Path::new(&source())).unwrap());
        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "FalloutNV.esm".into(), target_localized: false };
        let world = World::new(config, plugin.clone(), false, Default::default(), vec![], vec![]).unwrap();
        let fnv = world.names.get("FalloutNV.esm").unwrap();
        let k = |local| FormKey { plugin: fnv, local };

        // RecipeHealingPowder: Campfire / Chems, Broc Flower + Xander Root -> Healing Powder, no skill.
        let (recipe, entries) = lowered(&world, &plugin, 0x13B2C2);
        assert_eq!(recipe.inputs, [(k(0x13B2B9), 1), (k(0x13B2BA), 1)]);
        assert_eq!(recipe.outputs, [(k(0x136A1D), 1)]);
        assert_eq!((recipe.category, recipe.sub_category, recipe.skill), (Some(k(0x13B2C0)), Some(k(0x1613CF)), None));
        let sigs: Vec<&[u8]> = entries.iter().map(|e| &e.sig[..]).collect();
        assert_eq!(sigs, [&b"EDID"[..], b"FVPA", b"CNAM", b"INTV", b"BNAM", b"FNAM"]);
        let fvpa = &entries[1];
        assert_eq!(fvpa.data, [0x13B2B9_u32.to_le_bytes(), 1u32.to_le_bytes(), 0x13B2BA_u32.to_le_bytes(), 1u32.to_le_bytes()].concat());
        assert_eq!(fvpa.sites, [(0, SiteKind::FormRef(k(0x13B2B9))), (8, SiteKind::FormRef(k(0x13B2BA)))]);
        assert_eq!(entries[3].data, [1, 0, 0, 0]);
        assert_eq!(entries[4].fk_key(), Some(k(0x13B2C0)));
        assert_eq!(entries[5].sites, [(0, SiteKind::FormRef(k(0x1613CF)))]);

        // Every vanilla recipe has a bench, a category and an output; 14 have more outputs than FO4 crafts.
        let mut extras = 0;
        let mut skills = 0;
        for &raw in plugin.form_ids(b"RCPE") {
            let (recipe, entries) = lowered(&world, &plugin, raw);
            assert!(recipe.category.is_some() && !recipe.outputs.is_empty() && !recipe.inputs.is_empty(), "{raw:06X}");
            assert!(entries.iter().any(|e| e.is(b"FNAM")) && entries.iter().any(|e| e.is(b"BNAM")), "{raw:06X}");
            extras += usize::from(!extra_outputs(&recipe).is_empty());
            if let Some((skill, level)) = recipe.skill {
                skills += 1;
                let first = entries.iter().find(|e| e.is(b"CTDA")).unwrap();
                assert_eq!(first.raw().map(|r| (r[0], u16::from_le_bytes([r[8], r[9]]), u32::from_le_bytes(r[12..16].try_into().unwrap()), f32::from_le_bytes(r[4..8].try_into().unwrap()))), Some((GREATER_OR_EQUAL, GET_ACTOR_VALUE, skill, level)));
            }
            assert!(entries.iter().filter(|e| e.is(b"CTDA")).all(|e| e.raw().is_some()), "{raw:06X}");
        }
        assert_eq!(plugin.form_ids(b"RCPE").len(), 105);
        assert_eq!(extras, 14);
        assert!(skills > 80, "{skills}");
    }
}
