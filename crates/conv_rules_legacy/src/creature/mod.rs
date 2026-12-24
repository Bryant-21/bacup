//! The FNV/FO3 creature phase modules on raw records: the classifiers and runtime catalogs for the creature-corpus, creature,
//! radiation-runtime and build phases. Nothing here is a driver slot.

pub mod actor_stats;
pub mod appearance;
pub mod fnv_form_data;
pub mod gecko;
pub mod imagespace;
pub mod karma_reputation;
pub mod minigames;
pub mod npc_appearance;
pub mod race_appearance;
pub mod radiation;
pub mod recipes;
pub mod weapon_skills;

use conv_core::plugin::Sig;
use conv_core::world::{FormKey, World};

pub const LEGENDS_RUNTIME_DIR: &str = "F4SE/Plugins/B21_LegendsOfTheWasteland";

/// `XXXXXX:Plugin`.
pub fn catalog_key(world: &World, key: FormKey) -> String {
    format!("{:06X}:{}", key.local, world.name(key))
}

pub fn source_keys(world: &World, sig: &Sig) -> Vec<FormKey> {
    let Some(source) = world.source.as_ref() else { return Vec::new() };
    source.form_ids(sig).iter().map(|&raw| world.source_key(raw)).collect()
}
