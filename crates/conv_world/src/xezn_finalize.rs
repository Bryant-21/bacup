//! "Repair Placed-Child Refs" sub-pass `finalize_placed_xezn_targets` (FO76 → FO4): the last word on placed
//! `XEZN`. Later copy and repair paths can leave FO76-style `XEZN`s naming an `LCTN`; with the output
//! complete, each placed `XEZN` whose object id is a location with an `ECZN` (by `ECZN.DATA.Location`)
//! points at that zone, one naming a known `ECZN` (the output's or a master's) stays, and any other is removed.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sig};
use conv_core::schema::Schema;
use conv_core::world::{FormKey, World};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

pub const FACTORY: RuleFactory = RuleFactory { name: "finalize_placed_xezn_targets", build };

const OBJECT_ID: u32 = 0x00FF_FFFF;
const PLACED: [Sig; 5] = [*b"REFR", *b"ACHR", *b"PGRE", *b"PHZD", *b"PGRD"];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !crate::fo76_to_fo4(run) {
        return Ok(None);
    }
    Ok(Some(Box::new(Rules { schema: Schema::for_game(run.target_game)? })))
}

struct Rules {
    schema: Schema,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

struct Zones {
    /// Location object id → the first target `ECZN` naming it.
    by_location: FxHashMap<u32, FormKey>,
    /// Object ids of the target's `ECZN` records.
    output: FxHashSet<u32>,
    /// Per master plugin id: object ids of its `ECZN` records.
    masters: FxHashMap<u32, FxHashSet<u32>>,
}

impl Zones {
    fn read(world: &World<'_>) -> Self {
        let mut zones = Zones { by_location: FxHashMap::default(), output: FxHashSet::default(), masters: FxHashMap::default() };
        for raw in world.target_form_ids(b"ECZN") {
            zones.output.insert(raw & OBJECT_ID);
            let location = world.target_record(raw).and_then(|r| u32_at(r.first(b"DATA")?, 4)).map(|v| v & OBJECT_ID);
            if let Some(location) = location.filter(|l| *l != 0) {
                zones.by_location.entry(location).or_insert(world.target_key(raw));
            }
        }
        for master in &world.masters {
            let ids: FxHashSet<u32> = master.form_ids(b"ECZN").iter().map(|raw| raw & OBJECT_ID).collect();
            if let (false, Some(plugin)) = (ids.is_empty(), world.plugin_id(&master.name)) {
                zones.masters.insert(plugin, ids);
            }
        }
        zones
    }

    /// The `XEZN` value this ref should carry: `Some(Some(zone))` to repoint, `Some(None)` to remove,
    /// `None` to keep.
    fn decide(&self, world: &World<'_>, current: FormKey) -> Option<Option<FormKey>> {
        if let Some(zone) = self.by_location.get(&(current.local & OBJECT_ID)) {
            return (*zone != current).then_some(Some(*zone));
        }
        let known = if world.is_target_plugin(current) {
            self.output.contains(&(current.local & OBJECT_ID))
        } else {
            self.masters.get(&current.plugin).is_some_and(|ids| ids.contains(&(current.local & OBJECT_ID)))
        };
        (!known).then_some(None)
    }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FACTORY.name;
        let mut report = Report::default();
        let zones = Zones::read(world);
        let ids: Vec<u32> = PLACED.iter().flat_map(|sig| world.target_form_ids(sig)).collect();
        let frozen = &*world;
        let changed: Vec<Rec> = ids
            .par_iter()
            .filter_map(|raw| {
                let mut rec = frozen.target_record(*raw)?;
                let at = rec.subs.iter().position(|s| s.sig == *b"XEZN")?;
                let current = u32_at(&rec.subs[at].data, 0).filter(|v| v & OBJECT_ID != 0)?;
                match zones.decide(frozen, frozen.target_key(current))? {
                    Some(zone) => rec.subs[at].data = frozen.target_raw(zone)?.to_le_bytes().to_vec(),
                    None => {
                        rec.subs.remove(at);
                    }
                }
                Some(crate::reencoded(&self.schema, rec))
            })
            .collect();
        let mut out = Vec::with_capacity(changed.len());
        for mut rec in changed {
            crate::reintern_lstrings(&self.schema, world, &mut rec);
            out.push(rec);
        }
        report.changed(name, out.len());
        world.commit(out);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Sub};

    #[test]
    fn repoints_location_xezn_keeps_zones_drops_the_rest() {
        let rec = |sig: &[u8; 4], form_id: u32, subs: Vec<Sub>| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs };
        let xezn = |raw: u32| Sub { sig: *b"XEZN", data: raw.to_le_bytes().to_vec() };
        let mut data = vec![0u8; 12];
        data[4..8].copy_from_slice(&0x0100_0900u32.to_le_bytes());
        let target = Plugin::from_records(
            "Out.esm",
            &["Fallout4.esm"],
            &[
                rec(b"ECZN", 0x0100_0800, vec![Sub { sig: *b"DATA", data }]),
                rec(b"REFR", 0x0100_0A00, vec![xezn(0x0100_0900)]),
                rec(b"REFR", 0x0100_0A01, vec![xezn(0x0100_0800)]),
                rec(b"REFR", 0x0100_0A02, vec![xezn(0x0100_0901)]),
            ],
        )
        .unwrap();
        let mut world = World::new(target, Vec::new(), None);
        let rules = Rules { schema: Schema::for_game("fo4").unwrap() };
        let report = rules.run(&mut world);
        assert_eq!(report.total_changed(), 2);
        assert_eq!(world.target_record(0x0100_0A00).unwrap().first(b"XEZN"), Some(&0x0100_0800u32.to_le_bytes()[..]));
        assert!(world.edits().get(&0x0100_0A01).is_none());
        assert!(!world.target_record(0x0100_0A02).unwrap().has(b"XEZN"));
    }
}
