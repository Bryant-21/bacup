//! Re-anchors IDLE tree parents at the vanilla `Fallout4.esm` actions. FO76 renamed several inherited actions
//! (ActionInitializeGraph, ActionDeathAnimation, ...), so vanilla dedup keeps local AACT copies and IDLE
//! `ANAM` parent/previous refs anchor at them. Branches rooted at a copy are unreachable from the engine's
//! default-object anchors and the actor holds the T-pose (e.g. megasloth).

use conv_core::error::ConversionError;
use rustc_hash::FxHashSet;

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext, per_record};
use conv_core::world::World;

pub const FACTORY: RuleFactory = RuleFactory { name: "remap_idle_anchor_actions", build };

const OBJECT_ID: u32 = 0x00FF_FFFF;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::family::targets_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn needs_mapper(&self) -> bool { false }

    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(fo4_index) = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")) else {
            return report;
        };
        let Some(fo4) = world.masters.get(fo4_index) else { return report };
        let fo4_actions: FxHashSet<u32> = fo4.form_ids(b"AACT").iter().map(|id| id & OBJECT_ID).collect();
        let remappable: FxHashSet<u32> =
            world.target_form_ids(b"AACT").into_iter().map(|id| id & OBJECT_ID).filter(|id| fo4_actions.contains(id)).collect();
        if remappable.is_empty() {
            return report;
        }
        let own = world.target.masters.len() as u32;
        let fo4_index = fo4_index as u32;
        let changed = per_record(world, &[*b"IDLE"], |_, mut rec| {
            let mut changed = false;
            for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"ANAM") {
                for slot in sub.data.chunks_exact_mut(4) {
                    let raw = u32::from_le_bytes(slot.try_into().unwrap());
                    if raw != 0 && raw >> 24 == own && remappable.contains(&(raw & OBJECT_ID)) {
                        slot.copy_from_slice(&((fo4_index << 24) | (raw & OBJECT_ID)).to_le_bytes());
                        changed = true;
                    }
                }
            }
            changed.then_some(rec)
        });
        report.changed(FACTORY.name, changed);
        report
    }
}
