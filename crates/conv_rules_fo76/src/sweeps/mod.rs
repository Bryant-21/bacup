//! Validation sweeps: passes over every record's FormID references that prune, remap or null what the
//! converted graph cannot resolve.

pub mod faction_relations;
mod misc_refs;
pub(crate) mod own_plugin_refs;
mod invalid_target_formids;
mod reference_types;
mod struct_formids;
mod unmapped_formkeys;

pub use unmapped_formkeys::SWEEP_UNMAPPED_FORMKEYS;

use conv_core::engine::RuleFactory;

use crate::family::{always, rule, targets_fo4};

rule!(PRUNE_FACTION_RELATIONS, "sweep@3" => "prune_faction_relations", faction_relations::run, always);
rule!(REMAP_STRUCT_INTERNAL_FORMIDS, "sweep@12" => "remap_struct_internal_formids", struct_formids::run, always);
rule!(NULL_DANGLING_MISC_REFS, "sweep@17" => "null_dangling_misc_refs", misc_refs::run, targets_fo4);
// fo4:starfield writes its placed refs and cells after the fixups and runs the `..._AFTER_PLACED` form.
rule!(NULL_DANGLING_OWN_PLUGIN_REFS, "null_dangling_own_plugin_refs", own_plugin_refs::run, |run| !run.is_pair("fo4", "starfield"));
rule!(NULL_DANGLING_OWN_PLUGIN_REFS_AFTER_PLACED, "null_dangling_own_plugin_refs", own_plugin_refs::run, always);
rule!(REPAIR_PLACED_CHILD_OWN_PLUGIN_REFS, "null_dangling_own_plugin_refs", own_plugin_refs::run_post_copy, always);
rule!(FIX_INVALID_TARGET_FORMKEYS, "_fix_invalid_target_formkeys", invalid_target_formids::run, always);
rule!(VALIDATE_REFERENCE_TARGET_TYPES, "validate_reference_target_types", reference_types::run, always);

pub const FACTORIES: &[RuleFactory] = &[PRUNE_FACTION_RELATIONS, REMAP_STRUCT_INTERNAL_FORMIDS, NULL_DANGLING_MISC_REFS, NULL_DANGLING_OWN_PLUGIN_REFS,
    VALIDATE_REFERENCE_TARGET_TYPES, FIX_INVALID_TARGET_FORMKEYS, SWEEP_UNMAPPED_FORMKEYS,
];
