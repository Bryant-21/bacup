//! FO76 -> FO4 conversion rules over raw records, on `conv_core`. [`rules`] lists every `RuleFactory`.

pub mod actor_values;
pub(crate) mod decoded;
pub mod encounter;
pub(crate) mod family;
pub use family::{FormidLayout, FormidSlot, formid_layout};
pub mod havok;
pub mod misc;
pub mod music_sound;
pub mod npc_creature;
pub mod omod_weapons;
pub mod placed_world;
pub mod quests;
pub mod raw_formids;
pub mod weap_data;
pub mod sky_weather;
pub mod sweeps;
pub mod translate;
pub mod workshop;

use conv_core::engine::RuleFactory;

pub type Sig = [u8; 4];

pub fn rules() -> Vec<RuleFactory> {
    [encounter::FACTORIES, havok::FACTORIES, misc::FACTORIES, music_sound::FACTORIES, npc_creature::FACTORIES, omod_weapons::FACTORIES, placed_world::FACTORIES, quests::FACTORIES, raw_formids::FACTORIES, sky_weather::FACTORIES, sweeps::FACTORIES, weap_data::FACTORIES, workshop::FACTORIES]
        .concat()
}

pub fn find(name: &str) -> Option<RuleFactory> {
    let name = name.strip_prefix("fixup:").unwrap_or(name);
    rules().into_iter().find(|f| f.name == name)
}

/// The source record each target FormID in `raws` was mapped from (the lowest by plugin name, then object id,
/// when several share one), for keys built from source identities.
pub(crate) fn lowest_sources(world: &conv_core::world::World<'_>, raws: &rustc_hash::FxHashSet<u32>) -> rustc_hash::FxHashMap<u32, conv_core::world::FormKey> {
    let mut found = rustc_hash::FxHashMap::<u32, conv_core::world::FormKey>::default();
    for (source, target) in world.mappings() {
        let Some(raw) = world.target_raw(target).filter(|raw| raws.contains(raw)) else { continue };
        let lowest = found.entry(raw).or_insert(source);
        if (world.name(source), source.local) < (world.name(*lowest), lowest.local) {
            *lowest = source;
        }
    }
    found
}
