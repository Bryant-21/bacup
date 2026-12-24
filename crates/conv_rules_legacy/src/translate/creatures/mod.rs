//! The FNV/FO3 creature-dependency planner on decoded raw records. Its output is lane C's input: [`super::lane_c::Admission`]s
//! and the `NPC_` reservations of [`super::seed::reserve_creature_npcs`].

pub mod build;
pub mod catalog;
pub mod classify;
pub mod dependencies;
pub mod plan;
pub mod templates;

#[cfg(test)]
mod tests;

// The live creature cluster: recipe evidence, live preparations, motion and rigs.
pub mod attack_chains;
pub mod debris;
pub mod legacy;
pub mod live;
pub mod live_builder;
pub mod live_preparations;
pub mod motion;
pub mod movement_types;
pub mod muzzle;
pub mod candidate_adapter;
pub mod profile_race_data;
pub mod race_data;
pub mod recipe;
pub mod rig_bridge;
pub mod run;
pub mod source_idles;
pub mod weapon_attacks;

/// A creature record's FormKey by its stable key (`conv_core::converter_ids`): `kind` names the record family,
/// `identity` the source identities that make it. Two records of one run never share a key.
pub(crate) fn keyed_form_key(
    allocator: &mut conv_legacy_model::formkey_mapper::FormKeyMapper<'_>,
    interner: &conv_legacy_model::sym::StringInterner,
    kind: &str,
    identity: impl std::fmt::Display,
) -> Result<conv_legacy_model::ids::FormKey, conv_core::error::ConversionError> {
    keyed_form_key_for(allocator, interner, &conv_core::converter_ids::ConverterKey::new(kind, identity))
}

pub fn keyed_form_key_for(
    allocator: &mut conv_legacy_model::formkey_mapper::FormKeyMapper<'_>,
    interner: &conv_legacy_model::sym::StringInterner,
    key: &conv_core::converter_ids::ConverterKey,
) -> Result<conv_legacy_model::ids::FormKey, conv_core::error::ConversionError> {
    let source = conv_legacy_model::ids::FormKey { plugin: interner.intern(&format!("__b21_creature_keyed__:{key}")), local: 1 };
    allocator.allocate_keyed(source, key).map_err(conv_core::error::ConversionError::InvalidData)
}

pub(crate) fn stable_form(key: &catalog::StableFormKey) -> impl std::fmt::Display + '_ {
    conv_core::converter_ids::form(&key.plugin, key.local)
}
