//! NPC_s that stand for one of the animals of the planet they are on. Their template is a `BMMO` creature marker, whose
//! conditions choose among the animals the planet (`PNDT`) lists for the biome. FO4 has no such lookup and would show the
//! stand-in itself, a bare `HumanRace` body.

use conv_core::plugin::{Plugin, Rec, Sig};
use rustc_hash::{FxHashMap, FxHashSet};

use super::actors::template_properties;
use super::conditions::IS_TRUE_FOR_CONDITION_FORM;
use super::placed_picks::{form_field, form_list, IS_IN_INTERIOR};
use super::util::u32_at;
use super::weapons::edid;
use crate::biomes::conditions_pass;

/// `GetIsRace`, `GetInFaction` and `HasKeyword`.
const HAS_TRAIT: [u16; 3] = [69, 71, 560];
const GET_IS_FLOATING: u16 = 906;
const FLIER_FORM: &str = "CCT_IsFlier";

#[derive(Default)]
pub(super) struct Animals {
    /// Stand-in NPC_ -> its `BMMO`.
    markers: FxHashMap<u32, Rec>,
    condition_forms: FxHashMap<u32, Rec>,
    flier_form: u32,
    /// Animal -> its races, factions and keywords.
    traits: FxHashMap<u32, FxHashSet<u32>>,
}

impl Animals {
    pub(super) fn new(source: &Plugin, animals: &[u32]) -> Self {
        let read = |sig: &Sig| source.form_ids(sig).iter().filter_map(move |&raw| Some((raw, source.read(raw)?)));
        let condition_forms: FxHashMap<u32, Rec> = read(b"CNDF").collect();
        Animals {
            markers: read(b"NPC_")
                .filter_map(|(raw, npc)| Some((raw, source.read(form_field(&npc, b"TPLT"))?)))
                .filter(|(_, template)| template.sig == *b"BMMO")
                .collect(),
            flier_form: condition_forms.iter().find(|(_, form)| edid(form) == FLIER_FORM).map_or(0, |(&raw, _)| raw),
            condition_forms,
            traits: animals.iter().map(|&raw| (raw, traits(source, raw))).collect(),
        }
    }

    pub(super) fn is_marker(&self, npc: u32) -> bool {
        self.markers.contains_key(&npc)
    }

    /// The `BMMO` of a stand-in.
    pub(super) fn marker(&self, npc: u32) -> Option<u32> {
        self.markers.get(&npc).map(|marker| marker.form_id)
    }

    /// Those of `animals` the stand-in may be.
    pub(super) fn fitting(&self, npc: u32, animals: Vec<u32>, indoors: bool) -> Vec<u32> {
        let Some(marker) = self.markers.get(&npc) else { return Vec::new() };
        animals.into_iter().filter(|animal| self.traits.get(animal).is_some_and(|traits| self.passes(marker, traits, indoors))).collect()
    }

    fn passes(&self, conditions: &Rec, traits: &FxHashSet<u32>, indoors: bool) -> bool {
        let form = |raw: u32| self.condition_forms.get(&raw).map(|form| self.passes(form, traits, indoors));
        conditions_pass(conditions, |function, parameter| match function {
            IS_TRUE_FOR_CONDITION_FORM => form(parameter),
            GET_IS_FLOATING => form(self.flier_form),
            IS_IN_INTERIOR => Some(indoors),
            _ => HAS_TRAIT.contains(&function).then(|| traits.contains(&parameter)),
        })
    }
}

/// Most animals get their race, factions and keywords from the parts of their object template.
fn traits(source: &Plugin, npc: u32) -> FxHashSet<u32> {
    let Some(rec) = source.read(npc) else { return FxHashSet::default() };
    let factions = rec.subs.iter().filter(|s| s.sig == *b"SNAM" && s.data.len() >= 4).map(|s| u32_at(&s.data, 0));
    let mut traits: FxHashSet<u32> = factions.chain(form_list(&rec, b"KWDA")).chain([form_field(&rec, b"RNAM")]).collect();
    traits.extend(template_properties(source, &rec).iter().filter(|p| p.value1_is_form_id()).map(|p| p.value1));
    let races: Vec<Rec> = traits.iter().filter(|&&raw| source.sig(raw) == Some(*b"RACE")).filter_map(|&raw| source.read(raw)).collect();
    traits.extend(races.iter().flat_map(|race| form_list(race, b"KWDA")));
    traits
}
