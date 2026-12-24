//! HKX post-pass asset bodies (`hkx_post`).
//!
//! Each `*_in_mod_path` / `*_with_cache` entry walks `mod_path/meshes/` and mutates `.hkx` files in place; `phase::havok_postprocess` drives them.

pub mod collect_behavior_clip_names;
pub mod copy_character_support_files;
pub mod declare;
pub mod declare_engine_driven_locomotion;
pub mod declare_locomotion_run_threshold;
pub mod filter_unreferenced_behaviors;
pub mod fix_character_rig_path;
pub mod inject_anim_object_loads;
pub mod inject_animation_names;
pub mod inject_attack_stop_events;
pub mod inject_hitframe_events;
pub mod normalize_character_properties;
pub mod normalize_creature_death_phase;
pub mod normalize_spaced_asset_names;
pub mod normalize_weapon_behavior_contracts;
pub(crate) mod postprocess_scan;
pub mod repair_weapon_charge_reference_frames;
pub mod replace_reload_reference_pose;
pub mod retime_reload_complete_events;
pub mod sanitize_ragdoll_contact_bones;
pub mod strip_source_game_events;
pub mod synthesize_weapon_animation_aliases;
pub mod wire_honeybeast_swarm_death;

#[cfg(test)]
mod postprocess_performance_tests;
