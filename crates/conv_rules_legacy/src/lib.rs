//! FNV/FO3→FO4 conversion rules over raw records, on `conv_core`. One `RuleFactory` per fixup segment, named after it.
//! `translate`: the FNV/FO3 pair hooks on the raw-record translator.

pub mod companions;
pub mod corpse_ragdoll;
pub mod creature;
pub mod crime;
pub mod fixture_lights;
pub mod fnv_item_pool;
pub mod fo3_retarget;
pub mod holotapes;
pub mod radiation_hazards;
pub mod radio;
pub mod sky_weather;
pub mod speech;
pub mod translate;
pub mod vendors;
pub mod world_locations;

use conv_core::engine::RuleFactory;

pub type Sig = [u8; 4];

pub fn rules() -> Vec<RuleFactory> {
    vec![sky_weather::PROJECT_WEATHER_IMAGE_SPACES, radio::WIRE_RADIO_STATIONS, holotapes::WIRE_HOLOTAPES, speech::WIRE_SPEECH_CHALLENGES, companions::WIRE_COMPANIONS, vendors::WIRE_VENDORS, fnv_item_pool::MERGE_FNV_ITEM_POOL]
}

/// A converter-made record's target FormID by its stable key (`conv_core::converter_ids`): `kind` names the record
/// family, `identity` the source identities that make it. Two records of one run never share a key.
pub(crate) fn keyed_id(world: &mut conv_core::world::World<'_>, kind: &str, identity: impl std::fmt::Display) -> u32 {
    try_keyed_id(world, kind, identity).unwrap_or_else(|error| panic!("{error}"))
}

/// [`keyed_id`] that returns, instead of panicking, a full window or a key whose registry id another record holds.
pub(crate) fn try_keyed_id(world: &mut conv_core::world::World<'_>, kind: &str, identity: impl std::fmt::Display) -> Result<u32, conv_core::error::ConversionError> {
    let key = conv_core::converter_ids::ConverterKey::new(kind, identity);
    let source = conv_core::world::FormKey { plugin: world.intern(&format!("__b21_legacy_keyed__:{key}")), local: 1 };
    let failed = |error: &dyn std::fmt::Display| conv_core::error::ConversionError::InvalidData(format!("converter id for {key}: {error}"));
    let target = world.allocate_keyed(source, &key).map_err(|error| failed(&error))?;
    world.target_raw(target).ok_or_else(|| failed(&"outside the target plugin"))
}

/// `report` with `error` as `rule`'s failure, for a rule's `run` that stops at a [`try_keyed_id`] error.
pub(crate) fn failed(mut report: conv_core::engine::Report, rule: &'static str, error: conv_core::error::ConversionError) -> conv_core::engine::Report {
    report.fail(rule, error.to_string());
    report
}

pub(crate) fn source_form(world: &conv_core::world::World<'_>, raw: u32) -> String {
    let source = world.source_key(raw);
    conv_core::converter_ids::form(world.name(source), source.local).to_string()
}

pub(crate) fn stable_name(identity: &str) -> String {
    identity.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

#[cfg(test)]
mod keyed_id_tests {
    use super::*;
    use conv_core::converter_ids::{ConverterIds, Registry};
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::Plugin;
    use conv_core::world::World;
    use std::sync::Arc;

    fn world(registry: Arc<Registry>) -> World<'static> {
        let start = registry.cursor_start("Out.esm");
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        World::new(target, Vec::new(), None)
            .with_mapper(&MapperTable { next_object_id: start, floor: 0x800, ..MapperTable::default() })
            .with_converter_ids(ConverterIds::new(registry))
    }

    #[test]
    fn a_keyed_record_keeps_its_id_when_an_allocation_or_record_comes_before_it() {
        let mut first = world(Arc::new(Registry::default()));
        let ids = [keyed_id(&mut first, "TERM.holotape", "a:000001"), keyed_id(&mut first, "TERM.holotape", "a:000002")];
        let registry = Arc::new(Registry::from_entries(first.into_output().converter_ids).unwrap());

        let mut second = world(registry.clone());
        second.allocate();
        keyed_id(&mut second, "TERM.holotape", "a:000099");
        assert_eq!([keyed_id(&mut second, "TERM.holotape", "a:000002"), keyed_id(&mut second, "TERM.holotape", "a:000001")], [ids[1], ids[0]]);

        let mut third = world(registry);
        assert_eq!([keyed_id(&mut third, "TERM.holotape", "a:000001"), keyed_id(&mut third, "TERM.holotape", "a:000002")], ids, "a second run repeats the ids");
        assert_ne!(keyed_id(&mut third, "SCEN.holotape", "a:000001"), ids[0], "the kind is part of the key");
    }

    /// A registry id another record already holds fails the rule with a message instead of panicking the regen.
    #[test]
    fn a_keyed_id_the_target_already_holds_is_an_error() {
        let key = conv_core::converter_ids::ConverterKey::new("TERM.holotape", "a:000001");
        let registry = Arc::new(Registry::from_entries(vec![conv_core::converter_ids::RegistryEntry { key, plugin: "Out.esm".into(), object_id: 0xFF_FFF0 }]).unwrap());
        let mut world = world(registry);
        world.reserve([0xFF_FFF0]);
        let error = try_keyed_id(&mut world, "TERM.holotape", "a:000001").unwrap_err().to_string();
        assert!(error.contains("TERM.holotape|a:000001") && error.contains("taken"), "{error}");
        let report = failed(conv_core::engine::Report::default(), "wire_legacy_holotapes", conv_core::error::ConversionError::InvalidData(error));
        assert!(report.error().is_some_and(|e| e.starts_with("wire_legacy_holotapes: ")));
    }
}
