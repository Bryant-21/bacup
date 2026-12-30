//! COBJ recipe gates FO4 cannot satisfy.
//! - `strip_atx_cobj_conditions`: FO76 Atom Store recipes (`ATX_*`) carry HasEntitlement conditions that gate
//!   crafting behind a store purchase; every CTDA goes.
//! - `strip_crafting_recipe_filters`: FO76 tabs every crafting menu by `RecipeFilter` keywords; FO4 files an
//!   armour, weapon, power-armour or settlement-workshop recipe with a category under a tab it never builds.
//!   `FNAM` is removed from recipes at those benches or with no bench, except weapon and armour recipes at
//!   the weapon, armour and power-armour benches (Tales' Craft mode lists those by category) and the recipes
//!   `apply_fo76_workshop_catalog` places at a settlement-workshop bench. A cut power-armour recipe loses it too:
//!   the X-01 ones craft the same pieces as the Enclave recipes.
//! - `strip_dead_workshop_conditions`: FO76 gates buildables on the workbench being a C.A.M.P./Shelter and on
//!   server-set "knows plan" actor values. Only the always-false form `<function>(<dead parameter>) == 1` is
//!   removed, chain by chain, re-stamping the OR bit on survivors.
//!
//! Removing conditions keeps a `CITC` in lockstep with the CTDA rows that follow it.

use conv_core::error::ConversionError;
use std::sync::atomic::{AtomicUsize, Ordering};

use conv_codecs::{Codec, Game};
use conv_codecs::ctda::Ctda;
use rustc_hash::FxHashSet;

use conv_core::engine::{self, RunContext, Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sig};
use conv_core::world::{FormKey, World};

use super::unteachable::is_cut_editor_id;
use super::{FO4_WORKSHOP_WORKBENCHES, SchemaOrder, eid_of, fo4_key, form_key_at};

pub const SWEEP: RuleFactory = RuleFactory { name: "sweep@49", build };

const ATX: &str = "strip_atx_cobj_conditions";
const FILTERS: &str = "strip_crafting_recipe_filters";
const DEAD: &str = "strip_dead_workshop_conditions";

const COBJ: Sig = *b"COBJ";
const CTDA: Sig = *b"CTDA";
const FNAM: Sig = *b"FNAM";

const FO4_POWER_ARMOR_WORKBENCH: u32 = 0x16_FF00;
const ITEM_CRAFTING_WORKBENCH_EDITOR_IDS: [&str; 2] = ["Workbench_Crafting_Armor", "Workbench_Crafting_Weapon"];
const GEAR_SIGS: [Sig; 2] = [*b"WEAP", *b"ARMO"];

const HAS_KEYWORD_FUNCTION: u32 = 560;
const GET_VALUE_FUNCTION: u32 = 14;
const DEAD_WORKSHOP_KEYWORDS: [u32; 2] = [
    0x05_231A, // CampWorkshopKeyword
    0x5A_F4B2, // Keyword_ShelterWorkshop
];
/// Per-player "has learned / has unlocked" ActorValues only FO76's server sets.
const DEAD_KNOWLEDGE_ACTOR_VALUES: [u32; 10] = [
    0x54_80BA, // W05_MQ_002P_Radical_PlayerLearnedSignRecipe
    0x54_31B7, // PETS_PlayerKnowsPlantRecipes
    0x54_31B8, // PETS_PlayerKnowsMeatRecipes
    0x58_56B4, // COMP_AV_CampObjectAvailable_Beggar
    0x58_56C4, // COMP_AV_CampObjectAvailable_Hunter
    0x58_56C5, // COMP_AV_CampObjectAvailable_Scavenger
    0x58_56C6, // COMP_AV_CampObjectAvailable_Wanderer
    0x56_9CC0, // COMP_AV_CampObjectAvailable_Beckett
    0x56_8E4A, // COMP_AV_CampObjectAvailable_RaiderPunk
    0x54_EB68, // COMP_AV_CampObjectAvailable_Astronaut
];
const CTDA_OR_FLAG: u8 = 0x01;
const CTDA_OPERATOR_EQUAL: u8 = 0;

fn build(ctx: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !crate::family::targets_fo4(ctx) {
        return Ok(None);
    }
    Ok(Some(Box::new(CobjConditions {
        filters: ctx.target_game == "fo4",
        catalogued: super::catalog::catalogued_recipes(ctx),
        order: SchemaOrder::new(ctx.target_game)?,
    })))
}

struct CobjConditions {
    filters: bool,
    catalogued: FxHashSet<u32>,
    order: SchemaOrder,
}

struct FilterIndex {
    benches: FxHashSet<FormKey>,
    gear_benches: FxHashSet<FormKey>,
    power_armor_bench: Option<FormKey>,
    workshop_benches: FxHashSet<FormKey>,
    gear: FxHashSet<FormKey>,
}

impl RuleSet for CobjConditions {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let index = self.filters.then(|| filter_index(world, &mut report));
        let counts = [ATX, FILTERS, DEAD].map(|_| AtomicUsize::new(0));
        engine::per_record(world, &[COBJ], |world, mut rec| {
            let hits = [
                eid_of(&rec).is_some_and(|eid| eid.starts_with(b"ATX_")) && strip_all_conditions(&mut rec),
                index.as_ref().is_some_and(|index| strip_recipe_filters(world, &mut rec, index, &self.catalogued)),
                strip_dead_conditions(&mut rec),
            ];
            for (count, hit) in counts.iter().zip(hits) {
                count.fetch_add(usize::from(hit), Ordering::Relaxed);
            }
            if !hits.contains(&true) {
                return None;
            }
            self.order.reencode(&mut rec);
            Some(rec)
        });
        for (rule, count) in [ATX, FILTERS, DEAD].into_iter().zip(counts) {
            report.changed(rule, count.into_inner());
        }
        report
    }
}

fn strip_all_conditions(rec: &mut Rec) -> bool {
    if !rec.remove_all(&CTDA) {
        return false;
    }
    sync_condition_count(rec);
    true
}

fn filter_index(world: &World, report: &mut Report) -> FilterIndex {
    let gear_benches: FxHashSet<FormKey> = world
        .target_form_ids(b"KYWD")
        .into_iter()
        .filter(|&raw| {
            world.target_record(raw).and_then(|rec| eid_of(&rec).map(<[u8]>::to_vec)).is_some_and(|eid| {
                ITEM_CRAFTING_WORKBENCH_EDITOR_IDS.iter().any(|name| name.as_bytes().eq_ignore_ascii_case(&eid))
            })
        })
        .map(|raw| world.target_key(raw))
        .collect();
    let power_armor_bench = fo4_key(world, FO4_POWER_ARMOR_WORKBENCH);
    let mut benches = gear_benches.clone();
    benches.extend(power_armor_bench);
    let workshop_benches: FxHashSet<FormKey> =
        FO4_WORKSHOP_WORKBENCHES.iter().filter_map(|&local| fo4_key(world, local)).collect();
    benches.extend(workshop_benches.iter().copied());
    let expected = ITEM_CRAFTING_WORKBENCH_EDITOR_IDS.len() + 1 + FO4_WORKSHOP_WORKBENCHES.len();
    if benches.len() < expected {
        report.warn(
            FILTERS,
            format!("strip_crafting_recipe_filters:resolved {} of {expected} item-crafting workbench keywords", benches.len()),
        );
    }

    let mut gear = FxHashSet::default();
    for sig in &GEAR_SIGS {
        gear.extend(world.target_form_ids(sig).into_iter().map(|raw| world.target_key(raw)));
        for master in &world.masters {
            gear.extend(master.form_ids(sig).iter().filter_map(|&raw| super::master_key(world, master, raw)));
        }
    }
    FilterIndex { benches, gear_benches, power_armor_bench, workshop_benches, gear }
}

fn strip_recipe_filters(world: &World, rec: &mut Rec, index: &FilterIndex, catalogued: &FxHashSet<u32>) -> bool {
    if !rec.has(&FNAM) {
        return false;
    }
    let bench = form_key_at(world, rec, b"BNAM");
    let item_crafting = bench.is_none_or(|bench| index.benches.contains(&bench));
    let lists_gear = bench.is_some_and(|bench| index.gear_benches.contains(&bench))
        || bench.is_some() && bench == index.power_armor_bench && !eid_of(rec).is_some_and(is_cut_editor_id);
    let crafts_gear = lists_gear
        && form_key_at(world, rec, b"CNAM").is_some_and(|created| index.gear.contains(&created));
    let menu_placed = bench.is_some_and(|bench| index.workshop_benches.contains(&bench)) && is_catalogued(rec, catalogued);
    if !item_crafting || crafts_gear || menu_placed {
        return false;
    }
    rec.remove_all(&FNAM)
}

fn is_catalogued(rec: &Rec, catalogued: &FxHashSet<u32>) -> bool {
    catalogued.contains(&(rec.form_id & 0x00FF_FFFF))
        || eid_of(rec).is_some_and(|eid| eid.starts_with(super::catalog::VARIANT_RECIPE_EDITOR_ID_PREFIX.as_bytes()))
}

fn is_always_false(data: &[u8]) -> bool {
    let Some(ctda) = Ctda::parse(data, Game::Fo4) else { return false };
    if ctda.operator() != CTDA_OPERATOR_EQUAL || ctda.comparison_f32() != 1.0 || ctda.unused2 != [0, 0] {
        return false;
    }
    // Parameter #1 still carries the source plugin's master index in its high byte; none of these
    // object ids exist in Fallout4.esm, so a low-24 match cannot collide with a target record.
    let parameter_one = ctda.param1 & 0x00FF_FFFF;
    match u32::from(ctda.function) {
        HAS_KEYWORD_FUNCTION => DEAD_WORKSHOP_KEYWORDS.contains(&parameter_one),
        GET_VALUE_FUNCTION => DEAD_KNOWLEDGE_ACTOR_VALUES.contains(&parameter_one),
        _ => false,
    }
}

fn strip_dead_conditions(rec: &mut Rec) -> bool {
    let mut chains: Vec<Vec<usize>> = Vec::new();
    let mut chain = Vec::new();
    for (index, sub) in rec.subs.iter().enumerate() {
        if sub.sig != CTDA {
            continue;
        }
        chain.push(index);
        if sub.data.len() < 16 || sub.data[0] & CTDA_OR_FLAG == 0 {
            chains.push(std::mem::take(&mut chain));
        }
    }
    if !chain.is_empty() {
        chains.push(chain);
    }

    let mut doomed = FxHashSet::default();
    let mut restamp = Vec::new();
    for chain in &chains {
        let survivors: Vec<usize> = chain.iter().copied().filter(|&i| !is_always_false(&rec.subs[i].data)).collect();
        if survivors.len() == chain.len() {
            continue;
        }
        doomed.extend(chain.iter().copied().filter(|i| !survivors.contains(i)));
        for (position, &index) in survivors.iter().enumerate() {
            restamp.push((index, position + 1 < survivors.len()));
        }
    }
    if doomed.is_empty() {
        return false;
    }
    for (index, continues) in restamp {
        let byte = &mut rec.subs[index].data[0];
        if continues {
            *byte |= CTDA_OR_FLAG;
        } else {
            *byte &= !CTDA_OR_FLAG;
        }
    }
    let mut index = 0;
    rec.subs.retain(|_| {
        let keep = !doomed.contains(&index);
        index += 1;
        keep
    });
    sync_condition_count(rec);
    true
}

pub(crate) fn sync_condition_count(rec: &mut Rec) {
    for i in 0..rec.subs.len() {
        if rec.subs[i].sig != *b"CITC" {
            continue;
        }
        let count = rec.subs[i + 1..]
            .iter()
            .take_while(|s| matches!(&s.sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2"))
            .filter(|s| matches!(&s.sig, b"CTDA" | b"CTDT"))
            .count() as u32;
        let data = &mut rec.subs[i].data;
        if data.len() >= 4 {
            data[..4].copy_from_slice(&count.to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    fn ctda(function: u32, parameter_one: u32, value: f32, or_next: bool) -> Sub {
        let mut data = vec![0u8; 32];
        data[0] = u8::from(or_next);
        data[4..8].copy_from_slice(&value.to_bits().to_le_bytes());
        data[8..12].copy_from_slice(&function.to_le_bytes());
        data[12..16].copy_from_slice(&parameter_one.to_le_bytes());
        Sub { sig: CTDA, data }
    }

    fn rec(subs: Vec<Sub>) -> Rec {
        Rec { sig: COBJ, form_id: 0x0100_0800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn dead_gate_goes_and_or_chain_is_restamped() {
        let live = ctda(HAS_KEYWORD_FUNCTION, 0x1234, 1.0, true);
        let mut record = rec(vec![
            Sub { sig: *b"CITC", data: 3u32.to_le_bytes().to_vec() },
            ctda(HAS_KEYWORD_FUNCTION, 0x0805_231A, 1.0, true),
            ctda(HAS_KEYWORD_FUNCTION, 0x1234, 1.0, true),
            ctda(GET_VALUE_FUNCTION, 0x99, 1.0, false),
        ]);
        assert!(strip_dead_conditions(&mut record));
        assert_eq!(record.subs.len(), 3);
        assert_eq!(record.subs[0].data, 2u32.to_le_bytes());
        assert_eq!(record.subs[1].data, live.data);
        assert!(!strip_dead_conditions(&mut record));
    }

    #[test]
    fn power_armor_pieces_keep_their_category_and_cut_pieces_and_mods_lose_it() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        let recipe = |id: u32, eid: &str, created: u32| {
            rec(b"COBJ", id, vec![
                sub(b"EDID", format!("{eid}\0").into_bytes()),
                sub(b"BNAM", FO4_POWER_ARMOR_WORKBENCH.to_le_bytes()),
                sub(b"FNAM", 0x0100_0900u32.to_le_bytes()),
                sub(b"CNAM", created.to_le_bytes()),
            ])
        };
        let target = plugin("Out.esm", &["Fallout4.esm"], &[
            rec(b"ARMO", 0x0100_0800, vec![sub(b"EDID", *b"Armor_Power_T45_ArmLeft\0")]),
            rec(b"OMOD", 0x0100_0801, vec![sub(b"EDID", *b"mod_T45_ArmLeft\0")]),
            recipe(0x0100_0810, "co_PowerArmor_T45_ArmLeft", 0x0100_0800),
            recipe(0x0100_0811, "CUT_co_PowerArmor_X01_ArmLeft_DUPLICATE", 0x0100_0800),
            recipe(0x0100_0812, "co_mod_PowerArmor_T45_ArmLeft", 0x0100_0801),
        ]);
        let world = World::new(target, vec![], None);
        let index = filter_index(&world, &mut Report::default());
        let keeps = |id: u32| !strip_recipe_filters(&world, &mut world.target_record(id).unwrap(), &index, &FxHashSet::default());
        assert!(keeps(0x0100_0810));
        assert!(!keeps(0x0100_0811));
        assert!(!keeps(0x0100_0812));
    }

    #[test]
    fn catalogue_recipes_and_their_variants_are_recognised() {
        let edid = |eid: &str| Sub { sig: *b"EDID", data: format!("{eid}\0").into_bytes() };
        let catalogued: FxHashSet<u32> = [0x00_0800].into_iter().collect();
        assert!(is_catalogued(&rec(vec![edid("workshop_co_Container_Cooler")]), &catalogued));
        let mut variant = rec(vec![edid("B21_FO76Workshop_019354_0A0B0C_001")]);
        variant.form_id = 0x01B0_4727;
        assert!(is_catalogued(&variant, &catalogued));
        let mut other = rec(vec![edid("workshop_co_Tables_OfficeDesk01")]);
        other.form_id = 0x0101_9364;
        assert!(!is_catalogued(&other, &catalogued));
    }
}
