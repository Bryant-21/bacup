//! FO76 -> FO4 translator rules: pre/post hooks on raw records, filling the driver's `pre` and `post` slots.
//!
//! The hooks run in one fixed order ([`PRE_ORDER`], [`POST_ORDER`]); each sub-lane registers its hooks by
//! name and [`hooks`] puts them in that order. Lanes: `A` quests, dialogue, conditions, VMAD (here); `B`
//! items, weapons, OMOD, leveled lists; `C` world, actors, misc.

pub mod actors;
pub mod conditions;
pub mod dialogue;
pub mod fields;
pub mod furniture;
pub mod gate;
pub mod interior_identities;
pub mod items;
pub mod lane_c;
pub mod leveled_lists;
pub mod lights;
pub mod object_mods;
pub mod object_template;
pub mod packages;
pub mod places;
pub mod quest_vmad;
pub mod quests;
pub mod seed;
pub mod strings;

use conv_translate::driver::{Cand, Hooks, Step};
use conv_translate::world::{Outcome, World};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    A,
    B,
    C,
}

pub const PRE_ORDER: &[(&str, Lane)] = &[
    ("lower_repair_kits", Lane::B),
    ("normalize_weapon_cone_force", Lane::B),
    ("normalize_workshop_power_connection_keyword", Lane::C),
    ("route_skip_havok_misc_to_static_model", Lane::C),
    ("strip_bee_swarm_ant_limb_replacements", Lane::C),
    ("drop_lunchbox_reward_area_effect", Lane::B),
    ("inline_fo76_condition_forms", Lane::A),
    ("name_weathers_with_keyword", Lane::A),
    ("normalize_player_objective_conditions", Lane::A),
    ("adapt_mtns01_crafting_aliases", Lane::A),
    ("normalize_fo76_get_is_player_conditions", Lane::A),
    ("normalize_fo76_editor_location_has_keyword_conditions", Lane::A),
    ("normalize_child_underarmor_slots", Lane::C),
    ("normalize_arma_upper_body_skin_slots", Lane::C),
    ("materialize_inherited_object_template", Lane::C),
    ("normalize_chinese_stealth_arma_pipboy_slot", Lane::C),
    ("start_actor_values_at_their_lower_limit", Lane::C),
    ("name_nameless_keywords_and_actor_values", Lane::C),
    ("drop_global_fields", Lane::C),
    ("lower_music_instrument_to_vmad", Lane::C),
    ("strip_unsupported_race_tint_tables", Lane::C),
    ("convert_nif_backed_empty_scol_to_stat", Lane::C),
    ("strip_wrld_runtime_tables", Lane::C),
    ("strip_redundant_omod_target_keywords", Lane::B),
    ("strip_tesla_cannon_receiver_model", Lane::B),
    ("strip_material_omod_models", Lane::B),
    ("normalize_npc_perk_entries", Lane::C),
    ("normalize_npc_raw_form_refs", Lane::C),
    ("carry_remapped_race_spells", Lane::C),
    ("scale_actors_to_their_fo76_level_band", Lane::C),
    ("normalize_cont_raw_form_refs", Lane::C),
    ("normalize_info_response_flags", Lane::A),
    ("strip_info_editor_id", Lane::A),
    ("strip_orphan_term_conditions", Lane::C),
    ("normalize_refr_map_marker_tnam", Lane::C),
    ("rename_furniture_marker_parameters", Lane::C),
    ("inherit_storm_cell_fog_from_fo4_template", Lane::C),
    ("inherit_ambient_light_for_unlit_fo76_cells", Lane::C),
    ("scale_cell_fog_color_by_source_imagespace", Lane::C),
    ("strip_zero_health_cont_destructibles", Lane::C),
    ("normalize_explosive_mstt_destruction_flags", Lane::C),
    ("normalize_note_scene_ref", Lane::C),
    ("convert_innr_filter_to_fo4_target", Lane::B),
    ("convert_txst_decal_data_to_fo4_layout", Lane::C),
    ("normalize_fo76_watr", Lane::C),
    ("convert_mgef_data_to_fo4_layout", Lane::B),
    ("normalize_perk_function_parameters", Lane::B),
    ("carry_book_cant_be_taken", Lane::B),
    ("normalize_scen_headtracking_aliases", Lane::A),
    ("apply_scen_speaker_overrides", Lane::A),
    ("normalize_wayward_blueprint_package_completion", Lane::A),
    ("adapt_emote_idle", Lane::C),
    ("normalize_scen_player_dialogue_choices", Lane::A),
    ("convert_fo76_leveled_list_entries", Lane::B),
    ("convert_or_drop_cell_combined_reference_index", Lane::C),
    ("convert_qust_data_to_fo4_dnam", Lane::A),
    ("adapt_fishing_quest_aliases", Lane::A),
    ("adapt_direct_start_quest_aliases", Lane::A),
    ("strip_qust_runtime_scopes", Lane::A),
    ("normalize_re_alias_vmad_properties", Lane::A),
    ("normalize_placed_default_ref_properties", Lane::A),
    ("normalize_w05_perk_fragment_vmad", Lane::A),
    ("normalize_w05_quest_distance_script", Lane::A),
    ("translate_weather_volumetric_lighting", Lane::C),
];

pub const POST_ORDER: &[(&str, Lane)] = &[
    ("dedupe_mapped_keyword_arrays", Lane::B),
    ("rewrite_fo76_font_aliases_in_record", Lane::C),
    ("ensure_anio_unload_event", Lane::C),
    ("strip_wsbunker_intercom_radio", Lane::C),
    ("drop_fo4_incompatible_conditions", Lane::A),
    ("normalize_workshop_cobj", Lane::B),
    ("convert_mgef_data_to_fo4_layout", Lane::B),
    ("normalize_perk_entry_layout", Lane::B),
    ("drop_mstt_omod_data", Lane::B),
    ("strip_invalid_object_mod_properties", Lane::B),
    ("zero_armor_template_include_indices", Lane::B),
    ("normalize_omod_material_swap_functions", Lane::B),
    ("retarget_power_armor_paint_attach_point", Lane::B),
    ("expose_power_armor_paint_slot", Lane::B),
    ("repair_liberator_body_omod_attach_point", Lane::B),
    ("ensure_liberator_race_armor_attach_slot", Lane::B),
    ("normalize_npc_raw_form_refs", Lane::C),
    ("normalize_rd01_assassin_combat_style", Lane::C),
    ("fill_vanilla_aggro_radii", Lane::C),
    ("ensure_w05_nuke_reaction_base_outfit", Lane::C),
    ("convert_or_drop_region_objects", Lane::C),
    ("map_fo76_fallback_package_procedure", Lane::C),
    ("normalize_fo76_pack_procedure_tree", Lane::C),
    ("strip_fo76_only_subrecord_tails", Lane::C),
    ("normalize_idlm_flags", Lane::C),
    ("ensure_default_one_state_activator_animation", Lane::C),
    ("drop_furniture_workbench_data_without_bench_type", Lane::C),
    ("strip_workbench_destructibles", Lane::C),
    ("harden_raider_camp_pipe", Lane::C),
    ("ensure_power_armor_furniture_vmad", Lane::C),
    ("ensure_workbench_script_vmad", Lane::C),
    ("strip_term_looping_sound_snam", Lane::C),
    ("clear_invalid_furniture_active_marker_bits", Lane::C),
    ("ensure_terminal_player_path_keyword", Lane::C),
    ("ensure_light_radius", Lane::C),
    ("normalize_light_data_for_fo4", Lane::C),
    ("normalize_cage_bulb_gobo_light_for_fo4", Lane::C),
    ("ensure_light_fade_value", Lane::C),
    ("translate_weather_visual_effect", Lane::C),
    ("ensure_flora_ingredient_production", Lane::B),
    ("repair_radshield_recipe_workbench", Lane::B),
    ("normalize_vending_machine_vendor_faction", Lane::C),
    ("sell_everything_without_vendor_buy_sell_list", Lane::C),
    ("normalize_model_paths", Lane::C),
    ("normalize_boss_sound_paths", Lane::C),
];

pub type Named = Vec<(&'static str, Step)>;

fn h(f: impl Fn(&World, &mut Cand) -> Outcome + Send + Sync + 'static) -> Step {
    Box::new(f)
}

pub fn lane_a_pre(world: &World) -> Named {
    let catalog = std::sync::Arc::new(conditions::ConditionForms::from_source(world));
    let weathers = conditions::WeatherKeywords::from_source(world);
    vec![
        ("inline_fo76_condition_forms", h(move |w, c| conditions::inline_condition_forms(w, &catalog, c))),
        ("name_weathers_with_keyword", h(move |_, c| conditions::name_weathers_with_keyword(&weathers, c))),
        ("normalize_player_objective_conditions", h(conditions::normalize_player_objective_conditions)),
        ("adapt_mtns01_crafting_aliases", h(quests::adapt_mtns01_crafting_aliases)),
        ("normalize_fo76_get_is_player_conditions", h(conditions::normalize_fo76_get_is_player_conditions)),
        ("normalize_fo76_editor_location_has_keyword_conditions", h(conditions::normalize_fo76_editor_location_has_keyword_conditions)),
        ("normalize_info_response_flags", h(dialogue::normalize_info_response_flags)),
        ("strip_info_editor_id", h(dialogue::strip_info_editor_id)),
        ("normalize_scen_headtracking_aliases", h(dialogue::normalize_scen_headtracking_aliases)),
        ("apply_scen_speaker_overrides", h(dialogue::apply_scen_speaker_overrides)),
        ("normalize_wayward_blueprint_package_completion", h(dialogue::normalize_wayward_blueprint_package_completion)),
        ("normalize_scen_player_dialogue_choices", h(dialogue::normalize_scen_player_dialogue_choices)),
        ("convert_qust_data_to_fo4_dnam", h(quests::convert_qust_data_to_fo4_dnam)),
        ("adapt_fishing_quest_aliases", h(quests::adapt_fishing_quest_aliases)),
        ("adapt_direct_start_quest_aliases", h(quests::adapt_direct_start_quest_aliases)),
        ("strip_qust_runtime_scopes", h(quests::strip_qust_runtime_scopes)),
        ("normalize_re_alias_vmad_properties", h(quest_vmad::normalize_re_alias_vmad_properties)),
        ("normalize_placed_default_ref_properties", h(quest_vmad::normalize_placed_default_ref_properties)),
        ("normalize_w05_perk_fragment_vmad", h(quest_vmad::normalize_w05_perk_fragment_vmad)),
        ("normalize_w05_quest_distance_script", h(quest_vmad::normalize_w05_quest_distance_script)),
    ]
}

pub fn lane_a_post(_world: &World) -> Named {
    vec![("drop_fo4_incompatible_conditions", h(conditions::drop_fo4_incompatible_conditions))]
}

pub fn lane_b_pre(_world: &World) -> Named {
    vec![
        ("lower_repair_kits", h(items::lower_repair_kits)),
        ("normalize_weapon_cone_force", h(items::normalize_weapon_cone_force)),
        ("drop_lunchbox_reward_area_effect", h(items::drop_lunchbox_reward_area_effect)),
        ("strip_redundant_omod_target_keywords", h(object_mods::strip_redundant_omod_target_keywords)),
        ("strip_tesla_cannon_receiver_model", h(object_mods::strip_tesla_cannon_receiver_model)),
        ("strip_material_omod_models", h(object_mods::strip_material_omod_models)),
        ("convert_innr_filter_to_fo4_target", h(items::convert_innr_filter_to_fo4_target)),
        ("convert_mgef_data_to_fo4_layout", h(items::convert_mgef_data_to_fo4_layout)),
        ("normalize_perk_function_parameters", h(items::normalize_perk_function_parameters)),
        ("carry_book_cant_be_taken", h(items::carry_book_cant_be_taken)),
        ("convert_fo76_leveled_list_entries", h(leveled_lists::convert_fo76_leveled_list_entries)),
    ]
}

pub fn lane_b_post(_world: &World) -> Named {
    vec![
        ("dedupe_mapped_keyword_arrays", h(object_mods::dedupe_mapped_keyword_arrays)),
        ("normalize_workshop_cobj", h(items::normalize_workshop_cobj)),
        ("convert_mgef_data_to_fo4_layout", h(items::convert_mgef_data_to_fo4_layout)),
        ("normalize_perk_entry_layout", h(items::normalize_perk_entry_layout)),
        ("drop_mstt_omod_data", h(object_mods::drop_mstt_omod_data)),
        ("strip_invalid_object_mod_properties", h(object_mods::strip_invalid_object_mod_properties)),
        ("zero_armor_template_include_indices", h(object_mods::zero_armor_template_include_indices)),
        ("normalize_omod_material_swap_functions", h(object_mods::normalize_omod_material_swap_functions)),
        ("retarget_power_armor_paint_attach_point", h(object_mods::retarget_power_armor_paint_attach_point)),
        ("expose_power_armor_paint_slot", h(object_mods::expose_power_armor_paint_slot)),
        ("repair_liberator_body_omod_attach_point", h(object_mods::repair_liberator_body_omod_attach_point)),
        ("ensure_liberator_race_armor_attach_slot", h(object_mods::ensure_liberator_race_armor_attach_slot)),
        ("ensure_flora_ingredient_production", h(items::ensure_flora_ingredient_production)),
        ("repair_radshield_recipe_workbench", h(items::repair_radshield_recipe_workbench)),
    ]
}

pub fn in_order(order: &[(&str, Lane)], named: Named) -> Vec<Step> {
    let mut slots: Vec<Option<Step>> = order.iter().map(|_| None).collect();
    for (name, step) in named {
        let at = order.iter().position(|(n, _)| *n == name).unwrap_or_else(|| panic!("{name} is not an FO76 hook"));
        assert!(slots[at].replace(step).is_none(), "{name} registered twice");
    }
    slots.into_iter().flatten().collect()
}

pub fn hooks(world: &World) -> Hooks {
    let (mut pre, mut post) = (lane_a_pre(world), lane_a_post(world));
    pre.extend(lane_b_pre(world));
    post.extend(lane_b_post(world));
    pre.extend(lane_c::lane_c_pre(world));
    post.extend(lane_c::lane_c_post(world));
    Hooks { pre: in_order(PRE_ORDER, pre), post: in_order(POST_ORDER, post), ..Hooks::default() }
}
