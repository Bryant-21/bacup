//! One-off record repairs that belong to no other family.

pub mod addon_nodes;
mod armor_hand_slots;
mod arma_races;
pub(crate) mod damage_curves;
mod frame_power_armor;
mod furniture_buffs;
mod ingestible_effects;
mod legendary_descriptions;
mod loadscreens;
mod magic_effect_globals;
mod material_swap_extensions;
mod perk_foreign_entry_points;
mod perk_leveled_lists;
mod player_ghoul;
mod required_child_blocks;
mod vault_status_token;
mod vendors;

pub use armor_hand_slots::{FO3_CHILD_ARMOR, alternate_textures};
pub use frame_power_armor::is_frame_suit;
use conv_core::engine::RuleFactory;

use crate::family::{always, fo76_to_fo4, rule, targets_fo4};

pub const ADDON_NODE_INDEX_REMAP: &str = addon_nodes::REMAP_DIAGNOSTIC;

rule!(RESOLVE_ADDON_NODE_INDICES, "resolve_addon_node_indices", addon_nodes::run, always);
rule!(FILL_FO76_VAULT_STATUS_TOKEN, "fill_fo76_vault_status_token", vault_status_token::run, fo76_to_fo4);
rule!(EXPAND_ARMA_RACES, "expand_arma_races_from_armor_race", arma_races::run, targets_fo4);
rule!(REPAIR_FO76_INGESTIBLE_EFFECTS, "repair_fo76_ingestible_effects", ingestible_effects::run, targets_fo4);
rule!(RESOLVE_FO76_MAGIC_EFFECT_GLOBALS, "resolve_fo76_magic_effect_globals", magic_effect_globals::run, targets_fo4);
rule!(FLATTEN_EXPL_DAMAGE_CURVES, "flatten_expl_damage_curves", damage_curves::run_expl, damage_curves::applies);
rule!(FLATTEN_ARMO_DAMAGE_CURVES, "flatten_armo_damage_curves", damage_curves::run_armo, damage_curves::applies);
rule!(INJECT_REQUIRED_CHILD_BLOCKS, "inject_required_child_blocks", required_child_blocks::run, targets_fo4);
rule!(STRIP_PERK_LEVELED_LISTS_FROM_CONTAINERS, "strip_perk_leveled_lists_from_containers", perk_leveled_lists::run, targets_fo4);
rule!(ATTACH_FO76_FURNITURE_BUFFS, "attach_fo76_furniture_buffs", furniture_buffs::run, fo76_to_fo4);
rule!(PLAYER_GHOUL, "player_ghoul", player_ghoul::run, fo76_to_fo4);
rule!(DROP_UNTRANSLATABLE_LOADSCREENS, "drop_untranslatable_loadscreen_records", loadscreens::run, targets_fo4);
rule!(DROP_FO76_FOREIGN_PERK_ENTRY_POINTS, "drop_fo76_foreign_perk_entry_points", perk_foreign_entry_points::run, fo76_to_fo4);
rule!(COMPLETE_FO76_MATERIAL_SWAP_EXTENSIONS, "complete_fo76_material_swap_extensions", material_swap_extensions::run, fo76_to_fo4);
rule!(SYNC_ARMO_HAND_SLOTS, "sync_armo_hand_slots_from_addons", armor_hand_slots::run, targets_fo4);
rule!(LEGACY_FRAME_POWER_ARMOR, "legacy_frame_power_armor", frame_power_armor::run, frame_power_armor::applies);
rule!(NORMALIZE_FO76_VENDORS, "normalize_fo76_vendors", vendors::run, fo76_to_fo4);
rule!(DESCRIBE_FO76_LEGENDARY_EFFECTS, "describe_fo76_legendary_effects", legendary_descriptions::run, fo76_to_fo4);

pub const FACTORIES: &[RuleFactory] = &[RESOLVE_ADDON_NODE_INDICES, FILL_FO76_VAULT_STATUS_TOKEN, EXPAND_ARMA_RACES, REPAIR_FO76_INGESTIBLE_EFFECTS, RESOLVE_FO76_MAGIC_EFFECT_GLOBALS, PLAYER_GHOUL, FLATTEN_EXPL_DAMAGE_CURVES, FLATTEN_ARMO_DAMAGE_CURVES, INJECT_REQUIRED_CHILD_BLOCKS, STRIP_PERK_LEVELED_LISTS_FROM_CONTAINERS, ATTACH_FO76_FURNITURE_BUFFS, SYNC_ARMO_HAND_SLOTS, LEGACY_FRAME_POWER_ARMOR, DROP_UNTRANSLATABLE_LOADSCREENS, DROP_FO76_FOREIGN_PERK_ENTRY_POINTS, COMPLETE_FO76_MATERIAL_SWAP_EXTENSIONS, NORMALIZE_FO76_VENDORS, DESCRIBE_FO76_LEGENDARY_EFFECTS];
