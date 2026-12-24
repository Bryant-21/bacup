//! Drops or pre-remaps non-vanilla RACE records on weapon/armor conversion roots (not NPC_/LVLN, not
//! whole-plugin). RACEs with no FO4 vanilla equivalent (ScorchedRace, ZetanInvaderRace) are removed, since
//! they can't become additive children of a vanilla race. RACEs with one (HumanRace, PowerArmorRace,
//! HumanRaceSubGraphData) stay for downstream subgraph reads, with their mapping pre-seeded to the vanilla
//! FormKey.

use conv_core::error::ConversionError;
use conv_core::world::World;

use super::{Ctx, Tally, editor_id, records_of_sig};

pub fn applies(ctx: &Ctx) -> bool {
    !ctx.whole_plugin && ctx.root_sig.is_some_and(|sig| !matches!(&sig, b"NPC_" | b"LVLN"))
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    if !applies(ctx) {
        return Ok(report);
    }
    let mut dropped = Vec::new();
    let mut remapped = Vec::new();
    for record in records_of_sig(world, b"RACE") {
        let eid = editor_id(&record).unwrap_or_default();
        if eid.is_empty() {
            continue;
        }
        match world.find_vanilla(&eid, *b"RACE") {
            None => {
                if !report.deletes.contains(&record.form_id) {
                    report.deletes.push(record.form_id);
                    report.dropped += 1;
                    dropped.push(eid);
                }
            }
            Some(vanilla) => {
                let source = world.target_key(record.form_id);
                world.add_mapping(source, vanilla);
                remapped.push(eid);
            }
        }
    }
    if !dropped.is_empty() {
        dropped.sort();
        report.warnings.push(format!("Dropped {} non-vanilla Race(s) on weapon root: {:?}", dropped.len(), dropped));
    }
    if !remapped.is_empty() {
        remapped.sort();
        report.warnings.push(format!("Pre-remapped {} vanilla Race(s) on weapon root: {:?}", remapped.len(), remapped));
    }
    Ok(report)
}
