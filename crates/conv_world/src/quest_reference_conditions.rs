//! "Repair Placed-Child Refs" sub-pass `repair_final_quest_reference_conditions` (FO76 → FO4): QUST
//! conditions (alias rows, and non-NULL quest-level rows such as Story Manager event gates)
//! `GetDistance` / `GetWithinDistance` whose reference parameter could only be checked once every
//! persistent CELL child exists. A parameter naming a persistent REFR (the output's, in a CELL persistent
//! group, or a master's) stays; one whose object id is an output persistent REFR is rebound to it; any
//! other row is dropped with its `CIS1`/`CIS2` strings and the `CITC` counts follow.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

pub const FACTORY: RuleFactory = RuleFactory { name: "repair_final_quest_reference_conditions", build };

/// GetDistance, GetWithinDistance.
const FUNCTIONS: [u16; 2] = [1, 639];
/// CTDA operator bit "Use Aliases": parameter 1 is an alias index, not a FormID.
const USE_ALIASES: u8 = 0x02;
const PERSISTENT: u32 = 0x400;
const CELL_PERSISTENT: i32 = 8;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

struct Index {
    valid: FxHashSet<u32>,
    output_by_object_id: FxHashMap<u32, u32>,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn needs_repair(ctda: &[u8], index: &Index) -> bool {
    let Some(function) = ctda.get(8..10).map(|b| u16::from_le_bytes([b[0], b[1]])) else { return false };
    FUNCTIONS.contains(&function)
        && ctda[0] & USE_ALIASES == 0
        && !index.valid.contains(&u32_at(ctda, 12).unwrap_or(0))
}

/// The output's persistent REFRs in a CELL persistent group (the innermost of groups 8/9/10 is 8), and
/// every master's persistent REFR, as target FormIDs.
fn index(world: &World<'_>) -> Index {
    let own = world.target.own_index();
    let mut index = Index { valid: FxHashSet::default(), output_by_object_id: FxHashMap::default() };
    if own <= u32::from(u8::MAX) {
        let refs: Vec<u32> = world
            .target_form_ids(b"REFR")
            .into_par_iter()
            .filter(|raw| raw & 0x00FF_FFFF != 0)
            .filter(|raw| {
                world.group_path(*raw).iter().rev().find(|g| matches!(g.kind, 8..=10)).is_some_and(|g| g.kind == CELL_PERSISTENT)
                    && world.target_record(*raw).is_some_and(|r| r.flags & PERSISTENT != 0)
            })
            .collect();
        for raw in refs {
            let encoded = (own << 24) | (raw & 0x00FF_FFFF);
            index.valid.insert(encoded);
            index.output_by_object_id.insert(raw & 0x00FF_FFFF, encoded);
        }
    }
    for master in &world.masters {
        let persistent: Vec<u32> = master
            .form_ids(b"REFR")
            .par_iter()
            .copied()
            .filter(|raw| master.read(*raw).is_some_and(|r| r.flags & PERSISTENT != 0))
            .collect();
        for raw in persistent {
            let local = raw & 0x00FF_FFFF;
            let plugin = master.masters.get((raw >> 24) as usize).unwrap_or(&master.name);
            let load = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case(plugin)).unwrap_or(world.target.masters.len());
            if local != 0 && load <= usize::from(u8::MAX) {
                index.valid.insert(((load as u32) << 24) | local);
            }
        }
    }
    index
}

/// The quest with its alias conditions repaired; `None` when nothing changes.
fn repaired(rec: &Rec, index: &Index) -> Option<Rec> {
    let mut subs = Vec::with_capacity(rec.subs.len());
    let (mut in_alias, mut dropping_strings, mut changed, mut dropped) = (false, false, false, false);
    for sub in &rec.subs {
        match &sub.sig {
            b"ALST" | b"ALLS" | b"ALCS" => (in_alias, dropping_strings) = (true, false),
            b"ALED" => (in_alias, dropping_strings) = (false, false),
            _ => {}
        }
        if matches!(&sub.sig, b"CTDA" | b"CTDT") {
            dropping_strings = false;
            // Outside aliases a NULL reference is source-authored (objective targets), not a lost ref.
            if (in_alias || u32_at(&sub.data, 12).unwrap_or(0) != 0) && needs_repair(&sub.data, index) {
                let object_id = u32_at(&sub.data, 12).unwrap_or(0) & 0x00FF_FFFF;
                changed = true;
                match index.output_by_object_id.get(&object_id) {
                    Some(output) => {
                        let mut data = sub.data.clone();
                        data[12..16].copy_from_slice(&output.to_le_bytes());
                        subs.push(Sub { sig: sub.sig, data });
                    }
                    None => (dropping_strings, dropped) = (true, true),
                }
                continue;
            }
        } else if matches!(&sub.sig, b"CIS1" | b"CIS2") {
            if dropping_strings {
                continue;
            }
        } else {
            dropping_strings = false;
        }
        subs.push(sub.clone());
    }
    if !changed {
        return None;
    }
    if dropped {
        for i in 0..subs.len() {
            if subs[i].sig != *b"CITC" || subs[i].data.len() != 4 {
                continue;
            }
            let count = subs[i + 1..]
                .iter()
                .take_while(|s| matches!(&s.sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2"))
                .filter(|s| matches!(&s.sig, b"CTDA" | b"CTDT"))
                .count() as u32;
            subs[i].data = count.to_le_bytes().to_vec();
        }
    }
    Some(Rec { subs, ..rec.clone() })
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FACTORY.name;
        let mut report = Report::default();
        let index = index(world);
        let changed: Vec<Rec> = world
            .target_form_ids(b"QUST")
            .into_iter()
            .filter_map(|raw| repaired(&world.target_record(raw)?, &index))
            .collect();
        let mut encoded = Vec::with_capacity(changed.len());
        for rec in changed {
            match world.encode_target_record(rec) {
                Ok(rec) => encoded.push(rec),
                Err(e) => {
                    report.fail(name, e.to_string());
                    return report;
                }
            }
        }
        report.changed(name, encoded.len());
        world.commit(encoded);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctda(flags: u8, function: u16, param: u32) -> Sub {
        let mut data = vec![0u8; 32];
        data[0] = flags;
        data[8..10].copy_from_slice(&function.to_le_bytes());
        data[12..16].copy_from_slice(&param.to_le_bytes());
        Sub { sig: *b"CTDA", data }
    }

    #[test]
    fn rebinds_or_drops_unproven_reference_rows() {
        let sub = |sig: &[u8; 4], data: &[u8]| Sub { sig: *sig, data: data.to_vec() };
        let index = Index { valid: FxHashSet::from_iter([0x0800_0005]), output_by_object_id: FxHashMap::from_iter([(0x10, 0x0800_0010)]) };
        let rec = Rec {
            sig: *b"QUST",
            form_id: 1,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![
                ctda(0x04, 1, 0x0000_0010),
                ctda(0, 1, 0),
                sub(b"ALST", &[0; 4]),
                sub(b"CITC", &3u32.to_le_bytes()),
                ctda(0, 1, 0x0000_0010),
                ctda(0, 639, 0x0000_0099),
                sub(b"CIS1", b"x\0"),
                ctda(USE_ALIASES, 1, 0x0A),
                ctda(0, 1, 0x0800_0005),
                sub(b"ALED", &[]),
            ],
        };
        let out = repaired(&rec, &index).unwrap();
        let sigs: Vec<&[u8; 4]> = out.subs.iter().map(|s| &s.sig).collect();
        assert_eq!(sigs, [b"CTDA", b"CTDA", b"ALST", b"CITC", b"CTDA", b"CTDA", b"CTDA", b"ALED"]);
        assert_eq!(u32_at(&out.subs[0].data, 12), Some(0x0800_0010));
        assert_eq!(u32_at(&out.subs[1].data, 12), Some(0));
        assert_eq!(u32_at(&out.subs[4].data, 12), Some(0x0800_0010));
        assert_eq!(out.subs[3].data, 3u32.to_le_bytes());
    }
}
