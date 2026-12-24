//! The record-track world stages ported to `conv_core` rule sets, by record-phase label (the `record:` tap name). `ConversionRun::run_world_rules`
//! runs them through `rules_bridge`; `regen_ab` registers each as `record:<label>` (repair sub-passes as `world:<name>`) and replays it the same way.

use conv_core::engine::RuleFactory;

pub const STAGES: &[(&str, RuleFactory)] = &[
    ("Rebuild Projected NAVI", conv_world::navi::FACTORY),
    ("Copy Projected Placed Children", conv_world::projected::placed_children::FACTORY),
    ("Synthesize Worldspace Persistent Cell", conv_world::projected::persistent_cell::FACTORY),
    ("Sync Projected Cell Locations", conv_world::cell_locations::FACTORY),
    ("Synthesize Encounter Zones", conv_world::encounter_zones::FACTORY),
    ("Synthesize Interior Sky Regions", conv_world::sky_regions::FACTORY),
    ("Synthesize Vendor Dialogue", conv_world::vendor_dialogue::FACTORY),
];

/// Ported sub-passes of "Repair Placed-Child Refs", by their `world:` tap name.
pub const REPAIR_PASSES: &[(&str, RuleFactory)] = &[
    ("normalize_copied_placed_records", conv_rules_fo76::placed_world::NORMALIZE_COPIED_PLACED_RECORDS),
    ("gate_runtime_controlled_placed_refs", conv_world::runtime_gates::FACTORY),
    ("normalize_placed_lod_header_flags", conv_world::placed_lod_flags::FACTORY),
    ("null_dangling_own_plugin_refs", conv_rules_fo76::sweeps::REPAIR_PLACED_CHILD_OWN_PLUGIN_REFS),
    ("placed_record_vmad", conv_world::placed_record_vmad::FACTORY),
    ("keep_fo76_two_state_initial_state", conv_world::two_state_initial_state::FACTORY),
    ("restore_terminal_native_door_controls", conv_rules_fo76::placed_world::RESTORE_TERMINAL_NATIVE_DOOR_CONTROLS),
    ("repair_vault79_reactor_door_topology", conv_world::vault79_reactor::FACTORY),
    ("relink_fo76_security_bars", conv_world::security_bars::FACTORY),
    ("backfill_placed_loc_ref_types", conv_world::loc_ref_types::FACTORY),
    ("convert_water_primitives", conv_world::water_primitives::FACTORY),
    ("synthesize_workshop_boundaries", conv_world::workshop_boundaries::FACTORY),
    ("attach_fo76_holotape_stage_listener", conv_rules_fo76::quests::ATTACH_HOLOTAPE_STAGE_LISTENER),
    ("null_dangling_vmad_refs", conv_rules_fo76::quests::REPAIR_DANGLING_VMAD_REFS),
    ("promote_placed_custom_material_swaps", conv_world::material_swaps::FACTORY),
    ("resolve_placed_leveled_bases", conv_world::leveled_bases::FACTORY),
    ("repair_placed_linked_refs", conv_world::linked_refs::FACTORY),
    ("repair_placed_teleport_doors", conv_world::teleport_doors::FACTORY),
    ("recentre_far_interiors", conv_world::xtel_recentre::FACTORY),
    ("normalize_light_radii", conv_world::light_radii::FACTORY),
    ("finalize_placed_xezn_targets", conv_world::xezn_finalize::FACTORY),
    ("strip_refr_placed_child_subrecords", conv_world::strip_refr_placed_child::FACTORY),
    ("rewrite_raw_lctn_formids", conv_rules_fo76::placed_world::REPAIR_RAW_LCTN_FORMIDS),
    ("rewrite_raw_wrld_large_refs", conv_rules_fo76::placed_world::REWRITE_RAW_WRLD_LARGE_REFS),
    ("placed_actor_fo76_locations", conv_world::placed_locations::FACTORY),
    ("repair_final_quest_reference_conditions", conv_world::quest_reference_conditions::FACTORY),
    ("repair_fo76_record_dependencies", conv_world::record_dependencies::FACTORY),
];

/// Ported conversion phases, by their `phase:` tap name.
pub const PHASES: &[(&str, RuleFactory)] = &[("emit_story_manager_subset", conv_world::story_manager::FACTORY)];

pub fn find_phase(name: &str) -> Option<RuleFactory> {
    PHASES.iter().find(|(phase, _)| *phase == name).map(|(_, factory)| *factory)
}

pub fn find(label: &str) -> Option<RuleFactory> {
    STAGES.iter().find(|(name, _)| *name == label).map(|(_, factory)| *factory)
}

pub fn find_repair_pass(name: &str) -> Option<RuleFactory> {
    REPAIR_PASSES.iter().find(|(pass, _)| *pass == name).map(|(_, factory)| *factory)
}

/// The placed-ref repairs every `*:fo4` pair needs, from FO76's "Repair Placed-Child Refs". FO76 runs them post-copy among
/// [`REPAIR_PASSES`] (its cell-slice copy writes placed refs after the fixups); the other pairs write placed refs in
/// translate, so [`AFTER_FIXUPS`] runs the same factories at the end of the fixups. Only FO76 rebinds a slot to the output's namesake id.
pub const FO4_PLACED_REF_REPAIRS: [RuleFactory; 4] = [
    conv_rules_fo76::placed_world::NORMALIZE_COPIED_PLACED_RECORDS,
    conv_world::strip_refr_placed_child::FACTORY,
    conv_world::linked_refs::FACTORY,
    conv_world::teleport_doors::FACTORY,
];

/// Placed refs exist before the fixups end: every `*:fo4` pair but FO76.
fn placed_refs_before_fixups_end(run: &conv_core::engine::RunContext<'_>) -> bool {
    run.target_game.eq_ignore_ascii_case("fo4") && !matches!(run.source_game, "fo76" | "fo4")
}

/// [`FO4_PLACED_REF_REPAIRS`] as fixups_v2 segments, in that order, with the teleport partners filed
/// persistent before the door repair (FO76's source doors already are).
pub const AFTER_FIXUPS: [RuleFactory; 5] = [
    RuleFactory {
        name: "fo4_placed:normalize_copied_placed_records",
        build: |run| if placed_refs_before_fixups_end(run) { (FO4_PLACED_REF_REPAIRS[0].build)(run) } else { Ok(None) },
    },
    RuleFactory {
        name: "fo4_placed:strip_refr_placed_child_subrecords",
        build: |run| if placed_refs_before_fixups_end(run) { (FO4_PLACED_REF_REPAIRS[1].build)(run) } else { Ok(None) },
    },
    RuleFactory {
        name: "fo4_placed:repair_placed_linked_refs",
        build: |run| if placed_refs_before_fixups_end(run) { (FO4_PLACED_REF_REPAIRS[2].build)(run) } else { Ok(None) },
    },
    conv_world::teleport_doors::PERSIST_PARTNERS,
    RuleFactory {
        name: "fo4_placed:repair_placed_teleport_doors",
        build: |run| if placed_refs_before_fixups_end(run) { (FO4_PLACED_REF_REPAIRS[3].build)(run) } else { Ok(None) },
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn run(source_game: &'static str, target_game: &'static str) -> conv_core::engine::RunContext<'static> {
        conv_core::engine::RunContext { source_game, target_game, ..Default::default() }
    }

    /// Every non-FO76 `*:fo4` pair runs each shared repair after its fixups; FO76 runs them post-copy.
    #[test]
    fn shared_placed_ref_repairs_run_after_fixups_for_every_other_fo4_pair() {
        for source in ["fnv", "fo3", "skyrimse", "oblivion", "starfield"] {
            for factory in AFTER_FIXUPS {
                assert!((factory.build)(&run(source, "fo4")).unwrap().is_some(), "{source}: {}", factory.name);
            }
        }
        for factory in AFTER_FIXUPS {
            assert!((factory.build)(&run("fo76", "fo4")).unwrap().is_none(), "fo76: {}", factory.name);
            assert!((factory.build)(&run("fo4", "starfield")).unwrap().is_none(), "fo4:starfield: {}", factory.name);
        }
        let shared_after = AFTER_FIXUPS.iter().filter(|f| f.name.starts_with("fo4_placed:"));
        for (shared, after) in FO4_PLACED_REF_REPAIRS.iter().zip(shared_after) {
            assert!((shared.build)(&run("fo76", "fo4")).unwrap().is_some(), "{}", shared.name);
            assert_eq!(after.name.strip_prefix("fo4_placed:"), Some(shared.name));
            assert!(REPAIR_PASSES.iter().any(|(name, factory)| *name == shared.name && factory.name == shared.name), "{}", shared.name);
        }
    }
}
