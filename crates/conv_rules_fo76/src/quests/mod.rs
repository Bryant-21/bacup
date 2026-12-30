//! Quests, dialogue and VMAD.

mod alias_created_loc_ref_types;
mod broadcast_scenes_radio;
mod carry_fo76_vanilla_info_conditions;
mod common;
mod drop_orphan_quest_event_scope;
mod event_fragment_scripts;
mod expedition_mission_rewards;
pub(crate) mod expedition_tasks;
mod gate_event_quest_barks;
mod holotape_listener;
mod holotape_scenes_radio;
mod list_questions_once;
mod pack_templates;
mod pad_scene_dialogue_topics;
mod quest_completion_rewards;
mod quest_completion_xp;
mod quest_script;
mod quest_start_keyword;
mod quest_conditions;
mod quest_terminal_menus;
mod quest_timers;
pub mod quest_variables;
mod radio_scene_properties;
mod scene_npc_speakers;
mod scene_phase_stages;
mod scene_replies;
mod rewards;
pub mod sweep_c;
mod vmad_refs;
mod water_sampler;

use conv_core::engine::RuleFactory;

pub use vmad_refs::REPAIR_DANGLING_VMAD_REFS;
pub(crate) use common::reintern_lstrings;
pub use event_fragment_scripts::{CAST_QUEST_FRAGMENT_SCRIPTS, EVENT_QUEST_FRAGMENT_SCRIPTS};
pub use holotape_listener::{FACTORY as ATTACH_HOLOTAPE_STAGE_LISTENER, source_locals as holotape_listener_source_locals};
pub use radio_scene_properties::FACTORY as REPAIR_RADIO_SCENE_PROPERTIES;
pub use holotape_scenes_radio::FACTORY as CONVERT_HOLOTAPE_SCENES_TO_RADIO;

pub const FACTORIES: &[RuleFactory] = &[
    quest_completion_xp::FACTORY,
    quest_completion_rewards::FACTORY,
    expedition_mission_rewards::FACTORY,
    expedition_tasks::FACTORY,
    quest_timers::FACTORY,
    quest_start_keyword::FACTORY,
    quest_variables::FACTORY,
    pack_templates::FACTORY,
    sweep_c::FACTORY,
    sweep_c::ALLA_KEYWORDS,
    drop_orphan_quest_event_scope::FACTORY,
    gate_event_quest_barks::FACTORY,
    carry_fo76_vanilla_info_conditions::FACTORY,
    REPAIR_RADIO_SCENE_PROPERTIES,
    CONVERT_HOLOTAPE_SCENES_TO_RADIO,
    scene_npc_speakers::FACTORY,
    list_questions_once::FACTORY,
    scene_replies::FACTORY,
    broadcast_scenes_radio::FACTORY,
    scene_phase_stages::FACTORY,
    alias_created_loc_ref_types::FACTORY,
    pad_scene_dialogue_topics::FACTORY,
    water_sampler::FACTORY,
    quest_terminal_menus::FACTORY,
    event_fragment_scripts::FACTORY,
];

const OBJECT_ID: u32 = 0x00FF_FFFF;

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}
