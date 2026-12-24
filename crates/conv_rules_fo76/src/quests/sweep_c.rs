//! Fused sweep `sweep-C@20-22`: per record, in this order on the same record state, the VMAD null-dangling
//! and quest-condition-param visitors. Every index is built from the record state before the sweep. Then one
//! separate step, `strip_fo76_perk_vmad_trailing`.

use conv_core::error::ConversionError;
use conv_codecs::vmad::{Fragments, Tail};
use rayon::prelude::*;
use rustc_hash::FxHashSet;

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sig};
use conv_core::world::World;

use super::common::{INFO_OPTIONAL_FORMIDS, drop_null_formids};
use super::quest_conditions::{QuestConditions, encoded_ids};
use super::vmad_refs::{TOUCHED, VmadResolver, edit_vmad};
use super::u32_at;

pub const FACTORY: RuleFactory = RuleFactory { name: "sweep-C@20-22", build };
pub const ALLA_KEYWORDS: RuleFactory = RuleFactory { name: ALLA_KEYWORDS_NAME, build: build_alla };

const VMAD_REFS: &str = "null_dangling_vmad_refs";
const QUEST_CONDITIONS: &str = "strip_invalid_quest_condition_params";
const ALLA_KEYWORDS_NAME: &str = "null_invalid_qust_alla_keywords";
const PERK_TRAILING: &str = "strip_fo76_perk_vmad_trailing";

const CONDITION_CARRIERS: &[Sig] = &[
    *b"ACHR", *b"ACTI", *b"ALCH", *b"ARMO", *b"BOOK", *b"CAMS", *b"CLFM", *b"COBJ", *b"CONT", *b"CPTH", *b"DOOR", *b"ENCH",
    *b"FACT", *b"FLOR", *b"FURN", *b"HDPT", *b"IDLE", *b"INFO", *b"INGR", *b"KEYM", *b"LIGH", *b"LSCR", *b"MESG", *b"MGEF",
    *b"MISC", *b"MSTT", *b"MUST", *b"NOTE", *b"NPC_", *b"PACK", *b"PARW", *b"PBAR", *b"PBEA", *b"PCON", *b"PERK", *b"PFLA",
    *b"PGRE", *b"PHZD", *b"PMIS", *b"QUST", *b"RACE", *b"REFR", *b"SCEN", *b"SMBN", *b"SMEN", *b"SMQN", *b"SNDR", *b"SPEL",
    *b"STAT", *b"TACT", *b"TERM", *b"TREE", *b"WEAP",
];

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let rules = Rules { defer_null: run.defer_placed_child_ref_class, fo76: run.is_pair("fo76", "fo4"), starfield: run.is_pair("starfield", "fo4") };
    Ok(crate::family::targets_fo4(run).then(|| Box::new(rules) as Box<dyn RuleSet>))
}

fn build_alla(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::family::targets_fo4(run).then(|| Box::new(AllaKeywords) as Box<dyn RuleSet>))
}

struct Rules {
    /// Pre-copy pass of a run whose interior cells and placed children arrive post-copy: VMAD objects that
    /// resolve nowhere are left for `repair_dangling_vmad_refs`.
    defer_null: bool,
    fo76: bool,
    /// Starfield -> FO4: an output-addressed engine ActorValue is Starfield-only, so it nulls instead of
    /// taking FO4's value at that slot (the mapper already sent the shared ones to Fallout4.esm).
    starfield: bool,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let frozen = &*world;
        let mut vmad = VmadResolver::new(frozen, self.defer_null, self.fo76);
        vmad.repoint_output_actor_values = !self.starfield;
        let vmad_on = frozen.target.own_object_ids().next().is_some();
        let quests = self.fo76.then(|| QuestConditions::build(frozen, true)).filter(QuestConditions::can_classify);

        let ids: Vec<u32> = CONDITION_CARRIERS.iter().flat_map(|sig| frozen.target_form_ids(sig)).collect();
        let results: Vec<(Rec, [bool; 2])> = ids
            .par_iter()
            .filter_map(|&raw| {
                let mut rec = frozen.target_record(raw)?;
                let by = [
                    vmad_on && TOUCHED.contains(&rec.sig) && vmad.fix_record(&mut rec),
                    quests.as_ref().is_some_and(|quests| quests.scrub(frozen, &mut rec)),
                ];
                if !by.contains(&true) {
                    return None;
                }
                if rec.sig == *b"INFO" {
                    drop_null_formids(&mut rec, INFO_OPTIONAL_FORMIDS);
                }
                Some((rec, by))
            })
            .collect();
        for (i, name) in [VMAD_REFS, QUEST_CONDITIONS].into_iter().enumerate() {
            report.changed(name, results.iter().filter(|(_, by)| by[i]).count());
        }
        world.commit(results.into_iter().map(|(rec, _)| rec).collect());
        if !self.fo76 {
            return report;
        }

        let stripped: Vec<Rec> = world
            .target_form_ids(b"PERK")
            .par_iter()
            .filter_map(|&raw| {
                let mut rec = world.target_record(raw)?;
                strip_perk_trailing(&mut rec).then_some(rec)
            })
            .collect();
        report.changed(PERK_TRAILING, stripped.len());
        world.commit(stripped);
        report
    }
}

struct AllaKeywords;

impl RuleSet for AllaKeywords {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let frozen = &*world;
        let keywords: FxHashSet<u32> = encoded_ids(frozen, b"KYWD").into_iter().collect();
        if keywords.is_empty() {
            return report;
        }
        let changed: Vec<Rec> = frozen
            .target_form_ids(b"QUST")
            .par_iter()
            .filter_map(|&raw| {
                let mut rec = frozen.target_record(raw)?;
                null_invalid_alla_keywords(&mut rec, &keywords).then_some(rec)
            })
            .collect();
        report.changed(ALLA_KEYWORDS_NAME, changed.len());
        world.commit(changed);
        report
    }
}

/// Zeroes ALLA (linked alias) keywords that are not a KYWD in the output or its masters: a dropped FO76
/// self-keyword such as `RELinkPatrol` (`SeventySix.esm:0002FD66`) would address a `Fallout4.esm` REFR under
/// FO4 master order. The alias index is left to the QUST alias normalisation.
fn null_invalid_alla_keywords(rec: &mut Rec, valid: &FxHashSet<u32>) -> bool {
    let mut changed = false;
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"ALLA") {
        for row in sub.data.chunks_exact_mut(8) {
            let keyword = u32_at(row, 0);
            if keyword != 0 && !valid.contains(&keyword) {
                row[..4].fill(0);
                changed = true;
            }
        }
    }
    changed
}

/// Drops the u16 every FO76 PERK fragment block ends with (`PerkFragments::trailing`); FO4's PERK VMAD layout
/// has nothing after the fragment rows.
fn strip_perk_trailing(rec: &mut Rec) -> bool {
    let mut changed = false;
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"VMAD") {
        changed |= edit_vmad(&mut sub.data, *b"PERK", |vmad| match &mut vmad.tail {
            Tail::Fragments(Fragments::PerkTerm(block)) if !block.trailing.is_empty() => {
                block.trailing.clear();
                true
            }
            _ => false,
        });
    }
    changed
}
