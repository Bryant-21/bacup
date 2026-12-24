//! FO76 advances some quests when a holotape is played, from code FO4 does not have. Each listed holotape
//! (`NOTE`) gets a `B21:HolotapeStageOnPlay` script that sets the quest stage (several quests on one tape go
//! in `AdditionalStages`). A voice holotape whose scene only that tape names also gets the listener on its
//! `SCEN`, renamed `B21:HolotapeStageOnScene`. The government-drop holotape gets
//! `GQ_DropGovt01HolotapeScript`.

use conv_core::error::ConversionError;
use conv_codecs::vmad::{Member, Script, Value, Vmad};
use conv_codecs::{Codec, Game};
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Plugin, Rec, Sub};
use conv_core::world::{FormKey, World};

use crate::decoded::Decoder;
use crate::encounter::vmad::{AttachResult, VERSION, OBJECT_FORMAT, attach_bytes, object, property, script};

pub const FACTORY: RuleFactory = RuleFactory { name: "attach_fo76_holotape_stage_listener", build };

const SOURCE_PLUGIN: &str = "SeventySix.esm";
const SCRIPT_NAME: &str = "B21:HolotapeStageOnPlay";
const SCENE_SCRIPT_NAME: &str = "B21:HolotapeStageOnScene";
const GOVERNMENT_DROP_SCRIPT_NAME: &str = "GQ_DropGovt01HolotapeScript";
const GOVERNMENT_DROP_QUEST_LOCAL: u32 = 0x006F3C;
const GOVERNMENT_DROP_TAPE_LOCAL: u32 = 0x015B14;
const GOVERNMENT_DROP_FLAG_LOCAL: u32 = 0x006F41;
const GOVERNMENT_DROP_KEYWORD_LOCAL: u32 = 0x0072C0;
const GOVERNMENT_DROP_QUEST_EDITOR_ID: &str = "GQ_DropGovtIntro";
const GOVERNMENT_DROP_TAPE_EDITOR_ID: &str = "GQ_DropGovtHolotape";
const GOVERNMENT_DROP_FLAG_EDITOR_ID: &str = "GQ_DropGovt01Flag";
const GOVERNMENT_DROP_KEYWORD_EDITOR_ID: &str = "GQ_DropGovtIntroKeyword";

#[derive(Clone, Copy)]
struct ListenerSpec {
    slug: &'static str,
    quest_local: u32,
    tape_local: u32,
    quest_editor_id: &'static str,
    tape_editor_id: &'static str,
    prereq_stage: i32,
    stage_to_set: i32,
    turn_off_stage: i32,
}

const LISTENER_SPECS: &[ListenerSpec] = &[
    ListenerSpec {
        slug: "ac_sq01_hells_eagles",
        quest_local: 0x73BAFC,
        tape_local: 0x73BB19,
        quest_editor_id: "AC_SQ01_HellsEagles",
        tape_editor_id: "AC_SQ01_HellsEagles_Investigation01_Holotape",
        prereq_stage: 200,
        stage_to_set: 300,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "tw007_coldcase_otis_mail",
        quest_local: 0x2C460C,
        tape_local: 0x07D8BD,
        quest_editor_id: "TW007_ColdCase",
        tape_editor_id: "TW007_SecurityHolotape_OtisMail",
        prereq_stage: 300,
        stage_to_set: 375,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "tw007_coldcase_tracker_removed",
        quest_local: 0x2C460C,
        tape_local: 0x07D8BE,
        quest_editor_id: "TW007_ColdCase",
        tape_editor_id: "TW007_SecurityHolotape_TrackerRemoved",
        prereq_stage: 300,
        stage_to_set: 350,
        turn_off_stage: -1,
    },
    // Strange Bedfellows: FO76 set 820/830 from player-alias holotape events
    // that FO4 never delivers to the player; the tapes only exist from 700.
    ListenerSpec {
        slug: "w05_mq_101p_a_david_meeting",
        quest_local: 0x3FBC0D,
        tape_local: 0x41B848,
        quest_editor_id: "W05_MQ_101P_A",
        tape_editor_id: "W05_MQ_101P_A_DavidHolotapeMeeting",
        prereq_stage: 800,
        stage_to_set: 820,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "w05_mq_101p_a_david_tessa",
        quest_local: 0x3FBC0D,
        tape_local: 0x41B849,
        quest_editor_id: "W05_MQ_101P_A",
        tape_editor_id: "W05_MQ_101P_A_DavidHolotapeTessa",
        prereq_stage: 800,
        stage_to_set: 830,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "rs01a_camp",
        quest_local: 0x3C4C22,
        tape_local: 0x1389EC,
        quest_editor_id: "RS01A_Contact",
        tape_editor_id: "MQ_Overseer_01A_CAMPHolotape",
        prereq_stage: -1,
        stage_to_set: 200,
        turn_off_stage: 400,
    },
    ListenerSpec {
        slug: "rs01a_camp_completion",
        quest_local: 0x3C4C22,
        tape_local: 0x1389EC,
        quest_editor_id: "RS01A_Contact",
        tape_editor_id: "MQ_Overseer_01A_CAMPHolotape",
        prereq_stage: 1100,
        stage_to_set: 9000,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "rs01a_flatwoods",
        quest_local: 0x3C4C22,
        tape_local: 0x4E49FD,
        quest_editor_id: "RS01A_Contact",
        tape_editor_id: "MQ_Overseer_02_FlatwoodsHolotape",
        prereq_stage: -1,
        stage_to_set: 500,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "rs01b_morgantown",
        quest_local: 0x3C4C23,
        tape_local: 0x4E49F8,
        quest_editor_id: "RS01B_Contact",
        tape_editor_id: "MQ_Overseer_03_MorgantownHQHolotape",
        prereq_stage: -1,
        stage_to_set: 400,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "mtr06_final_exam_briefing",
        quest_local: 0x03363B,
        tape_local: 0x3B7621,
        quest_editor_id: "MTR06_Brigade",
        tape_editor_id: "MTR06_ExaminationBriefing",
        prereq_stage: 50,
        stage_to_set: 55,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "ff05_balance_amy",
        quest_local: 0x01C035,
        tape_local: 0x33F7D2,
        quest_editor_id: "FF05_Balance",
        tape_editor_id: "FF05_Balance_AmyHolotape",
        prereq_stage: -1,
        stage_to_set: 20,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "mtns05_vox_interpreter",
        quest_local: 0x0043A2,
        tape_local: 0x2AB56F,
        quest_editor_id: "MTNS05_Voices",
        tape_editor_id: "MTNS05_VoxInterpreterHolotape",
        prereq_stage: 100,
        stage_to_set: 110,
        turn_off_stage: 200,
    },
    ListenerSpec {
        slug: "mtr05_mother_exam_updates",
        quest_local: 0x06A379,
        tape_local: 0x331C9A,
        quest_editor_id: "MTR05_Mother",
        tape_editor_id: "MTR05_SeniorExamUpdatesHolotape",
        prereq_stage: 50,
        stage_to_set: 55,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "mtnl01_raiders_margie",
        quest_local: 0x045A40,
        tape_local: 0x2EE9B0,
        quest_editor_id: "MTNL01_Raiders",
        tape_editor_id: "MTNL01_MargieHolotape",
        prereq_stage: 405,
        stage_to_set: 406,
        turn_off_stage: 406,
    },
    ListenerSpec {
        slug: "en01_welcometothewhitespringholotape",
        quest_local: 0x0714FE,
        tape_local: 0x283EC8,
        quest_editor_id: "EN01_MQ_Bunker",
        tape_editor_id: "EN01_WelcomeToTheWhitespringHolotape",
        prereq_stage: 200,
        stage_to_set: 250,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "mq_overseer_01_vault76holotape",
        quest_local: 0x0D4D34,
        tape_local: 0x4E49F6,
        quest_editor_id: "76CharGen_ReclamationDay",
        tape_editor_id: "MQ_Overseer_01_Vault76Holotape",
        prereq_stage: -1,
        stage_to_set: 12,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "rsvp03_holotape_camping101",
        quest_local: 0x3A1FE0,
        tape_local: 0x3B32EE,
        quest_editor_id: "RSVP03_Quest",
        tape_editor_id: "RSVP03_Holotape_Camping101",
        prereq_stage: -1,
        stage_to_set: 1100,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "w05_mq_002p_radical_danieltape",
        quest_local: 0x40F5BE,
        tape_local: 0x5895F6,
        quest_editor_id: "W05_MQ_002P_Radical",
        tape_editor_id: "W05_MQ_002P_Radical_DanielTape",
        prereq_stage: 1000,
        stage_to_set: 1220,
        turn_off_stage: 2000,
    },
    ListenerSpec {
        slug: "p01b_lying_shelley01_holotape",
        quest_local: 0x478DD3,
        tape_local: 0x46A386,
        quest_editor_id: "P01B_Lying_01",
        tape_editor_id: "P01B_Lying_Shelley01_Holotape",
        prereq_stage: 200,
        stage_to_set: 300,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "p01b_lying_02_policeholo1",
        quest_local: 0x47F443,
        tape_local: 0x3F0744,
        quest_editor_id: "P01B_Lying_02",
        tape_editor_id: "P01B_Lying_02_PoliceHolo1",
        prereq_stage: -1,
        stage_to_set: 325,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "p01b_lying_02_calvinrecording",
        quest_local: 0x47F443,
        tape_local: 0x3F0745,
        quest_editor_id: "P01B_Lying_02",
        tape_editor_id: "P01B_Lying_02_CalvinRecording",
        prereq_stage: 1100,
        stage_to_set: 1200,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "p01b_lying_02_policeholo2",
        quest_local: 0x47F443,
        tape_local: 0x3F0743,
        quest_editor_id: "P01B_Lying_02",
        tape_editor_id: "P01B_Lying_02_PoliceHolo2",
        prereq_stage: 400,
        stage_to_set: 425,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "rsvp04_holotape_patrol_part4",
        quest_local: 0x50A2ED,
        tape_local: 0x5103C6,
        quest_editor_id: "RSVP04_Quest",
        tape_editor_id: "RSVP04_Holotape_Patrol_Part4",
        prereq_stage: 4000,
        stage_to_set: 4800,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "rsvp04_holotape_patrol_part2",
        quest_local: 0x50A2ED,
        tape_local: 0x5103C4,
        quest_editor_id: "RSVP04_Quest",
        tape_editor_id: "RSVP04_Holotape_Patrol_Part2",
        prereq_stage: 2000,
        stage_to_set: 2800,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "rsvp04_holotape_patrol_part1",
        quest_local: 0x50A2ED,
        tape_local: 0x5103C3,
        quest_editor_id: "RSVP04_Quest",
        tape_editor_id: "RSVP04_Holotape_Patrol_Part1",
        prereq_stage: 1000,
        stage_to_set: 1800,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "rsvp04_holotape_patrol_part3",
        quest_local: 0x50A2ED,
        tape_local: 0x5103C5,
        quest_editor_id: "RSVP04_Quest",
        tape_editor_id: "RSVP04_Holotape_Patrol_Part3",
        prereq_stage: 3000,
        stage_to_set: 3800,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "mom00_damaged_holotape",
        quest_local: 0x345D50,
        tape_local: 0x4E60E3,
        quest_editor_id: "MoM00",
        tape_editor_id: "MoM00DamagedHolotape",
        prereq_stage: 20,
        stage_to_set: 31,
        turn_off_stage: 100,
    },
    ListenerSpec {
        slug: "mom01_initiate",
        quest_local: 0x345D52,
        tape_local: 0x3472FD,
        quest_editor_id: "MoM01",
        tape_editor_id: "MoM01InitiateHolotape",
        prereq_stage: 30,
        stage_to_set: 40,
        turn_off_stage: 100,
    },
    ListenerSpec {
        slug: "mom01_mentor",
        quest_local: 0x345D52,
        tape_local: 0x345D8C,
        quest_editor_id: "MoM01",
        tape_editor_id: "MoM01MentorHolotape",
        prereq_stage: 60,
        stage_to_set: 62,
        turn_off_stage: 100,
    },
    ListenerSpec {
        slug: "mom02_novice",
        quest_local: 0x3472F4,
        tape_local: 0x347307,
        quest_editor_id: "MoM02",
        tape_editor_id: "MoM02NoviceHolotape",
        prereq_stage: 10,
        stage_to_set: 20,
        turn_off_stage: 100,
    },
    ListenerSpec {
        slug: "mom02a_phantom_device",
        quest_local: 0x3472F5,
        tape_local: 0x347313,
        quest_editor_id: "MoM02A",
        tape_editor_id: "MoM02APhantomDeviceHolotape",
        prereq_stage: 20,
        stage_to_set: 30,
        turn_off_stage: 100,
    },
    ListenerSpec {
        slug: "mom02b_blade_of_bastet",
        quest_local: 0x357E7B,
        tape_local: 0x347314,
        quest_editor_id: "MoM02B",
        tape_editor_id: "MoM02BBladeofBastetHolotape",
        prereq_stage: 20,
        stage_to_set: 30,
        turn_off_stage: 100,
    },
    ListenerSpec {
        slug: "mom02c_voice_of_set",
        quest_local: 0x357E7D,
        tape_local: 0x347315,
        quest_editor_id: "MoM02C",
        tape_editor_id: "MoM02CVoiceOfSetHolotape",
        prereq_stage: 20,
        stage_to_set: 30,
        turn_off_stage: 100,
    },
    ListenerSpec {
        slug: "rsvp04_holotape_patrol_part5",
        quest_local: 0x50A2ED,
        tape_local: 0x5103C7,
        quest_editor_id: "RSVP04_Quest",
        tape_editor_id: "RSVP04_Holotape_Patrol_Part5",
        prereq_stage: 5000,
        stage_to_set: 5500,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "moon_sq08_aries_tape06",
        quest_local: 0x6A21E4,
        tape_local: 0x6AA622,
        quest_editor_id: "MOON_SQ08_Aries",
        tape_editor_id: "MOON_SQ08_Aries_Holotape_Scene06_Tape06",
        prereq_stage: -1,
        stage_to_set: 950,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "mom03_seeker",
        quest_local: 0x357E7E,
        tape_local: 0x357FE3,
        quest_editor_id: "MoM03",
        tape_editor_id: "MoM03SeekerHolotape",
        prereq_stage: 20,
        stage_to_set: 30,
        turn_off_stage: 100,
    },
    ListenerSpec {
        slug: "mom03_mission",
        quest_local: 0x357E7E,
        tape_local: 0x357FFA,
        quest_editor_id: "MoM03",
        tape_editor_id: "MoM03MissionHolotape",
        prereq_stage: 40,
        stage_to_set: 50,
        turn_off_stage: 100,
    },
    ListenerSpec {
        slug: "e06_pocketwatch_fathers_goodbye",
        quest_local: 0x599357,
        tape_local: 0x59F728,
        quest_editor_id: "E06_PocketWatch_Holotape_Misc",
        tape_editor_id: "E06_PocketWatch_EarleWilliams_Holotape",
        prereq_stage: -1,
        stage_to_set: 125,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "bs01_mq06_settlers_weapon_demo",
        quest_local: 0x5D1F89,
        tape_local: 0x5DB4F6,
        quest_editor_id: "BS01_MQ06_Settlers",
        tape_editor_id: "BS01_MQ06_Settlers_WeaponDemoTape",
        prereq_stage: 400,
        stage_to_set: 422,
        turn_off_stage: 450,
    },
    ListenerSpec {
        slug: "en01_mission_report",
        quest_local: 0x0714FE,
        tape_local: 0x1A65C5,
        quest_editor_id: "EN01_MQ_Bunker",
        tape_editor_id: "EN01_MissionReportHolotape",
        prereq_stage: -1,
        stage_to_set: 20,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "sfl02_track_randy",
        quest_local: 0x131033,
        tape_local: 0x1849E7,
        quest_editor_id: "SFL02_Track",
        tape_editor_id: "SFL02_Track_RandyHolotape",
        prereq_stage: -1,
        stage_to_set: 1020,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "sfl02_track_nari",
        quest_local: 0x131033,
        tape_local: 0x1849E8,
        quest_editor_id: "SFL02_Track",
        tape_editor_id: "SFL02_Track_NariHolotape",
        prereq_stage: -1,
        stage_to_set: 1010,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "sfl02_track_lucy",
        quest_local: 0x131033,
        tape_local: 0x2E0F38,
        quest_editor_id: "SFL02_Track",
        tape_editor_id: "SFL02_Track_LucyHolotape",
        prereq_stage: -1,
        stage_to_set: 2000,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "p01b_burrows_mission_brief",
        quest_local: 0x3ECC12,
        tape_local: 0x3ECC17,
        quest_editor_id: "P01B_Burrows",
        tape_editor_id: "P01B_Burrows_MissionBrief_Holotape",
        prereq_stage: -1,
        stage_to_set: 100,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "p03t_marshall_scene",
        quest_local: 0x3F4BE0,
        tape_local: 0x3F4C80,
        quest_editor_id: "P03T_MarshallSceneQuest",
        tape_editor_id: "P03T_MarshallSceneQuest_Holotape",
        prereq_stage: -1,
        stage_to_set: 130,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "p03l_mccreary_scenes",
        quest_local: 0x4273D8,
        tape_local: 0x42758E,
        quest_editor_id: "P03L_McCreary_Scenes",
        tape_editor_id: "P03L_McCreary_Holotape",
        prereq_stage: 150,
        stage_to_set: 300,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "p01b_mini_random03_intro",
        quest_local: 0x46A5A9,
        tape_local: 0x46A5D5,
        quest_editor_id: "P01B_Mini_Random03",
        tape_editor_id: "P01B_Mini_Random03_Holotape_Intro",
        prereq_stage: -1,
        stage_to_set: 12,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "p01b_mini_random03_janelle",
        quest_local: 0x46A5A9,
        tape_local: 0x3F3840,
        quest_editor_id: "P01B_Mini_Random03",
        tape_editor_id: "P01B_Mini_Random03_Holotape_Janelle",
        prereq_stage: -1,
        stage_to_set: 21,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "p01b_mini_random03_raymond",
        quest_local: 0x46A5A9,
        tape_local: 0x3F5E7F,
        quest_editor_id: "P01B_Mini_Random03",
        tape_editor_id: "P01B_Mini_Random03_Holotape_Raymond",
        prereq_stage: -1,
        stage_to_set: 22,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "comp_camp_astronaut_whalesong",
        quest_local: 0x54EB3E,
        tape_local: 0x571F69,
        quest_editor_id: "COMP_Quest_Camp_Full_Astronaut",
        tape_editor_id: "COMP_Astronaut_006_Holotape_Whalesong",
        prereq_stage: -1,
        stage_to_set: 500,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "comp_camp_astronaut_board_meeting",
        quest_local: 0x54EB3E,
        tape_local: 0x571F67,
        quest_editor_id: "COMP_Quest_Camp_Full_Astronaut",
        tape_editor_id: "COMP_Astronaut_013_Holotape_BoardMeeting",
        prereq_stage: -1,
        stage_to_set: 510,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "mile_caravan_intro",
        quest_local: 0x76B107,
        tape_local: 0x7915FB,
        quest_editor_id: "MILE_CaravanIntro",
        tape_editor_id: "MILE_CaravanIntro_Holotape",
        prereq_stage: 4050,
        stage_to_set: 4100,
        turn_off_stage: 4100,
    },
    ListenerSpec {
        slug: "sdow_mq02_graves",
        quest_local: 0x8F15A1,
        tape_local: 0x8EE190,
        quest_editor_id: "SDOW_MQ02_Graves",
        tape_editor_id: "SDOW_MQ02_Graves_Holotape",
        prereq_stage: 900,
        stage_to_set: 1000,
        turn_off_stage: -1,
    },
    ListenerSpec {
        slug: "sdow_mq04_infestations",
        quest_local: 0x8F15C2,
        tape_local: 0x8EE18F,
        quest_editor_id: "SDOW_MQ04_Infestations",
        tape_editor_id: "SDOW_MQ04_Infestations_Holotape",
        prereq_stage: 600,
        stage_to_set: 700,
        turn_off_stage: -1,
    },
];

const NOTE_TYPE_VOICE: u8 = 1;
const PROPERTY_FLAG_EDITED: u8 = 1;

pub fn source_locals() -> impl Iterator<Item = u32> {
    LISTENER_SPECS.iter().flat_map(|spec| [spec.quest_local, spec.tape_local]).chain([
        GOVERNMENT_DROP_QUEST_LOCAL, GOVERNMENT_DROP_TAPE_LOCAL, GOVERNMENT_DROP_FLAG_LOCAL, GOVERNMENT_DROP_KEYWORD_LOCAL,
    ])
}

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !crate::family::fo76_to_fo4(run) {
        return Ok(None);
    }
    Ok(Some(Box::new(Rules { source: Decoder::for_game("fo76")?, target: Decoder::for_game(run.target_game)? })))
}

struct Rules {
    source: Decoder,
    target: Decoder,
}

fn editor_id(rec: &Rec) -> Option<&[u8]> {
    rec.first(b"EDID").map(|d| d.strip_suffix(&[0]).unwrap_or(d))
}

fn matches(rec: &Rec, sig: &[u8; 4], eid: &str) -> bool {
    rec.sig == *sig && editor_id(rec).is_some_and(|actual| actual.eq_ignore_ascii_case(eid.as_bytes()))
}

fn is_voice(rec: &Rec) -> bool {
    rec.first(b"DNAM").is_some_and(|d| d == [NOTE_TYPE_VOICE])
}

fn scene_raw(rec: &Rec) -> Option<u32> {
    rec.first(b"SNAM").and_then(|d| Some(u32::from_le_bytes(d.try_into().ok()?)))
}

fn member(name: &str, value: Value) -> Member {
    Member { name: name.as_bytes().to_vec(), flags: PROPERTY_FLAG_EDITED, value }
}

fn attach(rec: &mut Rec, script: &Script) -> AttachResult {
    match rec.subs.iter_mut().find(|s| s.sig == *b"VMAD") {
        Some(sub) => attach_bytes(&mut sub.data, rec.sig, script),
        None => {
            let vmad = Vmad { game: Game::Fo4, version: VERSION, object_format: OBJECT_FORMAT, scripts: vec![script.clone()], tail: conv_codecs::vmad::Tail::None };
            let at = usize::from(rec.subs.first().is_some_and(|s| s.sig == *b"EDID"));
            rec.subs.insert(at, Sub { sig: *b"VMAD", data: vmad.encode() });
            AttachResult::Changed
        }
    }
}

fn listener_script(world: &World<'_>, quest: FormKey, spec: &ListenerSpec, additional: &[(FormKey, &ListenerSpec)]) -> Option<Script> {
    let mut properties = vec![
        property("TargetQuest", Value::Object(object(world, Some(quest), -1)?)),
        property("PrereqStage", Value::Int(spec.prereq_stage)),
        property("StageToSet", Value::Int(spec.stage_to_set)),
    ];
    if spec.turn_off_stage >= 0 {
        properties.push(property("TurnOffStage", Value::Int(spec.turn_off_stage)));
    }
    if !additional.is_empty() {
        let mut stages = Vec::with_capacity(additional.len());
        for (quest, other) in additional {
            stages.push(vec![
                member("TargetQuest", Value::Object(object(world, Some(*quest), -1)?)),
                member("PrereqStage", Value::Int(other.prereq_stage)),
                member("StageToSet", Value::Int(other.stage_to_set)),
                member("TurnOffStage", Value::Int(other.turn_off_stage)),
            ]);
        }
        properties.push(property("AdditionalStages", Value::StructArray(stages)));
    }
    Some(script(SCRIPT_NAME, properties))
}

fn notes_naming(plugin: &Plugin, decoder: &Decoder, key: impl Fn(u32) -> FormKey, scene: FormKey) -> Vec<u32> {
    plugin
        .form_ids(b"NOTE")
        .iter()
        .copied()
        .filter(|id| {
            let Some(rec) = plugin.read(*id) else { return false };
            // SNAM is a union on the DNAM type: a FormID for sound, voice (scene) and terminal notes.
            let at_snam = rec.first(b"DNAM").is_some_and(|d| matches!(d, [0 | 1 | 3]))
                && scene_raw(&rec).is_some_and(|raw| raw != 0 && key(raw) == scene);
            let at_site = at_snam || decoder.sites(&rec).iter().any(|site| {
                let data = &rec.subs[site.sub].data;
                data.get(site.offset..site.offset + 4)
                    .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                    .is_some_and(|raw| raw != 0 && key(raw) == scene)
            });
            at_site
                || rec.subs.iter().filter(|s| s.sig == *b"VMAD").any(|sub| {
                    Vmad::parse(&sub.data, (Game::Fo4, rec.sig)).is_some_and(|mut vmad| {
                        vmad.scripts_mut().into_iter().any(|script| {
                            script.properties.iter_mut().any(|p| p.value.objects_mut().iter().any(|o| o.form_id != 0 && key(o.form_id) == scene))
                        })
                    })
                })
        })
        .collect()
}

struct Run<'a, 'w, 'h> {
    rules: &'a Rules,
    world: &'w mut World<'h>,
    report: Report,
    changed: usize,
}

impl Run<'_, '_, '_> {
    fn warn(&mut self, slug: &str, reason: &str) {
        self.report.warn(FACTORY.name, format!("attach_fo76_holotape_stage_listener:{slug}:{reason}"));
    }

    fn diagnostic(&mut self, slug: &str, outcome: &str) {
        self.report.diagnostic(FACTORY.name, format!("attach_fo76_holotape_stage_listener:{slug}:{outcome}"));
    }

    fn mapped(&self, local: u32) -> Option<FormKey> {
        self.world.map_source(FormKey { plugin: self.world.plugin_id(SOURCE_PLUGIN)?, local })
    }

    fn target(&self, key: FormKey) -> Option<Rec> {
        self.world.target_raw(key).and_then(|raw| self.world.target_record(raw))
    }

    fn write(&mut self, rec: Rec) -> Result<(), ConversionError> {
        let rec = self.world.encode_target_record(rec)?;
        self.world.commit(vec![rec]);
        self.changed += 1;
        Ok(())
    }

    fn listener(&mut self, specs: &[&ListenerSpec]) -> Result<(), ConversionError> {
        let spec = specs[0];
        let Some(quest) = self.mapped(spec.quest_local) else { return Ok(self.warn(spec.slug, "quest_unmapped")) };
        let Some(tape_key) = self.mapped(spec.tape_local) else { return Ok(self.warn(spec.slug, "holotape_unmapped")) };
        let Some(quest_rec) = self.target(quest) else { return Ok(self.warn(spec.slug, "target_quest_missing")) };
        let Some(mut tape) = self.target(tape_key) else { return Ok(self.warn(spec.slug, "target_holotape_missing")) };
        if !matches(&quest_rec, b"QUST", spec.quest_editor_id) || !matches(&tape, b"NOTE", spec.tape_editor_id) {
            return Ok(self.warn(spec.slug, "target_contract_mismatch"));
        }
        let mut additional = Vec::new();
        for other in &specs[1..] {
            let Some(key) = self.mapped(other.quest_local) else { return Ok(self.warn(other.slug, "quest_unmapped")) };
            let Some(rec) = self.target(key) else { return Ok(self.warn(other.slug, "target_quest_missing")) };
            if !matches(&rec, b"QUST", other.quest_editor_id) {
                return Ok(self.warn(other.slug, "target_contract_mismatch"));
            }
            additional.push((key, *other));
        }
        let script = listener_script(self.world, quest, spec, &additional).ok_or(ConversionError::InvalidData("holotape listener VMAD encode failed".into()))?;
        let scene_tape = tape.clone();
        match attach(&mut tape, &script) {
            AttachResult::Changed => {
                self.write(tape)?;
                self.diagnostic(spec.slug, "attached");
            }
            AttachResult::AlreadyPresent => self.diagnostic(spec.slug, "already_present"),
            AttachResult::Conflict(reason) => return Ok(self.warn(spec.slug, reason)),
        }
        self.voice_scene(spec, &scene_tape, script)
    }

    fn voice_scene(&mut self, spec: &ListenerSpec, tape: &Rec, mut script: Script) -> Result<(), ConversionError> {
        let world = &*self.world;
        let Some(source) = world.source.clone().filter(|s| s.name.eq_ignore_ascii_case(SOURCE_PLUGIN)) else { return Ok(()) };
        let source_tape = FormKey { plugin: world.plugin_id(&source.name).ok_or(ConversionError::InvalidData("source plugin not interned".into()))?, local: spec.tape_local };
        let Some(source_note) = world.source_record(source_tape) else { return Ok(()) };
        if !matches(&source_note, b"NOTE", spec.tape_editor_id) || !is_voice(&source_note) {
            return Ok(());
        }
        let Some(source_scene) = scene_raw(&source_note).filter(|raw| *raw != 0).map(|raw| world.source_key(raw)) else { return Ok(()) };
        if world.source_record(source_scene).is_none() {
            return Ok(self.warn(spec.slug, "source_scene_missing"));
        }
        let Some(target_scene) = world.map_source(source_scene).filter(|s| world.is_target_plugin(*s)) else {
            return Ok(self.warn(spec.slug, "scene_unmapped_or_foreign"));
        };
        if source_scene.plugin != source_tape.plugin
            || !is_voice(tape)
            || scene_raw(tape) != Some((world.target.own_index() << 24) | target_scene.local)
            || self.target(target_scene).is_none()
        {
            return Ok(self.warn(spec.slug, "scene_contract_mismatch"));
        }
        let source_refs = notes_naming(&source, &self.rules.source, |raw| world.source_key(raw), source_scene);
        let target_refs = notes_naming(&world.target, &self.rules.target, |raw| world.target_key(raw), target_scene);
        if source_refs != [(source.own_index() << 24) | spec.tape_local] || target_refs != [tape.form_id] {
            return Ok(self.warn(spec.slug, "scene_shared_or_unverified"));
        }
        let original = world.source_record(source_scene).ok_or(ConversionError::InvalidData("source scene vanished".into()))?;
        let Some(mut scene) = self.target(target_scene) else { return Ok(()) };
        if original.sig != *b"SCEN" || scene.sig != original.sig || editor_id(&scene) != editor_id(&original) {
            return Ok(self.warn(spec.slug, "scene_contract_mismatch"));
        }
        script.name = SCENE_SCRIPT_NAME.as_bytes().to_vec();
        match attach(&mut scene, &script) {
            AttachResult::Changed => self.write(scene)?,
            AttachResult::AlreadyPresent => {}
            AttachResult::Conflict(reason) => self.warn(spec.slug, reason),
        }
        Ok(())
    }

    fn government_drop(&mut self) -> Result<(), ConversionError> {
        let slug = "gq_drop_govt";
        let mut keys = Vec::new();
        for (local, reason) in [
            (GOVERNMENT_DROP_QUEST_LOCAL, "quest_unmapped"),
            (GOVERNMENT_DROP_TAPE_LOCAL, "holotape_unmapped"),
            (GOVERNMENT_DROP_FLAG_LOCAL, "flag_unmapped"),
            (GOVERNMENT_DROP_KEYWORD_LOCAL, "keyword_unmapped"),
        ] {
            let Some(key) = self.mapped(local) else { return Ok(self.warn(slug, reason)) };
            keys.push(key);
        }
        let mut recs = Vec::new();
        for (key, reason) in keys.iter().zip(["target_quest_missing", "target_holotape_missing", "target_flag_missing", "target_keyword_missing"]) {
            let Some(rec) = self.target(*key) else { return Ok(self.warn(slug, reason)) };
            recs.push(rec);
        }
        let contract = [
            (b"QUST", GOVERNMENT_DROP_QUEST_EDITOR_ID),
            (b"NOTE", GOVERNMENT_DROP_TAPE_EDITOR_ID),
            (b"AVIF", GOVERNMENT_DROP_FLAG_EDITOR_ID),
            (b"KYWD", GOVERNMENT_DROP_KEYWORD_EDITOR_ID),
        ];
        if !recs.iter().zip(contract).all(|(rec, (sig, eid))| matches(rec, sig, eid)) {
            return Ok(self.warn(slug, "target_contract_mismatch"));
        }
        let object = |key| object(self.world, Some(key), -1).map(Value::Object);
        let properties = vec![
            property("GQ_DropGovt01Flag", object(keys[2]).ok_or("government drop holotape sender VMAD encode failed")?),
            property("GQ_DropGovtIntroKeyword", object(keys[3]).ok_or("government drop holotape sender VMAD encode failed")?),
        ];
        let mut tape = recs.swap_remove(1);
        match attach(&mut tape, &script(GOVERNMENT_DROP_SCRIPT_NAME, properties)) {
            AttachResult::Changed => {
                self.write(tape)?;
                self.diagnostic(slug, "attached");
            }
            AttachResult::AlreadyPresent => self.diagnostic(slug, "already_present"),
            AttachResult::Conflict(reason) => self.warn(slug, reason),
        }
        Ok(())
    }

    fn all(&mut self) -> Result<(), ConversionError> {
        for (index, spec) in LISTENER_SPECS.iter().enumerate() {
            if LISTENER_SPECS[..index].iter().any(|previous| previous.tape_local == spec.tape_local) {
                continue;
            }
            let specs: Vec<&ListenerSpec> = LISTENER_SPECS.iter().filter(|l| l.tape_local == spec.tape_local).collect();
            self.listener(&specs)?;
        }
        self.government_drop()
    }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut run = Run { rules: self, world, report: Report::default(), changed: 0 };
        if let Err(error) = run.all() {
            run.report.fail(FACTORY.name, error.to_string());
        }
        run.report.changed(FACTORY.name, run.changed);
        run.report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attach_appends_before_the_fragments_and_is_idempotent() {
        let listener = script(SCRIPT_NAME, vec![property("StageToSet", Value::Int(300))]);
        let mut note = Rec { sig: *b"NOTE", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![] };
        assert_eq!(attach(&mut note, &listener), AttachResult::Changed);
        assert_eq!(attach(&mut note, &listener), AttachResult::AlreadyPresent);
        let other = script(SCRIPT_NAME, vec![property("StageToSet", Value::Int(400))]);
        assert_eq!(attach(&mut note, &other), AttachResult::Conflict("same_script_different_binding"));
        let vmad = Vmad::parse(note.first(b"VMAD").unwrap(), (Game::Fo4, *b"NOTE")).unwrap();
        assert_eq!(vmad.scripts, vec![listener]);
    }

    #[test]
    fn listener_specs_have_unique_routes_and_sane_stages() {
        for (index, spec) in LISTENER_SPECS.iter().enumerate() {
            let earlier = &LISTENER_SPECS[..index];
            assert!(earlier.iter().all(|o| o.slug != spec.slug), "duplicate slug {}", spec.slug);
            assert!(earlier.iter().all(|o| (o.quest_local, o.tape_local, o.prereq_stage) != (spec.quest_local, spec.tape_local, spec.prereq_stage)), "duplicate route {}", spec.slug);
            assert_ne!(spec.prereq_stage, spec.stage_to_set, "{}", spec.slug);
        }
    }
}
