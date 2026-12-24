//! Repairs SCEN action sound references whose master byte was never remapped from the FO76 source space to
//! the output plugin: `HTID` "Play Sound" (-> SNDR) and `DMAX` "Sound Output Model" (-> SOPM). SCEN
//! re-emission lets action-scope sound ids escape the mapper, so the `00` prefix stays and the reference
//! dangles into `Fallout4.esm`. Both slots are dual-spec in FO4 (`HTID` is also the Player Headtracking
//! actor-id array, `DMAX` also a headtracking angle float), so a value is repaired only when it addresses a
//! loaded master, does not resolve there, and its object id names an output record of the expected type.

use conv_core::error::ConversionError;
use rustc_hash::FxHashSet;

use conv_core::engine::{Report, RuleFactory, RuleSet, per_record};
use conv_core::plugin::Plugin;
use conv_core::world::World;

use super::{OBJECT_ID, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "repair_scen_htid_sound_refs", build };

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::family::targets_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let objids = |sig: &[u8; 4]| -> FxHashSet<u32> { world.target.form_ids(sig).iter().map(|id| id & OBJECT_ID).collect() };
        let resolver = Resolver { sndr: objids(b"SNDR"), sopm: objids(b"SOPM"), output: world.target.own_index() };
        let mut report = Report::default();
        if resolver.sndr.is_empty() && resolver.sopm.is_empty() {
            return report;
        }
        let changed = per_record(world, &[*b"SCEN"], |world, mut rec| {
            let mut changed = false;
            let (mut saw_topic, mut saw_looping_max) = (false, false);
            for sub in &mut rec.subs {
                match &sub.sig {
                    b"ANAM" => (saw_topic, saw_looping_max) = (false, false),
                    b"DATA" => saw_topic = true,
                    b"DMAX" => {
                        saw_looping_max = true;
                        changed |= resolver.patch(&mut sub.data, |raw| resolver.repair(world, raw, &resolver.sopm, false));
                    }
                    b"HTID" if saw_topic && !saw_looping_max => {
                        changed |= resolver.patch(&mut sub.data, |raw| resolver.repair(world, raw, &resolver.sndr, true));
                    }
                    _ => {}
                }
            }
            changed.then_some(rec)
        });
        report.changed(FACTORY.name, changed);
        report
    }
}

struct Resolver {
    sndr: FxHashSet<u32>,
    sopm: FxHashSet<u32>,
    output: u32,
}

fn holds_object(plugin: &Plugin, object_id: u32) -> bool {
    (0..=plugin.own_index()).any(|index| plugin.contains((index << 24) | object_id))
}

impl Resolver {
    fn patch(&self, data: &mut [u8], repair: impl Fn(u32) -> Option<u32>) -> bool {
        let Some(new) = (data.len() == 4).then(|| u32_at(data, 0)).flatten().and_then(repair) else { return false };
        data.copy_from_slice(&new.to_le_bytes());
        true
    }

    /// The repaired value, or `None` to leave `raw` as it is.
    fn repair(&self, world: &World, raw: u32, gate: &FxHashSet<u32>, null_wrong_type: bool) -> Option<u32> {
        let (index, object_id) = (raw >> 24, raw & OBJECT_ID);
        if object_id == 0 {
            return None;
        }
        if index == self.output {
            return (null_wrong_type && holds_object(&world.target, object_id) && !gate.contains(&object_id)).then_some(0);
        }
        // Past the master table it is not a truncated reference (a float such as 10.0 = 0x41200000).
        if index > self.output || world.masters.get(index as usize).is_some_and(|master| holds_object(master, object_id)) {
            return None;
        }
        gate.contains(&object_id).then_some((self.output << 24) | object_id)
    }
}
