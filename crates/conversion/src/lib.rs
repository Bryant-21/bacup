//! conversion_native: Bethesda cross-game record and asset conversion.
//!
//! Every subsystem is a `phase::Phase` dispatched by `PhaseId`.

pub use conv_core::error::ConversionError;

pub mod anim_namespace;
pub(crate) mod ascii_case;
pub mod api;
pub mod asset_collection;
#[cfg(test)]
pub mod collision_donor;
pub mod converted_master_swaps;
pub mod decouple;
pub mod embedded;
pub mod filesystem;
pub mod fixups;
pub mod fnv_legacy_scripting;
pub mod fo76_behaviors;
pub mod fo76_navmesh;
pub mod fo76_rdot;
pub mod full_plugin;
pub mod game;
pub mod hkx_post;
pub mod json_inputs;
pub mod infestations;
pub mod legacy_fallout_navmesh;
pub mod legacy_pair;
pub mod legacy_pack_preflight;
pub mod london_assets;
pub mod london_pad;
pub mod london_scripts;
pub mod london_story;
pub mod london_voices;
pub mod material_source_overrides;
pub mod map_markers;
pub mod mapper_sidecar;
pub mod image_resize;
pub mod materialized_npc_facegen;
pub mod merge_sources;
pub mod modt_compute;
pub mod modt_manifest;
pub mod native_nifs;
pub mod native_overwrites;
pub mod native_starfield;
pub mod phase;
pub mod pipboy_quest_catalog;
pub mod plugin_header;
pub mod quest_runtime_inventory;
pub(crate) mod race_origins;
pub mod relocation;
pub mod rules_bridge;
pub mod run;
pub mod script_conversion;
pub mod script_headers;
pub mod script_patches;
pub mod script_references;
pub mod session;
pub mod sinks;
pub mod skyrimse_fo4_runtime;
pub mod source_inventory;
pub mod source_read;
pub mod source_rig;
pub mod starfield_anims;
pub mod starfield_creatures;
pub mod starfield_armor_closure;
pub mod starfield_doors;
pub mod starfield_decals;
pub mod starfield_packins;
pub mod starfield_worldspace;
pub mod store2;
pub mod struct_codec;
pub(crate) mod subset_bridge;
pub(crate) mod translate_stage;
pub mod target_assets;
pub mod target_preflight;
pub mod target_write;
pub mod terrain_textures;
pub mod unreal_plan;
pub mod texture_engine;
pub mod ui_animation;
pub use mk_core::worker_pool;
pub mod window_ids;
pub mod world_stages;
pub mod wwise;

#[cfg(test)]
pub mod test_fixtures;
#[cfg(test)]
mod legacy_model_tests;
