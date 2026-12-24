//! One `LCTN` per converted worldspace, set as its `XLCN`. FNV, FO3 and Oblivion have no locations, so a converted world's
//! exterior cells had none either, and `GetCurrentLocation` came back empty there. FO4 quests take a ref's current location
//! on trust: a "location of alias" alias that fills empty crashes `TESQuest::FindLocForAlias` when a "closest to" alias
//! reads it.
//!
//! A world location follows `CommonwealthLocation` / `DLC03FarHarborWorldLocation`: the world's name, `LocTypeWorld`, `RNAM`
//! 0, `ANAM` 1. A child world (`WNAM`) gets its own location parented to its parent world's, as `DiamondCityLocation` is,
//! without the world keyword. The CK-built ref lists (`LCPR`, `ACPR`, ...) are left out: the engine fills a ref's location
//! from its cell, and the cell falls back to the world's. Interior cells stay without one, as many reachable vanilla
//! interiors do.

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;
use rustc_hash::FxHashMap;

use crate::radio::{editor_id_of, first_u32, zstring};
use crate::speech::{fo4_form, new_rec};

pub const GIVE_WORLDS_LOCATIONS: RuleFactory = RuleFactory { name: "give_legacy_worlds_locations", build };

const LOC_TYPE_WORLD: u32 = 0x24_9F16;
const BEFORE_XLCN: [[u8; 4]; 7] = [*b"EDID", *b"RNAM", *b"MHDT", *b"FULL", *b"WCTR", *b"LTMP", *b"XEZN"];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let legacy = ["fnv", "fo3", "oblivion"].iter().any(|game| run.is_pair(game, "fo4"));
    Ok(legacy.then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

fn insert_xlcn(world: &mut Rec, location: u32) {
    let at = world.subs.iter().rposition(|s| BEFORE_XLCN.contains(&s.sig)).map_or(0, |i| i + 1);
    world.subs.insert(at, Sub { sig: *b"XLCN", data: location.to_le_bytes().to_vec() });
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let own = world.target.own_index();
        let missing: Vec<Rec> =
            world.target_form_ids(b"WRLD").into_iter().filter(|raw| raw >> 24 == own).filter_map(|raw| world.target_record(raw)).filter(|w| w.first(b"XLCN").is_none()).collect();
        let mut location_of: FxHashMap<u32, u32> = FxHashMap::default();
        for wrld in &missing {
            let identity = conv_core::converter_ids::form(&world.target.name, wrld.form_id & 0xFF_FFFF).to_string();
            match crate::try_keyed_id(world, "LCTN.world", identity) {
                Ok(raw) => location_of.insert(wrld.form_id, raw),
                Err(error) => return crate::failed(report, GIVE_WORLDS_LOCATIONS.name, error),
            };
        }
        let world_keyword = fo4_form(world, LOC_TYPE_WORLD);
        let mut changed = Vec::with_capacity(missing.len());
        for mut wrld in missing {
            let location = location_of[&wrld.form_id];
            let parent = first_u32(&wrld, b"WNAM").filter(|raw| *raw != 0);
            let parent_location = parent.and_then(|raw| location_of.get(&raw).copied().or_else(|| world.target_record(raw).and_then(|p| first_u32(&p, b"XLCN"))));
            let editor_id = editor_id_of(wrld.first(b"EDID").unwrap_or_default());
            let mut subs = vec![(b"EDID", zstring(&format!("{editor_id}Location")))];
            if let Some(full) = wrld.first(b"FULL") {
                subs.push((b"FULL", full.to_vec()));
            }
            if let Some(keyword) = world_keyword.filter(|_| parent.is_none()) {
                subs.push((b"KSIZ", 1u32.to_le_bytes().to_vec()));
                subs.push((b"KWDA", keyword.to_le_bytes().to_vec()));
            }
            if let Some(parent_location) = parent_location {
                subs.push((b"PNAM", parent_location.to_le_bytes().to_vec()));
            }
            subs.push((b"RNAM", 0f32.to_le_bytes().to_vec()));
            subs.push((b"ANAM", 1f32.to_le_bytes().to_vec()));
            world.add(new_rec(b"LCTN", location, subs));
            insert_xlcn(&mut wrld, location);
            changed.push(wrld);
        }
        report.changed(GIVE_WORLDS_LOCATIONS.name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::converter_ids::{ConverterIds, Registry};
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::Plugin;
    use std::sync::Arc;

    #[test]
    fn every_own_world_without_a_location_gets_one() {
        let wrld = |id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>| new_rec(b"WRLD", id, subs);
        let records = [
            wrld(0x0100_0800, vec![(b"EDID", zstring("WastelandNV")), (b"FULL", vec![7, 0, 0, 0]), (b"CNAM", vec![0; 4])]),
            wrld(0x0100_0801, vec![(b"EDID", zstring("TheStripWorldNew")), (b"WNAM", 0x0100_0800u32.to_le_bytes().to_vec())]),
            wrld(0x0100_0802, vec![(b"EDID", zstring("Placed")), (b"XLCN", vec![1, 2, 0, 1])]),
        ];
        let registry = Arc::new(Registry::default());
        let target = Plugin::from_records("FNV.esm", &["Fallout4.esm"], &records).unwrap();
        let mut world = World::new(target, Vec::new(), None)
            .with_mapper(&MapperTable { next_object_id: registry.cursor_start("FNV.esm"), floor: 0x800, ..MapperTable::default() })
            .with_converter_ids(ConverterIds::new(registry));
        Rules.run(&mut world);

        let xlcn = |raw| first_u32(&world.target_record(raw).unwrap(), b"XLCN");
        let wasteland = world.target_record(0x0100_0800).unwrap();
        assert_eq!(wasteland.subs.iter().map(|s| &s.sig).collect::<Vec<_>>(), [b"EDID", b"FULL", b"XLCN", b"CNAM"]);
        let location = world.target_record(xlcn(0x0100_0800).unwrap()).unwrap();
        assert_eq!(location.sig, *b"LCTN");
        assert_eq!(editor_id_of(location.first(b"EDID").unwrap()), "WastelandNVLocation");
        assert_eq!(location.first(b"FULL"), Some(&[7, 0, 0, 0][..]));
        assert_eq!(first_u32(&location, b"KWDA"), Some(LOC_TYPE_WORLD));

        let strip = world.target_record(xlcn(0x0100_0801).unwrap()).unwrap();
        assert_eq!(first_u32(&strip, b"PNAM"), xlcn(0x0100_0800));
        assert!(strip.first(b"KWDA").is_none());
        assert_eq!(xlcn(0x0100_0802), Some(0x0100_0201), "a world with a location keeps it");
    }
}
