//! FO4 armor OMODs as Starfield ones, with the attach points and object templates of the ARMOs that take them and the
//! recipes that make them at the spacesuit workbench. FO4 armor keeps its own attach-point keywords, so its mods fit no
//! Starfield suit. The OMODs that are a power armor piece's mesh become its ARMA in [`super::npc`].

use std::sync::Arc;

use conv_core::plugin::Rec;
use conv_rules_fo76::omod_weapons::omod_data;
use conv_rules_fo76::translate::fields::{take, Entry};
use conv_translate::driver::Cand;
use conv_translate::site::FormKey;
use conv_translate::world::{Decision, Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::crafting::{self, SF_ARMOR_BENCH};
use super::weapon::{attach_points, finish, keyword_name, missing, naming_rules, object_templates, source_keyword, template, u32_at, u32s, with_mod_rules};
use super::{omod, power_armor};

pub const PROPERTIES_DROPPED: &str = "fo4_armor_omod_properties_dropped";
/// `mod_Armor_Spacesuit_Slot04_CarryWeight`.
const SF_ARMOR_OMOD: u32 = 0x3A_83EA;

#[derive(Default)]
pub struct Mods {
    omods: FxHashMap<u32, FormKey>,
    /// Record → its raw id: the OMODs, the ARMOs, and the recipes with the OMOD each makes.
    raw: FxHashMap<FormKey, u32>,
    recipes: FxHashMap<FormKey, FormKey>,
}

/// Starfield / FO4 scale of an armor piece's (rating, value, weight).
fn stats(power: bool) -> [f32; 3] {
    let set = if power { power_armor::FO4_PA_SET } else { power_armor::FO4_ARMOR_SET };
    std::array::from_fn(|i| power_armor::SF_SUIT[i] / set[i])
}

impl Mods {
    /// `meshes`: the OMODs that become power armor addons.
    pub fn new(world: &World, meshes: &FxHashSet<FormKey>) -> Arc<Self> {
        let source = &world.source;
        let mut mods = Self::default();
        for &raw in source.form_ids(b"OMOD") {
            let armor = source.read(raw).is_some_and(|r| r.first(b"DATA").and_then(omod_data::form_type) == Some(u32::from_le_bytes(*b"ARMO")));
            if let Some(key) = world.source_key(raw).filter(|k| armor && !meshes.contains(k)) {
                mods.omods.insert(raw, key);
                mods.raw.insert(key, raw);
            }
        }
        for &raw in source.form_ids(b"ARMO") {
            mods.raw.extend(world.source_key(raw).map(|key| (key, raw)));
        }
        for &raw in source.form_ids(b"COBJ") {
            let made = source.read(raw).and_then(|r| u32_at(r.first(b"CNAM")?, 0)).and_then(|m| mods.omods.get(&m).copied());
            if let (Some(key), Some(made)) = (world.source_key(raw), made) {
                mods.recipes.insert(key, made);
                mods.raw.insert(key, raw);
            }
        }
        Arc::new(mods)
    }

    pub fn admits(&self, c: &Cand) -> bool {
        match &c.source_sig {
            b"OMOD" => self.raw.contains_key(&c.source),
            b"COBJ" => self.recipes.contains_key(&c.source),
            _ => false,
        }
    }

    /// `post` for the records [`Self::admits`].
    pub fn rebuild(&self, world: &World, c: &mut Cand) -> Outcome {
        let raw = self.raw[&c.source];
        match self.recipes.get(&c.source) {
            Some(made) => crafting::recipe(world, c, raw, (Some(SF_ARMOR_BENCH.0), SF_ARMOR_BENCH.1), *made),
            None => self.omod(world, c, raw),
        }
    }

    pub fn naming(&self, world: &World, armor: FormKey) -> Option<Entry> {
        naming_rules(world, &world.source.read(*self.raw.get(&armor)?)?)
    }

    fn omod(&self, world: &World, c: &mut Cand, raw: u32) -> Outcome {
        let (Some(tpl), Some(rec)) = (template(world, SF_ARMOR_OMOD), world.source.read(raw)) else { return missing(SF_ARMOR_OMOD) };
        let fo4_data = rec.first(b"DATA").unwrap_or_default();
        let point = keyword_name(&world.source, u32_at(fo4_data, 16).unwrap_or(0));
        let convertible = |raw: u32| self.omods.get(&raw).copied();
        let Some(converted) = with_mod_rules(world, &omod::ARMOR, &convertible, stats(point.starts_with("ap_PowerArmor")), |cx| omod::data(fo4_data, cx)) else {
            return Outcome::drop(super::weapon::OMOD_SKIP, format!("{point}: {}", super::weapon::OMOD_UNREADABLE));
        };
        let fo4 = take(c);
        let mut out: Vec<Entry> = [b"EDID", b"FULL", b"DESC"].iter().filter_map(|s| fo4.iter().find(|e| e.is(s)).cloned()).collect();
        let mut data = Entry::bytes(b"DATA", &converted.bytes);
        data.sites = converted.sites;
        out.push(data);
        let target = rec.first(b"MNAM").and_then(|m| u32_at(m, 0)).and_then(|k| world.source_key(k));
        out.extend(target.map(|k| Entry::fk(b"MNAM", k)));
        if !converted.dropped.is_empty() {
            c.decisions.push(Decision { kind: PROPERTIES_DROPPED, message: format!("{point}: {:?}", converted.dropped) });
        }
        finish(world, c, &tpl, out)
    }

    /// The attach points and object templates of an ARMO, and the `ma_*` keywords its mods look for.
    pub fn slots(&self, world: &World, armor: FormKey, power: bool) -> (Vec<Entry>, Vec<FormKey>) {
        let Some(rec) = self.raw.get(&armor).and_then(|raw| world.source.read(*raw)) else { return Default::default() };
        let convertible = |raw: u32| self.omods.get(&raw).copied();
        let templates = object_templates(world, &omod::ARMOR, &rec, &convertible, stats(power)).0;
        (attach_points(world, &rec).into_iter().chain(templates).collect(), mod_keywords(world, &rec))
    }
}

fn mod_keywords(world: &World, rec: &Rec) -> Vec<FormKey> {
    u32s(rec.first(b"KWDA").unwrap_or_default()).into_iter().filter(|k| keyword_name(&world.source, *k).starts_with("ma_")).filter_map(|k| source_keyword(world, k)).collect()
}
