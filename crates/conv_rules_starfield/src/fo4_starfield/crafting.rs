//! The recipes of FO4's chemistry and cooking stations, and what every converted recipe costs. FO4's components are
//! Starfield's resources ([`RESOURCES`]). Recipes of settlement objects, of scrapping and of power armor pieces have no
//! workbench in Starfield and drop.

use conv_core::plugin::Rec;
use conv_rules_fo76::translate::fields::Entry;
use conv_translate::driver::{Cand, Step};
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};
use rustc_hash::FxHashMap;

use super::weapon::{finish, keyword_name, missing, on_template, template, u32_at, zstr};

pub const RECIPE_WITHOUT_BENCH: &str = "fo4_recipe_without_workbench";
/// `co_gun_mod_Solstice_Mag_Standard`: a recipe with no research condition.
pub const SF_RECIPE: u32 = 0x05_AD08;
pub const SF_ARMOR_BENCH: (u32, u32) = (0x06_57FF, 0x2C_A0A8); // WorkbenchArmorKeyword, RecipeArmorMod
/// FO4 workbench keyword → Starfield's workbench and recipe category.
const BENCHES: &[(&str, u32, u32)] = &[
    ("WorkbenchChemlab", 0x10_2158, 0x10_215A), // WorkbenchChemlabRecipeKeyword, RecipeChem
    ("WorkbenchCooking", 0x10_2152, 0x2C_6660), // WorkbenchCookingKeyword, RecipeFood
];

/// FO4 component → the Starfield resource nearest to it, common for what FO4 has everywhere.
pub const RESOURCES: &[(&str, u32)] = &[
    ("c_Acid", 0x00_57D5),                // Chlorine
    ("c_Adhesive", 0x07_7828),            // Adhesive
    ("c_Aluminum", 0x00_57D6),            // Aluminum
    ("c_AntiBallisticFiber", 0x24_577F),  // Polytextile
    ("c_Antiseptic", 0x07_7820),          // Antimicrobial
    ("c_Asbestos", 0x07_7821),            // Fiber
    ("c_Bone", 0x07_77FA),                // Structural
    ("c_Ceramic", 0x00_57D8),             // Beryllium
    ("c_Circuitry", 0x24_576E),           // Zero Wire
    ("c_Cloth", 0x07_7821),               // Fiber
    ("c_Concrete", 0x07_782D),            // Sealant
    ("c_Copper", 0x00_57CF),              // Copper
    ("c_Cork", 0x07_7821),                // Fiber
    ("c_Crystal", 0x00_57DB),             // Neodymium
    ("c_Fertilizer", 0x07_77E6),          // Nutrient
    ("c_Fiberglass", 0x07_7821),          // Fiber
    ("c_FiberOptics", 0x00_57DB),         // Neodymium
    ("c_Gears", 0x00_57CB),               // Nickel
    ("c_Glass", 0x00_57D7),               // Chlorosilanes
    ("c_Gold", 0x00_57D2),                // Gold
    ("c_Lead", 0x00_57C1),                // Lead
    ("c_Leather", 0x07_782C),             // Membrane
    ("c_NuclearMaterial", 0x00_57EB),     // Uranium
    ("c_Oil", 0x00_57C9),                 // Alkanes
    ("c_Plastic", 0x00_57E7),             // Benzene
    ("c_Rubber", 0x07_782D),              // Sealant
    ("c_Screws", 0x00_57C4),              // Tungsten
    ("c_Silver", 0x00_57C3),              // Silver
    ("c_Springs", 0x00_57CB),             // Nickel
    ("c_Steel", 0x00_57C7),               // Iron
    ("c_Wood", 0x07_77FA),                // Structural
];

/// The recipe's `FVPA` in Starfield's 12-byte rows (item, count, curve); items other than components stay their converted
/// selves.
fn ingredients(world: &World, recipe: &Rec) -> Option<Entry> {
    let mut rows: Vec<(u32, Option<FormKey>, u32)> = Vec::new();
    for row in recipe.first(b"FVPA")?.as_chunks::<8>().0 {
        let (Some(raw), Some(count)) = (u32_at(row, 0), u32_at(row, 4)) else { continue };
        let Some(item) = world.source.read(raw) else { continue };
        let (local, key) = if item.sig == *b"CMPO" {
            let name = item.first(b"EDID").map(zstr).unwrap_or_default();
            let Some((_, resource)) = RESOURCES.iter().find(|(c, _)| c.eq_ignore_ascii_case(&name)) else { continue };
            (*resource, None)
        } else {
            let Some(key) = world.source_key(raw) else { continue };
            (key.local, Some(key))
        };
        match rows.iter_mut().find(|(l, k, _)| (*l, *k) == (local, key)) {
            Some((.., n)) => *n += count,
            None => rows.push((local, key, count)),
        }
    }
    let mut out = Entry::bytes(b"FVPA", &rows.iter().flat_map(|(local, _, count)| [local.to_le_bytes(), count.to_le_bytes(), [0; 4]].concat()).collect::<Vec<u8>>());
    out.sites = rows.iter().enumerate().filter_map(|(i, (_, key, _))| Some((12 * i as u32, SiteKind::FormRef((*key)?)))).collect();
    (!rows.is_empty()).then_some(out)
}

/// `bench`: its keyword (the template's weapon bench when none) and the recipe category. FO4's conditions ask for perks
/// Starfield's skill menu cannot give, so they drop.
pub fn recipe(world: &World, c: &mut Cand, raw: u32, bench: (Option<u32>, u32), made: FormKey) -> Outcome {
    let (Some(tpl), Some(fo4)) = (template(world, SF_RECIPE), world.source.read(raw)) else { return missing(SF_RECIPE) };
    let mut out = on_template(c, &tpl, &[b"DESC"]);
    let count = fo4.first(b"INTV").and_then(|d| d.get(..2)).filter(|n| **n != [0, 0]).map(<[u8]>::to_vec);
    let cost = ingredients(world, &fo4);
    out.retain_mut(|e| {
        let value = match &e.sig {
            b"CNAM" => Some(Entry::fk(b"CNAM", made)),
            b"FNAM" => Some(Entry::bytes(b"FNAM", &bench.1.to_le_bytes())),
            b"BNAM" => bench.0.map(|keyword| Entry::bytes(b"BNAM", &keyword.to_le_bytes())),
            b"NNAM" => count.as_deref().map(|n| Entry::bytes(b"NNAM", n)),
            b"FVPA" => match &cost {
                Some(cost) => Some(cost.clone()),
                None => return false,
            },
            _ => None,
        };
        if let Some(value) = value {
            *e = value;
        }
        true
    });
    finish(world, c, &tpl, out)
}

/// `admit` and `post`, after the rules that convert mod recipes.
pub fn hooks(world: &World) -> Option<(Step, Step)> {
    let source = &world.source;
    let recipes = source.form_ids(b"COBJ");
    if recipes.is_empty() {
        return None;
    }
    let made: FxHashMap<FormKey, (u32, (u32, u32), FormKey)> = recipes
        .iter()
        .filter_map(|&raw| {
            let rec = source.read(raw)?;
            let bench = keyword_name(source, u32_at(rec.first(b"BNAM")?, 0)?);
            let (_, keyword, category) = BENCHES.iter().find(|(name, ..)| *name == bench)?;
            let item = u32_at(rec.first(b"CNAM")?, 0).filter(|item| matches!(source.sig(*item).as_ref(), Some(b"ALCH" | b"MISC" | b"WEAP" | b"AMMO")))?;
            Some((world.source_key(raw)?, (raw, (*keyword, *category), world.source_key(item)?)))
        })
        .collect();
    let admitted: rustc_hash::FxHashSet<FormKey> = made.keys().copied().collect();
    let admit: Step = Box::new(move |_, c| {
        if c.source_sig != *b"COBJ" || c.ignore_skip || admitted.contains(&c.source) {
            return Outcome::KEEP;
        }
        Outcome::drop(RECIPE_WITHOUT_BENCH, "settlement object, scrapping or power armor recipe")
    });
    let rebuild: Step = Box::new(move |world, c| match made.get(&c.source).filter(|_| c.source_sig == *b"COBJ") {
        Some((raw, (bench, category), item)) => recipe(world, c, *raw, (Some(*bench), *category), *item),
        None => Outcome::KEEP,
    });
    Some((admit, rebuild))
}
