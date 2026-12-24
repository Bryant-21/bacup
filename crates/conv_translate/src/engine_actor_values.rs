//! Source engine-registered ActorValues (record-less, `0x2BC + RegisterActorValues` slot) that FO4 does not
//! register, shared by every → FO4 pair. Each one the pair lists becomes an output AVIF with the source
//! value's name, and the source id maps to it, so every reference (PERK entry-point parameters, condition
//! parameters, magic effect and object-mod actor values, PRPS rows, script properties) is remapped by the
//! ordinary mapping instead of being dropped or left naming nothing. A value whose name is an FO4 actor
//! value's maps to that one instead.

use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::Sub;

use crate::default::Kind;
use crate::driver::mapper::{Mapper, MapperState};
use crate::rec::TRec;
use crate::site::{FormKey, LStr, Site, SiteKind};
use crate::world::World;

/// A source engine actor value: its id and its RegisterActorValues name.
pub type EngineActorValue = (u32, &'static str);

/// The AVIF EditorID of a RegisterActorValues name (some names carry spaces, "Legendary Rank").
pub fn editor_id(name: &str) -> String {
    name.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Maps each of `values` that has no source record and no mapping yet: to the target-master AVIF
/// `fo4_avif` names by EditorID, else to a new output AVIF keyed by the source value, which is returned with its
/// subrecord kinds.
pub fn seed(world: &mut World, state: &mut MapperState, values: &[EngineActorValue], fo4_avif: impl Fn(&str) -> Option<FormKey>) -> Result<Vec<(TRec, Vec<Kind>)>, ConversionError> {
    let mut records = Vec::new();
    for &(local, name) in values {
        if world.source.read(local).is_some() {
            continue;
        }
        let Some(source) = world.source_key(local) else { continue };
        if world.mapper.contains_key(&source) {
            continue;
        }
        let eid = editor_id(name);
        let mut mapper = Mapper { state: &mut *state, map: &mut world.mapper };
        if let Some(target) = fo4_avif(&eid) {
            mapper.add_mapping(source, target);
            continue;
        }
        let stable = ConverterKey::new("AVIF.engine", form(world.names.name(source.plugin), source.local));
        let key = Mapper { state: &mut *state, map: &mut world.mapper }.allocate_keyed(source, &stable)?;
        records.push(avif(key, &eid, name));
    }
    Ok(records)
}

fn avif(key: FormKey, editor_id: &str, name: &str) -> (TRec, Vec<Kind>) {
    let mut edid = editor_id.as_bytes().to_vec();
    edid.push(0);
    let subs = vec![Sub { sig: *b"EDID", data: edid }, Sub { sig: *b"FULL", data: vec![0; 4] }];
    let sites = vec![Site { sub: 1, off: 0, kind: SiteKind::LStr(LStr::Text(name.into())) }];
    (TRec { sig: *b"AVIF", key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites, warnings: Vec::new() }, vec![Kind::Str, Kind::LStr])
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::driver::mapper::EidIndex;
    use crate::driver::mapper_options;
    use crate::world::RunConfig;
    use conv_core::plugin::{Plugin, Rec};

    #[test]
    fn engine_avifs_map_to_fo4_and_keep_their_ids_from_run_to_run() {
        let avif_rec = Rec { sig: *b"AVIF", flags: 0, form_id: 0x2D5, version_control: 0, form_version: 0, version2: 0, subs: vec![Sub { sig: *b"EDID", data: b"Oxygen\0".to_vec() }] };
        let source = Plugin::from_records("Starfield.esm", &[], &[avif_rec]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: true };
        let mut world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let mut state = MapperState::new(mapper_options(&world), Arc::new(EidIndex::default()));
        let fo4 = world.names.get("Fallout4.esm").unwrap();
        let mapped = world.source_key(0x342).unwrap();
        world.mapper.insert(mapped, FormKey { plugin: fo4, local: 0x1234 });
        let values = [(0x2D5, "Oxygen"), (0x313, "ENV_Damage_Soak"), (0x342, "ProduceUses"), (0x3AC, "Legendary Rank"), (0x391, "WorkshopLevel")];
        let fo4_avif = |eid: &str| (eid == "WorkshopLevel").then_some(FormKey { plugin: fo4, local: 0x9999 });
        let records = seed(&mut world, &mut state, &values, fo4_avif).unwrap();
        let get = |raw| world.mapper.get(&world.source_key(raw).unwrap()).copied();
        assert_eq!(get(0x2D5), None, "a value with a source record converts as that record");
        assert_eq!(get(0x342), Some(FormKey { plugin: fo4, local: 0x1234 }), "an existing mapping wins");
        assert_eq!(get(0x391), Some(FormKey { plugin: fo4, local: 0x9999 }), "an FO4 namesake");
        let eids: Vec<_> = records.iter().map(|(r, _)| (r.key, r.subs[0].data.clone())).collect();
        assert_eq!(eids, [(get(0x313).unwrap(), b"ENV_Damage_Soak\0".to_vec()), (get(0x3AC).unwrap(), b"LegendaryRank\0".to_vec())]);
        assert!(records.iter().all(|(r, _)| r.key.plugin == state.options.output && r.key.local >= 0x800));
        {
            use conv_core::converter_ids::{ConverterIds, Registry};
            let run = |ids: Option<ConverterIds>| {
                let source = Plugin::from_records("Starfield.esm", &[], &[]).unwrap();
                let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: true };
                let mut world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
                let mut state = MapperState::new(mapper_options(&world), Arc::new(EidIndex::default()));
                if let Some(ids) = ids {
                    state.next_object_id = ids.cursor_start("Starfield.esm");
                    state.converter_ids = ids;
                    let ahead = FormKey { plugin: world.names.intern("__test__"), local: 1 };
                    Mapper { state: &mut state, map: &mut world.mapper }.allocate_keyed(ahead, &ConverterKey::new("GLOB.test", "ahead")).unwrap();
                }
                let records = seed(&mut world, &mut state, &[(0x313, "ENV_Damage_Soak"), (0x3AC, "Legendary Rank")], |_| None).unwrap();
                (records.iter().map(|(r, _)| r.key).collect::<Vec<_>>(), state.converter_ids)
            };
            let (first, ids) = run(None);
            let registry = Registry::from_entries(ids.resolved().to_vec()).unwrap();
            assert_eq!(run(Some(ConverterIds::new(Arc::new(registry)))).0, first);
        }
    }
}
