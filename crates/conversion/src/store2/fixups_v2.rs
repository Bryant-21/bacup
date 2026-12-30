//! Canonical fixup segment plan, the ordered fixup source of truth for regen. Each fixup is fused into a sweep or
//! runs as a single-fixup segment through the registry mechanics (scope skips, `applies_to_session`, convergence,
//! worklist overrides).

use crate::fixups::Fixup;
use crate::store2::visitor::{RecordVisitor, Sweep};

use crate::fixups::assign_legacy_worldspace_music::AssignLegacyWorldspaceMusicFixup;
use crate::fixups::harvest_modt::HarvestModtFixup;
use crate::fixups::ltex_txst_synth::LtexTxstSynthFixup;
use crate::fixups::synthesize_legacy_music::SynthesizeLegacyMusicFixup;


pub enum Segment {
    Sweep(&'static str, fn() -> Vec<Box<dyn RecordVisitor>>),
    Fixup(fn() -> Box<dyn Fixup>),
    /// A `conv_core` rule set run on the raw target (`crate::rules_bridge`).
    Rules(conv_core::engine::RuleFactory),
}

impl Segment {
    pub fn fixup_names(&self) -> Vec<&'static str> {
        match self {
            Segment::Sweep(_, make) => make().iter().map(|v| v.name()).collect(),
            Segment::Fixup(make) => vec![make().name()],
            Segment::Rules(factory) => vec![factory.name],
        }
    }

    pub fn build_sweep(&self) -> Option<Sweep> {
        match self {
            Segment::Sweep(label, make) => Some(Sweep {
                label,
                visitors: make(),
            }),
            Segment::Fixup(_) | Segment::Rules(_) => None,
        }
    }
}

/// The `conv_rules_fo76` rule set named `name`, which keeps the name of the fixup or sweep it replaced.
fn fo76(name: &str) -> Segment {
    Segment::Rules(conv_rules_fo76::find(name).unwrap_or_else(|| panic!("no conv_rules_fo76 rule set {name}")))
}

/// One entry per fixup, in execution order.
pub fn build_default_segment_plan() -> Vec<Segment> {
    vec![
        fo76("apply_weapon_sound_defaults"),
        fo76("sweep@3"),
        fo76("inject_cobjs_for_omods"),
        fo76("resolve_addon_node_indices"),
        Segment::Rules(conv_rules_fo76::placed_world::PRESERVE_PACKIN_STORAGE_CELLS),
        fo76("repair_quest_completion_xp"),
        fo76("repair_quest_completion_rewards"),
        fo76("repair_expedition_mission_rewards"),
        // Its quests need the wave catalog, the variables and the VMAD sweep below.
        fo76("split_fo76_expedition_tasks"),
        fo76("materialize_fo76_local_encounter_waves"),
        // Reads source WAVE and QUST VMAD, so before the VMAD sweep that nulls catalog forms that did not survive.
        fo76("attach_fo76_encounter_wave_catalog"),
        fo76("attach_fo76_quest_timers"),
        fo76("attach_fo76_quest_start_keyword"),
        fo76("attach_fo76_quest_variables"),
        fo76("fill_fo76_vault_status_token"),
        Segment::Fixup(|| Box::new(LtexTxstSynthFixup)),
        Segment::Fixup(|| Box::new(SynthesizeLegacyMusicFixup)),
        Segment::Fixup(|| Box::new(AssignLegacyWorldspaceMusicFixup)),
        Segment::Rules(conv_rules_fo76::music_sound::COMBAT_MUSIC),
        Segment::Rules(conv_rules_fo76::music_sound::ENEMY_MUSIC_KEYWORDS),
        fo76("bridge_fo76_power_armor_paint_slots"),
        Segment::Rules(conv_rules_fo76::placed_world::CLEAR_INTERIOR_HAND_CHANGED),
        fo76("_sweep_unmapped_formkeys"),
        Segment::Rules(conv_rules_fo76::placed_world::REWRITE_RAW_LCTN_FORMIDS),
        Segment::Rules(conv_rules_fo76::placed_world::REWRITE_RAW_WRLD_LARGE_REFS),
        fo76("rewrite_raw_object_template_formids"),
        fo76("bridge_fo76_weapon_object_templates"),
        fo76("preserve_fo76_aim_models"),
        fo76("sweep@12"),
        // Before FlattenOmodIncludes, so the parent rows it inlines are already converted.
        fo76("normalize_fo76_omod_properties"),
        fo76("grant_fo76_omod_perks"),
        fo76("flatten_omod_includes"),
        // After the flatten, which gives each backpack skin its parent layout's AddonIndex.
        fo76("give_fo76_backpack_skin_layouts"),
        // After the flatten, which would inline nothing here but must not see the new OMODs as parents.
        fo76("move_npc_template_properties_to_omods"),
        fo76("normalize_fo76_pack_templates"),
        Segment::Rules(conv_rules_fo76::sky_weather::NORMALIZE_FO76_WEATHER),
        Segment::Rules(conv_rules_legacy::sky_weather::PROJECT_WEATHER_IMAGE_SPACES),
        Segment::Fixup(|| {
            Box::new(crate::fixups::normalize_light_radii::NormalizeStarfieldLightRadiiFixup)
        }),
        fo76("apply_fo76_workshop_catalog"),
        fo76("mark_shelter_workshop_surfaces"),
        // After the catalog, whose expanded recipes name each variant directly.
        fo76("mark_workshop_resource_objects"),
        // Reads the source RESO records, so before the VMAD sweep that validates the script properties it attaches.
        fo76("attach_fo76_camp_collectors"),
        fo76("sync_armo_hand_slots_from_addons"),
        fo76("expand_arma_races_from_armor_race"),
        fo76("materialize_legacy_npc_outfits"),
        // After the race expansion (the frame pieces' add-ons keep the vanilla race list) and after the outfits
        // (an NPC wearing a suit stands in its frame).
        fo76("legacy_frame_power_armor"),
        fo76("repair_fo76_ingestible_effects"),
        fo76("resolve_fo76_magic_effect_globals"),
        fo76("attach_fo76_furniture_buffs"),
        fo76("legendary_perks"),
        fo76("player_ghoul"),
        fo76("drop_fo76_foreign_perk_entry_points"),
        fo76("complete_fo76_material_swap_extensions"),
        fo76("_fix_invalid_target_formkeys"),
        fo76("validate_reference_target_types"),
        fo76("sweep@17"),
        Segment::Rules(conv_rules_fo76::music_sound::SCENE_SOUND_REFS),
        fo76("null_dangling_own_plugin_refs"),
        fo76("sweep-C@20-22"),
        fo76("null_invalid_qust_alla_keywords"),
        // After the sweep above: reads the final SMQN set.
        fo76("drop_orphan_quest_event_scope"),
        // After the fixup above: reads each quest's final StartGameEnabled bit, which that pass clears. Earlier,
        // barks of a quest about to become non-autostart stay ungated.
        fo76("gate_event_quest_barks"),
        // After the raw-FormID rewrite passes and the condition sweep (they would read its FO4 rows as FO76 FormIDs)
        // and after the bark gate (it would treat its non-autostart master quests as FO76-owned).
        fo76("carry_fo76_vanilla_info_conditions"),
        // After the Story Manager emission and the condition sweep: reads the final SMBN set for the FO76 random-encounter branch.
        fo76("separate_fo76_random_encounters"),
        // Reads the source QUST/LCTN; rewrites the family-chance rows the condition sweep kept.
        fo76("gate_fo76_encounters_on_location_chances"),
        fo76("repair_radio_scene_properties"),
        fo76("convert_holotape_scenes_to_radio"),
        // Reads the source QUST stage notes.
        fo76("restore_scene_phase_stages"),
        // After the condition sweep: it would read the FO4 row as FO76 FormIDs.
        fo76("add_fo76_quest_terminal_menus"),
        // After every pass that rewrites INFO conditions: it compares them and copies them between INFOs.
        fo76("list_fo76_questions_once"),
        // After the rule above: it counts the rows that rule leaves in each menu.
        fo76("answer_earlier_fo76_choices"),
        fo76("recast_player_scene_npc_speakers"),
        fo76("play_broadcast_scenes_on_radio"),
        // Reads the QUST/DIAL records the FNV legacy-scripting phase wrote, so it runs among the fixups.
        Segment::Rules(conv_rules_legacy::radio::WIRE_RADIO_STATIONS),
        // Reads the NPC_ VTCKs and the topics the FNV legacy-scripting phase wrote, and the source notes.
        Segment::Rules(conv_rules_legacy::holotapes::WIRE_HOLOTAPES),
        // Read the dialogue menu and NPC_ VMADs the FNV legacy-scripting phase wrote.
        Segment::Rules(conv_rules_legacy::speech::WIRE_SPEECH_CHALLENGES),
        // conv_rules_legacy::companions::WIRE_COMPANIONS runs in execute_creature_corpus: creature companions are NPC_s only from there on.
        Segment::Rules(conv_core::rules::starter_quests::DISABLE_STARTER_AUTOSTART),
        // After the dangling-ref sweeps, which can null an impact's texture set.
        Segment::Rules(conv_core::rules::limb_blood::FILL_LIMB_BLOOD_TEXTURE_SETS),
        fo76("drop_untranslatable_loadscreen_records"),
        // After the drop above, so a dropped loading screen gets no transform.
        Segment::Rules(conv_rules_skyrim::loadscreens::PLACE_LOADSCREEN_MODELS),
        Segment::Rules(conv_rules_fo76::sky_weather::FIX_WATER_SPELL_REFS),
        // Before CLEAN and SORT, which clean, order and split the lists it grows.
        Segment::Rules(conv_rules_legacy::fnv_item_pool::MERGE_FNV_ITEM_POOL),
        Segment::Rules(conv_core::rules::leveled_lists::CLEAN),
        fo76("strip_perk_leveled_lists_from_containers"),
        Segment::Rules(conv_core::rules::leveled_lists::RECOVER),
        fo76("remap_nonplayable_armor_to_playable_twin"),
        // Before SynthesizeWeapDataBlocks/InjectWeapExtraData below, so those see the twin an NPC ends up carrying.
        fo76("remap_creature_weapon_to_playable_twin"),
        // After the dangling-ref sweeps above: it prefers the compound layer that already resolves into Fallout4.esm.
        Segment::Rules(conv_rules_fo76::music_sound::STAG_SOUND_REFS),
        Segment::Rules(conv_rules_fo76::music_sound::PROJECTILE_LOOP_SOUNDS),
        fo76("remap_idle_anchor_actions"),
        fo76("strip_orphan_race_properties"),
        fo76("flatten_npc_property_curves"),
        fo76("flatten_expl_damage_curves"),
        fo76("flatten_armo_damage_curves"),
        fo76("synthesize_weap_data_blocks"),
        fo76("inject_weap_extra_data"),
        fo76("filter_non_vanilla_races_for_weapon_roots"),
        fo76("generate_additive_races"),
        fo76("flatten_nested_traits_lvlns"),
        fo76("materialize_leveled_template_npcs"),
        fo76("materialize_inherited_npc_object_templates"),
        // After the two materialize passes above: the NPCs they realize inherit ACBS verbatim, `Protected` included.
        fo76("clear_protected_on_hostile_actors"),
        fo76("calm_prey_animals"),
        fo76("inject_human_npc_head_parts"),
        fo76("strip_invalid_npc_face_morphs"),
        fo76("fix_creature_npc_records"),
        fo76("normalize_creature_lvln_template_chains"),
        fo76("fix_creature_weapons_and_records"),
        fo76("fix_creature_race_records"),
        fo76("retarget_moleminer_movement_speeds"),
        fo76("normalize_movement_type_names"),
        fo76("augment_creature_factions"),
        fo76("nullify_creature_death_items"),
        fo76("bind_creature_scripts"),
        fo76("script_mannequins"),
        fo76("strip_creature_subgraph_additive_race"),
        fo76("fix_creature_weapon_fire_seconds"),
        fo76("sweep@41"),
        fo76("fix_subcreature_skeleton_paths"),
        fo76("inject_required_child_blocks"),
        // All three scan COBJ on the decoded lane, so they fuse; after ApplyFo76WorkshopCatalogFixup, whose BNAM stamp the filter strip reads.
        fo76("sweep@49"),
        // Last, after every NPC materialization pass: those can mint new base records, and each inherits the FO76 FTYP this pass removes.
        fo76("strip_alias_created_base_loc_ref_types"),
        // After NullDanglingOwnPluginRefsFixup (can null a SCEN PTOP and open a gap) and every pass that can add scenes: this one mints the DIALs those gaps need.
        fo76("pad_scene_player_dialogue_topics"),
        Segment::Fixup(|| Box::new(HarvestModtFixup)),
        // After the passes that can retire a template target: an NPC with ACBS template flags and no TPLT has no resolvable RACE and crashes the engine.
        fo76("clear_orphaned_npc_template_flags"),
        fo76("crater_raiders_keep_their_faction"),
        fo76("repair_omod_target_keywords"),
        fo76("give_fo76_omod_armor_world_models"),
        fo76("restore_fo76_omod_recipe_targets"),
        fo76("restore_fo76_plan_learning"),
        fo76("strip_unteachable_fo76_recipes"),
        // After the strip, which tells cut recipes by their missing components.
        fo76("price_free_fo76_workshop_objects"),
        // After the NPC materialization passes, whose leveled lists the lite-ally branches name; reads source FACT/REFR/CONT (placed refs reach the output only after the fixups).
        fo76("normalize_fo76_vendors"),
        // Item-card text for legendary effect OMODs FO76 ships without a description; reads source ENCH/MGEF/PERK/AVIF.
        fo76("describe_fo76_legendary_effects"),
        fo76("attach_fo76_water_sampler"),
        // After every rule that looks for a quest's fragment script in the VMAD header.
        fo76("bind_event_quest_fragment_scripts"),
        Segment::Fixup(|| Box::new(crate::fo76_behaviors::records::PreserveFo76BehaviorsFixup)),
        // Keep source action branches available until their private graph families are cloned.
        fo76("drop_incompatible_player_idles"),
        // Last: every placed ref and every record a placed slot can name exists by now (FO76 runs these post-copy).
        Segment::Rules(crate::world_stages::AFTER_FIXUPS[0]),
        Segment::Rules(crate::world_stages::AFTER_FIXUPS[1]),
        Segment::Rules(crate::world_stages::AFTER_FIXUPS[2]),
        Segment::Rules(crate::world_stages::AFTER_FIXUPS[3]),
        Segment::Rules(crate::world_stages::AFTER_FIXUPS[4]),
        // After the placed-ref repairs, so fixtures and their cells' own lights are final.
        Segment::Rules(conv_rules_legacy::fixture_lights::SYNTHESIZE_FIXTURE_LIGHTS),
        // After the placed-ref repairs too: its hazards sit in their radiation refs' final cells.
        Segment::Rules(conv_rules_legacy::radiation_hazards::CONVERT_LEGACY_RADIATION),
        Segment::Rules(conv_rules_legacy::world_locations::GIVE_WORLDS_LOCATIONS),
        Segment::Rules(conv_world::water_primitives::STRIP_MODELLESS_WATER_TYPES),
        // After every pass that adds, repoints or expands LVLO entries.
        Segment::Rules(conv_core::rules::leveled_lists::SORT),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The plan's rule sets that build for a whole-plugin regen of `source:target` (Fixup segments excluded).
    fn applying_rules(source_game: &str, target_game: &str) -> Vec<&'static str> {
        let dir = std::path::Path::new("missing-extracted-dir");
        let run = conv_core::engine::RunContext {
            source_game,
            target_game,
            source_extracted_dir: Some(dir),
            mod_path: Some(dir),
            whole_plugin: true,
            defer_placed_child_ref_class: true,
            nif_assets: true,
            ..Default::default()
        };
        build_default_segment_plan()
            .iter()
            .filter_map(|s| match s {
                Segment::Rules(f) => (f.build)(&run).unwrap().is_some().then_some(f.name),
                _ => None,
            })
            .collect()
    }

    /// The FO76→FO4 regen's rule list, pinned before the fo4:starfield pair gates: a gate must not drop any of these.
    #[test]
    fn fo76_fo4_runs_the_pinned_rule_list() {
        let expected = [
            "apply_weapon_sound_defaults",
            "sweep@3",
            "inject_cobjs_for_omods",
            "resolve_addon_node_indices",
            "preserve_packin_storage_cells",
            "repair_quest_completion_xp",
            "repair_quest_completion_rewards",
            "repair_expedition_mission_rewards",
            "split_fo76_expedition_tasks",
            "materialize_fo76_local_encounter_waves",
            "attach_fo76_encounter_wave_catalog",
            "attach_fo76_quest_timers",
            "attach_fo76_quest_start_keyword",
            "attach_fo76_quest_variables",
            "fill_fo76_vault_status_token",
            "trim_fo76_combat_music",
            "bridge_fo76_enemy_music_keywords",
            "bridge_fo76_power_armor_paint_slots",
            "clear_interior_hand_changed",
            "_sweep_unmapped_formkeys",
            "rewrite_raw_lctn_formids",
            "rewrite_raw_wrld_large_refs",
            "rewrite_raw_object_template_formids",
            "bridge_fo76_weapon_object_templates",
            "preserve_fo76_aim_models",
            "sweep@12",
            "normalize_fo76_omod_properties",
            "grant_fo76_omod_perks",
            "flatten_omod_includes",
            "give_fo76_backpack_skin_layouts",
            "move_npc_template_properties_to_omods",
            "normalize_fo76_pack_templates",
            "normalize_fo76_weather",
            "apply_fo76_workshop_catalog",
            "mark_shelter_workshop_surfaces",
            "mark_workshop_resource_objects",
            "attach_fo76_camp_collectors",
            "sync_armo_hand_slots_from_addons",
            "expand_arma_races_from_armor_race",
            "repair_fo76_ingestible_effects",
            "resolve_fo76_magic_effect_globals",
            "attach_fo76_furniture_buffs",
            "legendary_perks",
            "player_ghoul",
            "drop_fo76_foreign_perk_entry_points",
            "complete_fo76_material_swap_extensions",
            "_fix_invalid_target_formkeys",
            "validate_reference_target_types",
            "sweep@17",
            "repair_scen_htid_sound_refs",
            "null_dangling_own_plugin_refs",
            "sweep-C@20-22",
            "null_invalid_qust_alla_keywords",
            "drop_orphan_quest_event_scope",
            "gate_event_quest_barks",
            "carry_fo76_vanilla_info_conditions",
            "separate_fo76_random_encounters",
            "gate_fo76_encounters_on_location_chances",
            "repair_radio_scene_properties",
            "convert_holotape_scenes_to_radio",
            "restore_scene_phase_stages",
            "add_fo76_quest_terminal_menus",
            "list_fo76_questions_once",
            "answer_earlier_fo76_choices",
            "recast_player_scene_npc_speakers",
            "play_broadcast_scenes_on_radio",
            "disable_starter_quest_autostart",
            "fill_limb_blood_texture_sets",
            "drop_untranslatable_loadscreen_records",
            "fix_water_spell_refs",
            "clean_leveled_item_entries",
            "strip_perk_leveled_lists_from_containers",
            "recover_fo76_leveled_list_values",
            "remap_nonplayable_armor_to_playable_twin",
            "remap_creature_weapon_to_playable_twin",
            "fix_stag_sound_refs",
            "collapse_projectile_compound_loop_sounds",
            "remap_idle_anchor_actions",
            "strip_orphan_race_properties",
            "flatten_npc_property_curves",
            "flatten_expl_damage_curves",
            "flatten_armo_damage_curves",
            "synthesize_weap_data_blocks",
            "inject_weap_extra_data",
            "filter_non_vanilla_races_for_weapon_roots",
            "generate_additive_races",
            "flatten_nested_traits_lvlns",
            "materialize_leveled_template_npcs",
            "materialize_inherited_npc_object_templates",
            "clear_protected_on_hostile_actors",
            "calm_prey_animals",
            "inject_human_npc_head_parts",
            "strip_invalid_npc_face_morphs",
            "fix_creature_npc_records",
            "normalize_creature_lvln_template_chains",
            "fix_creature_weapons_and_records",
            "fix_creature_race_records",
            "normalize_movement_type_names",
            "augment_creature_factions",
            "nullify_creature_death_items",
            "bind_creature_scripts",
            "script_mannequins",
            "strip_creature_subgraph_additive_race",
            "fix_creature_weapon_fire_seconds",
            "sweep@41",
            "fix_subcreature_skeleton_paths",
            "inject_required_child_blocks",
            "sweep@49",
            "strip_alias_created_base_loc_ref_types",
            "pad_scene_player_dialogue_topics",
            "clear_orphaned_npc_template_flags",
            "crater_raiders_keep_their_faction",
            "repair_omod_target_keywords",
            "give_fo76_omod_armor_world_models",
            "restore_fo76_omod_recipe_targets",
            "restore_fo76_plan_learning",
            "strip_unteachable_fo76_recipes",
            "price_free_fo76_workshop_objects",
            "normalize_fo76_vendors",
            "describe_fo76_legendary_effects",
            "attach_fo76_water_sampler",
            "bind_event_quest_fragment_scripts",
            "drop_incompatible_player_idles",
            "sort_leveled_entries_by_level",
        ];
        assert_eq!(applying_rules("fo76", "fo4"), expected);
    }

    #[test]
    fn fo4_starfield_runs_only_schema_driven_rules() {
        let expected = [
            "sweep@3",
            "inject_cobjs_for_omods",
            "resolve_addon_node_indices",
            // preserve_packin_storage_cells: off, starfield_cells writes every interior cell.
            "_sweep_unmapped_formkeys",
            "rewrite_raw_lctn_formids",
            "rewrite_raw_wrld_large_refs",
            "rewrite_raw_object_template_formids",
            "sweep@12",
            "_fix_invalid_target_formkeys",
            "validate_reference_target_types",
            // null_dangling_own_plugin_refs: runs from starfield_cells, once the placed refs exist.
            "clean_leveled_item_entries",
        ];
        assert_eq!(applying_rules("fo4", "starfield"), expected);
    }

    #[test]
    fn canonical_segment_plan_has_unique_fixup_names() {
        let plan_names: Vec<&str> = build_default_segment_plan()
            .iter()
            .flat_map(|s| s.fixup_names())
            .collect();
        let mut unique = plan_names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            unique.len(),
            plan_names.len(),
            "duplicate fixup name in canonical segment plan"
        );
        assert!(plan_names.contains(&"drop_incompatible_player_idles"));
        assert!(plan_names.contains(&"flatten_nested_traits_lvlns"));
        assert!(plan_names.contains(&"materialize_leveled_template_npcs"));
        assert!(plan_names.contains(&"materialize_inherited_npc_object_templates"));
        assert!(plan_names.contains(&"materialize_legacy_npc_outfits"));
        assert!(plan_names.contains(&"preserve_fo76_aim_models"));
        assert!(
            plan_names
                .iter()
                .position(|name| *name == "materialize_inherited_npc_object_templates")
                < plan_names
                    .iter()
                    .position(|name| *name == "clear_protected_on_hostile_actors")
        );
        assert!(
            plan_names
                .iter()
                .position(|name| *name == "materialize_legacy_npc_outfits")
                < plan_names
                    .iter()
                    .position(|name| *name == "clear_protected_on_hostile_actors")
        );
        assert!(
            plan_names.iter().position(|name| *name == "materialize_legacy_npc_outfits")
                < plan_names.iter().position(|name| *name == "legacy_frame_power_armor"),
            "frame power armor reads the outfits"
        );
        assert!(!plan_names.contains(&"filter_lchar_template_npcs"));
        // HKX post passes run only in the postprocess_havok_assets asset stage.
        for hkx_pass in [
            "inject_animation_names",
            "sanitize_ragdoll_contact_bones",
            "normalize_creature_death_phase",
            "retime_reload_complete_events",
            "normalize_weapon_behavior_contracts",
            "synthesize_weapon_animation_aliases",
        ] {
            assert!(!plan_names.contains(&hkx_pass), "{hkx_pass}");
        }
        assert!(plan_names.contains(&"normalize_creature_lvln_template_chains"));
        assert!(plan_names.contains(&"normalize_fo76_weather"));
        assert!(plan_names.contains(&"apply_fo76_workshop_catalog"));
        assert!(plan_names.contains(&"trim_fo76_combat_music"));
        assert!(
            plan_names
                .iter()
                .position(|name| *name == "rewrite_raw_object_template_formids")
                < plan_names
                    .iter()
                    .position(|name| *name == "carry_fo76_vanilla_info_conditions")
        );
        assert_eq!(
            plan_names
                .iter()
                .position(|name| *name == "bridge_fo76_weapon_object_templates"),
            plan_names
                .iter()
                .position(|name| *name == "rewrite_raw_object_template_formids")
                .map(|index| index + 1)
        );
        assert!(plan_names.contains(&"mark_shelter_workshop_surfaces"));
        assert!(
            plan_names.iter().position(|name| *name == "apply_fo76_workshop_catalog")
                < plan_names.iter().position(|name| *name == "mark_workshop_resource_objects")
        );
        assert!(plan_names.contains(&"repair_quest_completion_xp"));
        assert!(plan_names.contains(&"repair_quest_completion_rewards"));
        assert!(plan_names.contains(&"repair_expedition_mission_rewards"));
        assert!(plan_names.contains(&"repair_fo76_ingestible_effects"));
        assert!(plan_names.contains(&"resolve_fo76_magic_effect_globals"));
        assert!(
            plan_names
                .iter()
                .position(|name| *name == "repair_fo76_ingestible_effects")
                < plan_names
                    .iter()
                    .position(|name| *name == "validate_reference_target_types")
        );
        assert!(
            plan_names
                .iter()
                .position(|name| *name == "resolve_fo76_magic_effect_globals")
                < plan_names
                    .iter()
                    .position(|name| *name == "validate_reference_target_types")
        );
        assert!(
            plan_names
                .iter()
                .position(|name| *name == "repair_quest_completion_rewards")
                < plan_names
                    .iter()
                    .position(|name| *name == "repair_expedition_mission_rewards")
        );
        assert!(plan_names.contains(&"materialize_fo76_local_encounter_waves"));
        assert!(plan_names.contains(&"attach_fo76_encounter_wave_catalog"));
        assert!(plan_names.contains(&"attach_fo76_quest_timers"));
        assert!(plan_names.contains(&"attach_fo76_quest_start_keyword"));
        assert!(plan_names.contains(&"attach_fo76_quest_variables"));
        assert!(plan_names.contains(&"repair_radio_scene_properties"));
    }
}

#[cfg(test)]
mod keystone_tests {
    use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
    use conv_legacy_model::record::{FieldEntry, FieldValue, Record, RecordFlags};
    use crate::run::{RunConfig, RunParams, create_run};
    use crate::session::open_session;
    use conv_legacy_model::sym::StringInterner;
    use crate::game::Game;
    use esp_authoring_core::plugin_runtime::plugin_handle_new_native;
    use smallvec::SmallVec;

    fn rec(
        sig: &str,
        local: u32,
        eid: &str,
        extra: Vec<FieldEntry>,
        interner: &StringInterner,
    ) -> Record {
        let eid_sym = interner.intern(eid);
        let mut fields: SmallVec<[FieldEntry; 8]> = smallvec::smallvec![FieldEntry {
            sig: SubrecordSig::from_str("EDID").unwrap(),
            value: FieldValue::String(eid_sym),
        }];
        fields.extend(extra);
        Record {
            sig: SigCode::from_str(sig).unwrap(),
            form_key: FormKey {
                local,
                plugin: interner.intern("FixupsV2.esp"),
            },
            eid: Some(eid_sym),
            flags: RecordFlags::empty(),
            fields,
            warnings: SmallVec::new(),
        }
    }

    fn bytes_entry(sig: &str, b: Vec<u8>) -> FieldEntry {
        FieldEntry {
            sig: SubrecordSig::from_str(sig).unwrap(),
            value: FieldValue::Bytes(SmallVec::from_vec(b)),
        }
    }

    fn ctda(function_id: u16, param1: u32, param2: u32) -> Vec<u8> {
        let mut b = vec![0u8; 32];
        b[8..10].copy_from_slice(&function_id.to_le_bytes());
        b[12..16].copy_from_slice(&param1.to_le_bytes());
        b[16..20].copy_from_slice(&param2.to_le_bytes());
        b
    }

    /// Seed records that exercise sweeps @1, @3, @17, sweep-C and the skip paths of the single-fixup segments.
    fn seed_target(handle: u64) {
        let interner = StringInterner::new();
        let mut session = open_session(handle, None).expect("session");
        let schema = session.schema().expect("schema");
        let records = vec![
            rec(
                "WEAP",
                0x801,
                "WeapZeroSounds",
                vec![bytes_entry("DNAM", vec![0u8; 105])],
                &interner,
            ),
            rec(
                "FACT",
                0x802,
                "FactA",
                vec![bytes_entry("XNAM", {
                    let mut b = Vec::new();
                    b.extend_from_slice(&0x003B_A686u32.to_le_bytes()); // unknown → pruned
                    b.extend_from_slice(&[0u8; 8]);
                    b
                })],
                &interner,
            ),
            rec("KYWD", 0x900, "GoodKW", vec![], &interner),
            rec(
                "QUST",
                0x803,
                "TripleQust",
                vec![
                    bytes_entry("CTDA", ctda(576, 0, 0)),
                    bytes_entry("ALST", 1u32.to_le_bytes().to_vec()),
                    bytes_entry("ALLA", {
                        let mut b = Vec::new();
                        b.extend_from_slice(&0x0002_FD66u32.to_le_bytes());
                        b.extend_from_slice(&1i32.to_le_bytes());
                        b
                    }),
                ],
                &interner,
            ),
            rec(
                "IDLE",
                0x804,
                "IdleDangling",
                vec![bytes_entry("ANAM", 0x0000_0999u32.to_le_bytes().to_vec())],
                &interner,
            ),
        ];
        for r in records {
            session.add_record(r, schema.as_ref(), &interner).unwrap();
        }
    }

    fn run_fixups_v2_with_timings() -> (Vec<(String, u32)>, Vec<crate::phase::TimingRow>) {
        let source = plugin_handle_new_native("SeventySix.esm", Some("fo76")).unwrap();
        let target = plugin_handle_new_native("FixupsV2.esp", Some("fo4")).unwrap();
        seed_target(target);
        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "FixupsV2.esp".into(),
                is_whole_plugin: true,
                ..Default::default()
            },
        })
        .unwrap();
        let reports = owned.with(|run| {
            run.apply_fixups_v2().map_err(crate::run::RunError::from)
        })
        .unwrap();
        let timings = owned.event_tx.drain_timings();
        drop(owned);
        let reports = reports
            .into_iter()
            .map(|(name, r)| (name, r.records_changed))
            .collect();
        (reports, timings)
    }

    #[test]
    fn apply_fixups_v2_times_every_segment_including_no_op_ones() {
        let (reports, timings) = run_fixups_v2_with_timings();
        let segments = crate::store2::fixups_v2::build_default_segment_plan().len();
        assert_eq!(timings.len(), segments, "one row per segment");
        let field = |row: &crate::phase::TimingRow, key: &str| row.fields.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        assert!(timings.iter().all(|row| row.name.starts_with("fixup:") && field(row, "parent") == Some(serde_json::json!("apply_fixups"))));
        assert!(timings.iter().all(|row| field(row, "session_cache_build_seconds").is_some_and(|v| v.is_f64())));
        let changed: u64 = timings.iter().filter_map(|row| field(row, "changed")?.as_u64()).sum();
        assert_eq!(changed, reports.iter().map(|(_, n)| u64::from(*n)).sum::<u64>());
        assert!(timings.iter().any(|row| field(row, "changed") == Some(serde_json::json!(0))), "no-op segments still get a row");
    }
}
