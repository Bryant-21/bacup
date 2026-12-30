//! NPC, creature and face rules.

use conv_core::error::ConversionError;
mod actors;
mod additive_races;
pub(crate) mod creature;
mod creature_races;
mod creature_lvln_chains;
mod creature_npcs;
mod creature_records;
mod creature_weapons;
mod face;
mod leveled_templates;
mod lstrings;
mod movement;
mod npc_curves;
mod npc_encode;
mod npc_outfits;
mod npc_templates;
mod race_layout;
mod support;
mod traits_lvlns;
#[cfg(test)]
pub(crate) mod test_plugin;

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sig};
use conv_core::world::World;
use rayon::prelude::*;

pub const FACTORIES: &[RuleFactory] = &[
    npc_outfits::MATERIALIZE_LEGACY_OUTFITS,
    actors::STRIP_ORPHAN_RACE_PROPERTIES,
    npc_curves::FLATTEN_NPC_PROPERTY_CURVES,
    additive_races::GENERATE_ADDITIVE_RACES,
    traits_lvlns::FLATTEN_NESTED_TRAITS_LVLNS,
    leveled_templates::MATERIALIZE_LEVELED_TEMPLATE_NPCS,
    npc_templates::MATERIALIZE_INHERITED_OBJECT_TEMPLATES,
    actors::CLEAR_PROTECTED,
    actors::CALM_PREY,
    actors::SCRIPT_MANNEQUINS,
    face::INJECT_HEAD_PARTS,
    face::STRIP_FACE_MORPHS,
    creature_npcs::FIX_NPC_RECORDS,
    creature_lvln_chains::NORMALIZE_LVLN_CHAINS,
    creature_weapons::FIX_WEAPONS_AND_RECORDS,
    creature_races::FIX_RACE_RECORDS,
    movement::RETARGET_MOLEMINER_SPEEDS,
    movement::NORMALIZE_MOVEMENT_TYPE_NAMES,
    creature_records::AUGMENT_FACTIONS,
    creature_records::NULLIFY_DEATH_ITEMS,
    creature_records::BIND_SCRIPTS,
    creature_records::STRIP_SUBGRAPH_ADDITIVE_RACE,
    creature_records::FIRE_SECONDS,
    creature_records::CLEANUP_BODYPART_DATA,
    actors::CLEAR_ORPHANED_TEMPLATE_FLAGS,
    actors::CRATER_RAIDERS_KEEP_THEIR_FACTION,
];

pub(crate) const NPC_: [u8; 4] = *b"NPC_";
pub(crate) const RACE: [u8; 4] = *b"RACE";
pub(crate) const LVLN: [u8; 4] = *b"LVLN";

pub(crate) fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

pub(crate) fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub(crate) type BuildCtx<'a> = RunContext<'a>;

#[derive(Default)]
pub(crate) struct Outcome {
    pub report: Report,
    pub moved: Vec<u32>,
}

pub(crate) trait Rules: Send + Sync {
    fn needs_mapper(&self) -> bool { true }

    fn run(&self, world: &mut World<'_>) -> Outcome;
}

struct Moves(Box<dyn Rules>);

impl RuleSet for Moves {
    fn needs_mapper(&self) -> bool { self.0.needs_mapper() }

    fn run(&self, world: &mut World<'_>) -> Report {
        let Outcome { report, moved } = self.0.run(world);
        for id in moved {
            if let Some(rec) = world.target_record(id).filter(|rec| world.target.read(id).as_ref() != Some(rec)) {
                world.move_to_end(rec);
            }
        }
        report
    }
}

pub(crate) fn rule_set(built: Result<Option<Box<dyn Rules>>, ConversionError>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(built?.map(|rules| Box::new(Moves(rules)) as Box<dyn RuleSet>))
}

pub(crate) fn per_record<F>(world: &mut World<'_>, sigs: &[Sig], rule: F) -> Vec<u32>
where
    F: Fn(&World<'_>, Rec) -> Option<Rec> + Sync,
{
    let frozen = &*world;
    let ids: Vec<u32> = sigs.iter().flat_map(|sig| frozen.target_form_ids(sig)).collect();
    let changed: Vec<Rec> =
        ids.par_iter().filter_map(|&raw| frozen.target_record(raw)).filter_map(|rec| rule(frozen, rec)).collect();
    let ids = changed.iter().map(|r| r.form_id).collect();
    world.commit(changed);
    ids
}
