//! The raw-record translator core.

pub mod default;
pub mod driver;
pub mod emit;
pub mod engine_actor_values;
pub mod idle_markers;
pub mod registries;
pub mod maps;
pub mod material_types;
pub mod melee;
pub(crate) mod normalize_rules;
pub mod baseline;
pub mod order;
pub mod plan;
pub mod race_markers;
pub mod ranged;
pub mod rec;
pub mod site;
pub mod slots;
pub mod tail;
pub mod world;
