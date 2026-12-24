//! Skyrim `COBJ` ingredients and created count. FO4 lists the ingredients in one `FVPA` (form, count rows) and keeps the
//! created count in `INTV` (count, priority); its `NAM1`, Skyrim's count, is unused.
//!
//! FO4's CookingMenu skips a recipe without an `FNAM` category and names its categories after those keywords, which must
//! be of type Recipe Filter. Skyrim has no such field, so the category comes from what the recipe makes ([`category`]).

use conv_core::plugin::Rec;
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::Kind;
use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, Warning, World, SKYRIM_RECIPE_FILTERS};

use super::fo4;

const ROW: usize = 8;

/// The `KYWD` type an `FNAM` keyword must have.
pub const RECIPE_FILTER: u32 = 9;

/// (EditorID suffix, menu name) of the categories FO4 has no keyword for, made by `seed::allocate_runtime_records`.
pub const NEW_CATEGORIES: [(&str, &str); 7] = [
    ("Weapons", "WEAPONS"), ("Armor", "ARMOR"), ("Jewelry", "JEWELRY"), ("Ammo", "AMMO"), ("Materials", "MATERIALS"), ("Baking", "BAKING"), ("HouseParts", "HOUSE PARTS"),
];

const FO4_SOUP: u32 = 0x10_214E;
const FO4_ROAST: u32 = 0x10_214D;
const FO4_POISON: u32 = 0x06_980D;
const FO4_UTILITY: u32 = 0x06_980B;

/// The benches that improve gear the player already has. Their recipes name the item itself, so listed in the crafting
/// menu they would hand out a second one for the price of an upgrade.
const TEMPERING: [&str; 2] = ["CraftingSmithingSharpeningWheel", "CraftingSmithingArmorTable"];
const BAKING: [&str; 2] = ["BYOHCraftingOven", "isGrainMill"];

fn read(world: &World, key: FormKey) -> Option<Rec> {
    let name = world.names.name(key.plugin);
    let plugin = std::iter::once(&world.source).chain(&world.source_masters).find(|p| p.name.eq_ignore_ascii_case(name))?;
    plugin.read((plugin.own_index() << 24) | key.local)
}

fn editor_id(rec: &Rec) -> String {
    rec.first(b"EDID").map(conv_translate::default::zstring).unwrap_or_default()
}

fn is_jewelry(world: &World, armor: &Rec) -> bool {
    armor.first(b"KWDA").unwrap_or_default().chunks_exact(4).any(|raw| {
        let key = world.source_key(u32::from_le_bytes(raw.try_into().unwrap()));
        key.and_then(|k| read(world, k)).is_some_and(|k| editor_id(&k) == "VendorItemJewelry")
    })
}

fn category(world: &World, bench: &str, created: &Rec) -> Option<FormKey> {
    if TEMPERING.contains(&bench) {
        return None;
    }
    let new = |name: &str| {
        let index = NEW_CATEGORIES.iter().position(|(n, _)| *n == name).expect("a listed category");
        FormKey { plugin: world.names.get(SKYRIM_RECIPE_FILTERS).expect("fixed plugin names are interned by World::new"), local: index as u32 + 1 }
    };
    let name = editor_id(created);
    Some(match &created.sig {
        b"WEAP" => new("Weapons"),
        b"ARMO" if is_jewelry(world, created) => new("Jewelry"),
        b"ARMO" => new("Armor"),
        b"AMMO" => new("Ammo"),
        b"ALCH" if name.contains("Poison") => fo4(world, FO4_POISON),
        b"ALCH" if BAKING.contains(&bench) => new("Baking"),
        b"ALCH" if ["Soup", "Stew", "Chowder", "Fondue"].iter().any(|dish| name.contains(dish)) => fo4(world, FO4_SOUP),
        b"ALCH" => fo4(world, FO4_ROAST),
        b"MISC" if bench.starts_with("BYOHBuilding") => new("HouseParts"),
        b"MISC" => new("Materials"),
        _ => fo4(world, FO4_UTILITY),
    })
}

fn missing(recipe: u32, item: u32, row: &[u8]) -> Warning {
    let count = i32::from_le_bytes(row[4..].try_into().unwrap());
    Warning::new("skyrim_recipe_ingredient_missing", format!("COBJ {recipe:06X}: {item:06X} x{count} has no converted record"))
}

/// Runs after `bind_record_struct_links` has bound the `CNTO` items.
pub fn lower(world: &World, c: &mut Cand) {
    if c.rec.sig != *b"COBJ" {
        return;
    }
    let recipe = c.source.local;
    let warnings = edit(c, |es| {
        let mut warnings = Vec::new();
        let mut fvpa = Entry { sig: *b"FVPA", data: Vec::new(), kind: Kind::Fitted, sites: Vec::new() };
        let at = es.iter().position(|e| e.is(b"CNTO"));
        for e in es.iter().filter(|e| e.is(b"CNTO") && e.data.len() == ROW) {
            let Some((_, item)) = e.sites.first() else {
                warnings.push(missing(recipe, 0, &e.data));
                continue;
            };
            fvpa.sites.push((fvpa.data.len() as u32, item.clone()));
            fvpa.data.extend_from_slice(&e.data);
        }
        if let Some(at) = at.filter(|_| !fvpa.data.is_empty()) {
            es.insert(at, fvpa);
        }
        es.retain(|e| !matches!(&e.sig, b"COCT" | b"CNTO"));
        for e in es.iter_mut().filter(|e| e.is(b"NAM1")) {
            let [low, high] = e.u16().unwrap_or(1).to_le_bytes();
            *e = Entry { sig: *b"INTV", data: vec![low, high, 0, 0], kind: Kind::Fitted, sites: Vec::new() };
        }
        let named = |sig: &[u8; 4]| es.iter().position(|e| e.is(sig)).and_then(|at| Some((at, read(world, es[at].fk_key()?)?)));
        if let (Some((at, bench)), Some((_, created))) = (named(b"BNAM"), named(b"CNAM"))
            && let Some(key) = category(world, &editor_id(&bench), &created)
        {
            es.insert(at + 1, Entry { sig: *b"FNAM", data: key.local.to_le_bytes().to_vec(), kind: Kind::FormIds, sites: vec![(0, SiteKind::FormRef(key))] });
        }
        warnings
    });
    c.rec.warnings.extend(warnings);
}

/// Every record that converts has its target by now, so an ingredient without one would dangle.
pub fn drop_unmapped_ingredients(world: &World, mapper: &mut Mapper, c: &mut Cand) -> Outcome {
    let mut out = Outcome::KEEP;
    if c.rec.sig != *b"COBJ" {
        return out;
    }
    let recipe = c.source.local;
    let fo4_plugin = fo4(world, 0).plugin;
    edit(c, |es| {
        for e in es.iter_mut().filter(|e| e.is(b"FVPA")) {
            let rows = std::mem::take(&mut e.data);
            let sites = std::mem::take(&mut e.sites);
            for (row, (_, item)) in rows.chunks_exact(ROW).zip(sites) {
                let SiteKind::FormRef(key) = item else { continue };
                if key.plugin == fo4_plugin || mapper.lookup(key).is_some_and(|target| target.local != 0) {
                    e.sites.push((e.data.len() as u32, item));
                    e.data.extend_from_slice(row);
                } else {
                    out.warnings.push(missing(recipe, key.local, row));
                }
            }
        }
        es.retain(|e| !e.is(b"FVPA") || !e.data.is_empty());
    });
    out
}
