//! Drops `FTYP` (Forced Loc Ref Type) from the base records a QUST alias creates references from (`ALCO`).
//! `TESQuest::StartUp` checks `HasLocationRefType()` on each unloaded alias-filled reference and, when the
//! base carries `FTYP`, dereferences the reference's location with no null check. A reference an alias
//! creates in an unloaded cell has no location, so the quest start crashes (`Fallout4.exe+066E2CD`).

use conv_core::error::ConversionError;
use std::collections::BTreeSet;

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::world::World;

use super::{OBJECT_ID, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "strip_alias_created_base_loc_ref_types", build };

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::family::targets_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let own = world.target.own_index();
        let mut bases = BTreeSet::new();
        for quest in world.target_form_ids(b"QUST") {
            let Some(rec) = world.target_record(quest) else { continue };
            for sub in rec.subs.iter().filter(|s| s.sig == *b"ALCO" && s.data.len() >= 4) {
                let raw = u32_at(&sub.data, 0);
                if raw >> 24 >= own {
                    bases.insert(raw & OBJECT_ID);
                }
            }
        }
        let mut changed = Vec::new();
        for local in bases {
            if let Some(mut rec) = world.target_record((own << 24) | local)
                && rec.remove_all(b"FTYP")
            {
                changed.push(rec);
            }
        }
        let mut report = Report::default();
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}
