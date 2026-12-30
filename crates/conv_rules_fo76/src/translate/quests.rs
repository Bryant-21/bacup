//! QUST rules over raw subrecords.

use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, Warning, World};

use super::fields::{edit, eid_lower, from_fo76, key, put, take, Entry, FO4_MASTER, V};
use super::quest_vmad::*;

pub const QUST_ALIAS_SIGS: &[[u8; 4]] = &[
    *b"ALST", *b"ALID", *b"FNAM", *b"ALFI", *b"ALFR", *b"ALUA", *b"ALFA", *b"KNAM", *b"ALRT",
    *b"ALEQ", *b"ALEA", *b"ALCO", *b"ALCA", *b"ALCL", *b"ALNA", *b"ALNT", *b"ALFE", *b"ALFD",
    *b"ALCC", *b"CTDA", *b"CIS1", *b"CIS2", *b"KSIZ", *b"KWDA", *b"COCT", *b"CNTO", *b"COED",
    *b"SPOR", *b"OCOR", *b"GWOR", *b"ECOR", *b"ALLA", *b"ALDN", *b"ALFV", *b"ALDI", *b"ALSP",
    *b"ALFC", *b"ALPC", *b"VTCK", *b"ALED", *b"ALLS", *b"ALFL", *b"ALCS", *b"ALMI",
];
pub const QUST_ALIAS_ANCHOR_SIGS: &[[u8; 4]] = &[*b"ALST", *b"ALLS", *b"ALCS"];
const QUST_ALIAS_FILL_SIGS: &[[u8; 4]] =
    &[*b"ALFR", *b"ALUA", *b"ALFE", *b"ALFD", *b"ALFA", *b"ALEQ", *b"ALEA", *b"ALCO", *b"ALNA"];
pub const QUST_ALIAS_OPTIONAL_FLAG: u32 = 0x2;
const QUST_ALIAS_ALLOW_DEAD_FLAG: u32 = 0x10;
const QUST_ALIAS_ALLOW_RESERVED_FLAG: u32 = 0x200;
/// The alias looks for a player.
const FO76_QUST_ALIAS_PLAYER_FLAG: u32 = 0x0400_0000;
const QUST_ALIAS_ALLOW_DISABLED_FLAG: u32 = 0x80;
const QUST_ALIAS_ACTORS_ONLY_FLAG: u32 = 0x4_0000;
pub const FO76_QUST_FRAGMENT_VERSION: u8 = 4;
const ILOC_EVENT: u32 = u32::from_le_bytes(*b"ILOC");
pub const FO76_ONLY_QUST_EVENT_TYPES: [u32; 6] = [
    u32::from_le_bytes(*b"ADBO"),
    u32::from_le_bytes(*b"CBGN"),
    ILOC_EVENT,
    u32::from_le_bytes(*b"LCPG"),
    u32::from_le_bytes(*b"PCON"),
    u32::from_le_bytes(*b"QPMT"),
];
const PLAYER_CONNECT_AUTOSTART_FALLBACK_QUESTS: &[(u32, &str)] = &[
    (0x005E_AD3B, "bs01_mq00_breadcrumb_onconnect"),
    (0x0072_A2A7, "storm_mq01_breadcrumb_onconnect"),
    (0x007F_79A9, "burn_sq01_onconnect"),
];

/// Standing radio stations whose transmitter broadcasts from the start of the game but whose quest FO76
/// started from a server-driven story event. FO4 has no producer for those events, so without autostart the
/// transmitter is listed in the Pip-Boy and plays static forever.
///
/// Entries must own a dedicated transmitter REFR and a `BeginOnQuestStart` broadcast scene. Sequenced story
/// broadcasts are excluded: `BS00_Maxson*`/`BS00_Paladin*` are five quests sharing one transmitter each, and
/// auto-starting them would play five overlapping segments on one station.
const STANDING_RADIO_STATION_AUTOSTART_QUESTS: &[(u32, &str)] = &[
    (0x0069_9466, "storm_mq01_breadcrumb_radio"),
    // Overseer broadcast: the LCSR row in Vault76LocationExterior binds its transmitter alias; only the quest
    // start is missing.
    (0x003F_BBB3, "w05_mq_101p_radio"),
    (0x0005_2DBF, "sfm04_organic_radio"),
    (0x0001_8ECF, "sfl02_track_radioquest"),
];

// Vetted and deliberately excluded: tw006 (transmitter 04DB42 is shared by three quests, no BeginOnQuestStart
// scene), tw002 (no ALDN), bos03, bos_radio and nwot_carnivalradio (no BeginOnQuestStart scene, so the
// station would broadcast nothing), rs02_beat (nine scenes, autostart would fire story content early),
// ff06_feed (public event; autostart runs it uninitialized).
pub const MILE_CARAVAN_INTRO_QUEST_FORM_ID: u32 = 0x0076_B107;
const MILE_CARAVAN_INTRO_QUEST_EID: &str = "mile_caravanintro";
const NUKE_LAUNCH_CARD_PATROL_FORM_ID: u32 = 0x003E_133F;
const NUKE_LAUNCH_CARD_PATROL_EID: &str = "nuke_launchcardpatrol";
const NUKE_LAUNCH_CARD_PATROL_EVENT_LOCATION_ALIAS_ID: u32 = 35;
const NUKE_LAUNCH_CARD_PATROL_EVENT_LOCATION_ALIAS_EID: &str = "EventLocation";
const NUKE_LAUNCH_CARD_PATROL_LOCATION_REF_TYPES: &[(u32, u32)] =
    &[(1, 0x0001_F40F), (23, 0x0001_9479), (29, 0x0001_F40F)];
const FLY_SWATTER_FORM_ID: u32 = 0x0002_9183;
const FLY_SWATTER_EID: &str = "ffz16_swatter";
const FLY_SWATTER_EVENT_LOCATION_ALIAS_ID: u32 = 6;
const FLY_SWATTER_LOCATION_REF_TYPES: &[(u32, u32)] =
    &[(2, 0x0001_9479), (4, FLY_SWATTER_SPAWN_REF_TYPE), (11, 0x0001_9479)];
const FLY_SWATTER_SPAWN_REF_TYPE: u32 = 0x0002_271F;
const FLY_SWATTER_CENTER_REF_TYPE: u32 = 0x0037_0B78;
/// The persistent vertibird start marker nearest to the event's locations.
const FLY_SWATTER_START_MARKER_REF: u32 = 0x0001_9BEA;
const BIG_BLOOM_LANDMINE_TRIGGERS_ALIAS_ID: u32 = 16;
const STRANGE_BREW_FORM_ID: u32 = 0x0004_695D;
const STRANGE_BREW_EID: &str = "ffz13_strangebrew";
/// The chosen hive locations and the ones they take: the nearest to Sweetwater that hold one hive marker each.
const STRANGE_BREW_HIVE_LOCATION_ALIASES: &[(u32, u32)] = &[(26, 31), (41, 29), (42, 30), (43, 38)];
const TRAP_FORM_ID: u32 = 0x0030_4A39;
const TRAP_EID: &str = "fss01_trap";
const TRAP_PARENT_LOCATION_ALIAS_ID: u32 = 16;
const TRAP_LOCATION_ACTUAL_ALIAS_ID: u32 = 15;
const TRAP_SITE_LOCATION_REF_TYPE: u32 = 0x003D_A755;
pub const FO4_LOCATION_HAS_REF_TYPE_FUNCTION: u16 = 563;
pub const INVADERS_FORM_ID: u32 = 0x0062_0F7B;
pub const INVADERS_EID: &str = "e07b_invaders";
pub const INVADERS_EVENT_LOCATION_ALIAS_ID: u32 = 3;
pub const INVADERS_SITE_LOCATION_REF_TYPE: u32 = 0x0062_0F7A;
pub const MILE_CARAVAN_CARGO_ALIAS_ID: u32 = 11;
pub const MILE_CARAVAN_DEAD_BRAHMIN_ALIAS_ID: i16 = 10;
pub const MILE_CARAVAN_BAD_CARGO_REF_FORM_ID: u32 = 0x0043_23B4;
pub const MILE_CARAVAN_CARGO_MISC_FORM_ID: u32 = 0x0076_B147;
pub const QUST_CREATE_REFERENCE_IN_ALIAS: u16 = 0x8000;
pub const QUST_CREATE_REFERENCE_DEFAULT_LEVEL: u64 = 0;
pub const TW043_FORM_ID: u32 = 0x0005_A243;
const TW043_EID: &str = "tw043";
pub const TW043_GUARD_ALIAS_ID: u32 = 0;
pub const TW043_GUARD_BASE_FORM_ID: u32 = 0x001E_7C60;
pub const TW043_GUARD_POD_ALIAS_ID: i32 = 7;
pub const LINK_PROTECTRON_POD_FORM_ID: u32 = 0x000F_39E3;

// QUST subrecords stripped from FO76 input. ALFC is admitted only inside a reference-alias row below;
// ALFE/ALFD pairs survive only when a producer-specific adapter proves their FO4 payload slots.
pub const QUST_DROP_SIGS: &[[u8; 4]] = &[
    *b"ACBS", *b"ALFC", *b"ALFF", *b"ALSO", *b"ATTR", *b"COED", *b"DTGT", *b"ESAV", *b"ESCE",
    *b"ESCS", *b"ESDA", *b"ESRP", *b"ESRV", *b"KNAM", *b"NAM8", *b"QUCF", *b"SCCM", *b"SCFC",
    *b"SDCT", *b"SPPI", *b"SPPT", *b"TRAE", *b"VNAM",
];

// FO76 QUST.DATA layout variants: the `flags` field is a union on `record_form_version`, detected by payload
// length. FO4 QUST.DNAM is a fixed 12-byte `struct:H,B,B,f,B,B,B,B`.
pub const FO76_QUST_DATA_FLAGS64_LEN: usize = 20; // flags u64 (form_version >= 202)
pub const FO76_QUST_DATA_FLAGS32_LEN: usize = 16; // flags u32 (form_version < 202)
pub const FO4_QUST_DNAM_LEN: usize = 12;
// FO76-only flag bit above the u16 FO4 DNAM flags field; the truncation loses it.
pub const FO76_QUST_FLAG_HOLOTAPE_ONLY: u64 = 0x0008_0000;
pub const FO76_QUST_TYPE_DAILY: u8 = 5;
pub const FO76_QUST_TYPE_PUBLIC_EVENT: u8 = 6;
pub const FO76_QUST_TYPE_EVENT: u8 = 8;
pub const FO4_QUST_TYPE_NONE: u8 = 0;
pub const FO4_QUST_TYPE_MAIN_QUEST: u8 = 1;
pub const FO4_QUST_TYPE_MISCELLANEOUS: u8 = 6;
pub const FO4_QUST_TYPE_SIDE_QUESTS: u8 = 7;
const FO76_DAILY_REPEAT_CONTROLLER_SCRIPT: &[u8] = b"DefaultDailyQuestScript";
const FO76_ENGINE_MANAGED_REPEATABLE_DAILY_QUESTS: [u32; 10] = [
    0x001E_D40A,
    0x0045_E3D2,
    0x0045_E3D3,
    0x0047_CF15,
    0x0047_CF16,
    0x0063_D33F,
    0x0063_BED4,
    0x0063_D5BD,
    0x0062_1FB7,
    0x006F_D072,
];
const FO76_REPEATABLE_PUBLIC_EVENT_QUESTS: [u32; 40] = [
    0x0058_3D14,
    0x0068_F383,
    0x007E_BDF4,
    0x0046_48C3,
    0x0073_3DB5,
    0x0004_E257,
    0x0045_4CB6,
    0x0064_31CE,
    0x0009_210E,
    0x0049_8662,
    0x007F_1E8A,
    0x0012_E67E,
    0x0009_3187,
    0x0031_1433,
    0x0004_2F7E,
    0x0062_16DA,
    0x0065_E071,
    0x006A_D506,
    0x0010_BAE1,
    0x0051_09AF,
    0x0056_2877,
    0x0069_0659,
    0x003E_271D,
    0x0063_461B,
    0x0080_BFD0,
    0x0063_4B0B,
    0x0025_C090,
    0x0004_A357,
    0x005F_E4D7,
    0x0018_7531,
    0x0065_B0A8,
    0x0003_64D0,
    // Seasonal events: Tales runs each season on a schedule, and RunOnce would end it after one round.
    0x0062_0F7B,
    0x0061_73A1,
    0x0077_FA14,
    0x0079_AA0F,
    0x0049_886E,
    0x0054_B3FA,
    0x0054_B3F3,
    // Fasnacht's Master of Ceremonies barks, started and stopped with each Fasnacht round.
    0x003E_EAA7,
];
/// FO76 activities, rotated forever by the server; FO4 refuses to restart a RunOnce quest.
const FO76_REPEATABLE_ACTIVITY_QUESTS: [u32; 29] = [
    0x0000_D053,
    0x000A_73DC,
    0x0052_BDF7,
    0x0015_D682,
    0x0033_1AB2,
    0x0006_A378,
    0x0052_808B,
    0x002D_64EE,
    0x0003_6191,
    0x0001_1CCC,
    0x0001_B46A,
    0x0031_307F,
    0x0000_3AF2,
    0x0000_FFED,
    0x0002_9183,
    0x0025_C0F4,
    0x0027_5BC5,
    0x0030_4A39,
    0x0009_5360,
    0x0010_E200,
    0x0002_443A,
    0x0051_AA0B,
    0x0005_A243,
    0x003E_4E89,
    0x0004_695C,
    0x0000_418B,
    0x0000_9179,
    0x0056_0B13,
    0x0034_608A,
];
const FO76_REPEATABLE_SINGLE_PLAYER_EVENT_QUESTS: [(u32, &str); 60] = [
    // Interiors of recurring random encounters: the roadside quest only ends once these start.
    (0x0005_F95E, "re_scenekmk02_gq"),
    (0x0043_000F, "re_scenets01_gq"),
    (0x004F_8D00, "re_scenekmk01_gq"),
    // A run-once quest can be reset but never started again: one silo visit per save, any silo.
    (0x003D_72E6, "msilo"),
    (0x003E_03AA, "msilopersonal"),
    (0x002D_0F68, "en07_mq_fleesilo"),
    (0x002D_0F69, "en07_mq_fleeblast"),
    // A failed training course must be open to another try, and Bunker Buster with its master must start again in
    // saves where leaving the bunker had ended both: the way to the nuclear silos leads through all of them.
    (0x0000_D783, "mtr06_physicalexam"),
    (0x0008_D23B, "en05_marksmanshiptraining"),
    (0x0009_C824, "en05_obstaclecourse"),
    (0x0007_14FE, "en01_mq_bunker"),
    (0x0007_1505, "en01_mq_bunker_master"),
    (0x0034_43FB, "mtr07_earth"),
    (0x007B_95E1, "fishing_bigfish"),
    (0x0013_FB17, "lookouttowerquest"),
    (0x0054_F1A4, "comp_rq_fetch"),
    (0x0056_FB76, "comp_rq_kill"),
    (0x0057_27AD, "comp_rq_rescue"),
    (0x0055_FD53, "comp_visitor"),
    (
        0x0058_215B,
        "comp_rq_fetch_specificaliases_beckett_000_saddiary",
    ),
    (
        0x0058_2164,
        "comp_rq_rescue_specificaliases_beckett_001_cultistsage",
    ),
    (0x0058_2163, "comp_rq_fetch_specificaliases_beckett_002_key"),
    (
        0x0058_2160,
        "comp_rq_kill_specificaliases_beckett_003_bronx",
    ),
    (
        0x0058_2167,
        "comp_rq_fetch_specificaliases_beckett_004_cave",
    ),
    (
        0x0058_2165,
        "comp_rq_kill_specificaliases_beckett_005_blood",
    ),
    (
        0x0058_215A,
        "comp_rq_rescue_specificaliases_beckett_006_pet",
    ),
    (0x0058_215E, "comp_rq_kill_specificaliases_beckett_007_dj"),
    (
        0x0058_216A,
        "comp_rq_rescue_specificaliases_beckett_008_missnanny",
    ),
    (
        0x0058_2168,
        "comp_rq_fetch_specificaliases_beckett_009_holotapes",
    ),
    (
        0x0058_215F,
        "comp_rq_fetch_specificaliases_beckett_010_poisonedfood",
    ),
    (0x0058_215D, "comp_rq_kill_specificaliases_beckett_011_eye"),
    (
        0x005A_272F,
        "comp_rq_kill_specificaliases_beckett_bloodeaglerandomloc",
    ),
    (
        0x005A_2730,
        "comp_rq_kill_specificaliases_beckett_bloodeagledungeon",
    ),
    (0x005A_272D, "comp_rq_fetch_specificaliases_legendaryarmor"),
    (0x005A_272E, "comp_rq_fetch_specificaliases_legendaryweapon"),
    // Lite-ally hire: a declined hire must be offerable again, and a hire completes the quest
    // (CompanionLiteAllyEffectScript then stops re-sending it).
    (0x0058_2172, "comp_quest_intro_lite_beggar"),
    (0x0058_2153, "comp_quest_intro_lite_hunter"),
    (0x0056_8CB2, "comp_quest_intro_lite_raiderpunk"),
    (0x0058_5BD2, "comp_quest_intro_lite_scavenger"),
    (0x0058_2173, "comp_quest_intro_lite_wanderer"),
    // The government air drop and the launch-card vertibot patrol ran again every time on FO76's server.
    (0x0000_FFE7, "gq_dropgovtmaster"),
    (0x003E_133F, "nuke_launchcardpatrol"),
    // Offered again after a failed or finished round: the code card search, the pipe defence, the robot hunt.
    (0x002D_0F6A, "en07_mq_codehunt"),
    (0x005A_4F49, "w05_community_raiderfishcamp_defend"),
    (0x0000_D02C, "enz04_bots"),
    (0x0001_9487, "mtrz05_lucky"),
    (0x0041_7BE8, "m01c_archery"),
    (0x0041_78BD, "m01c_swimming"),
    (0x0041_78BE, "m01c_athletics_master"),
    (0x0042_66B7, "m01c_athletics_bridge"),
    (0x0042_66B8, "m01c_athletics_venture"),
    (0x0053_6BE1, "m01c_athletics_slopes"),
    // Secrets to the Grave requires successive maps from this AutoRestart helper.
    (0x008F_1665, "sdow_sq01_graves_repeatable"),
    (0x006F_28D3, "exp14_highrollerslounge_doorman_dialogue"),
    (0x0054_B3FB, "e02a_meat_bbq_personal"),
    (0x0058_BCFE, "e05_radiation_miscquest"),
    (0x0059_13E5, "e05_caravan_misc"),
    // The tracker station of a daily that hands out a new thief each time.
    (0x0054_A71B, "w05_daily_f01_radio"),
    // Scorchbeast summon-allies: every ability re-sends the start event, and the quest stops once its
    // summoner is gone.
    (0x0034_608B, "sq_scorchbeastsummonallies"),
    // Recruitment Blues' ticket calls: stop before the quest begins and after each department, started by its terminal.
    (0x0004_E89B, "bos02_dmv_support"),
];
/// RD01 Gleaming Depths master and its five encounter modules: FO4 needs RunOnce cleared so a wipe can retry
/// and a finished raid can be rerun.
const FO76_REPEATABLE_RAID_QUESTS: [(u32, &str); 6] = [
    (0x0078_DA2A, "rd01_gleamingdepths"),
    (0x0077_2A47, "rd01_enc01_bot"),
    (0x0078_F7A1, "rd01_enc02_drill"),
    (0x0078_B59E, "rd01_enc04_enclavesquad"),
    (0x0078_8127, "rd01_enc05_researchlab"),
    (0x0078_6D41, "rd01_enc06_scorchtongue"),
];
/// Expeditions with their shared modules, speakers and hub encounters, and the Daily Ops modes. Tales resets and
/// starts them for every run, and FO4 refuses a RunOnce quest that has run, reset or not.
const FO76_REPEATABLE_EXPEDITION_QUESTS: [(u32, &str); 44] = [
    (0x0062_74EC, "xpd_pitt01_mission"),
    (0x0064_8280, "xpd_pitt02_mission"),
    (0x0069_9AD1, "xpd_rttp01_mission"),
    (0x006B_231C, "xpd_ac02_mission_sensation"),
    (0x006B_AA3D, "xpd_ac01_mission_tax"),
    (0x006D_BABB, "xpd_ac03_mission_human"),
    (0x0064_BC50, "xpd_module_solvelocks"),
    (0x0064_BC52, "xpd_module_assassination"),
    (0x0064_C2D0, "xpd_module_objectdestruction"),
    (0x0064_CD4D, "xpd_module_carryandthrow"),
    (0x0064_CD4E, "xpd_module_repelenemies"),
    (0x0064_D26C, "xpd_module_freeprisoners"),
    (0x0064_DD30, "xpd_module_gatheranddeposit"),
    (0x0064_EA14, "xpd_module_defendnpc"),
    (0x0065_07B5, "xpd_module_proximitytracker"),
    (0x006B_ABB6, "xpd_module_race"),
    (0x0065_4525, "xpd_module_dialogue_lennox_mission"),
    (0x006C_3517, "xpd_ac_dialogue_sal"),
    (0x006D_5082, "xpd_ac_dialogue_billy"),
    (0x006D_E1E5, "xpd_ac_dialogue_annabarone"),
    (0x006E_06AC, "xpd_ac_dialogue_friedalane"),
    (0x006E_337F, "xpd_ac_dialogue_buttercup"),
    (0x006F_A1DF, "xpd_ac_dialogue_mothercharlotte"),
    (0x006F_AA69, "xpd_ac_dialogue_veraciocruz"),
    (0x0063_272C, "xpd_hubre_settledispute_garbageday"),
    (0x0063_3790, "xpd_hubre_takephoto_hotelmakeover"),
    (0x0064_22F9, "xpd_hubre_lostandfound_chessproblem"),
    (0x0064_3EB9, "xpd_hubre_lostandfound_readingmaterial"),
    (0x0064_53B9, "xpd_hubre_repairrobot_conversionerror"),
    (0x0064_54DF, "xpd_hubre_takephoto_nosurprises"),
    (0x0064_5790, "xpd_hubre_lostandfound_honorroll"),
    (0x0064_5D90, "xpd_hubre_repairrobot_fussfungle"),
    (0x0064_6E8B, "xpd_hubre_takephoto_camerashy"),
    (0x0064_78A4, "xpd_hubre_settledispute_ultimateshowdown"),
    (0x0064_7A3E, "xpd_hubre_repairrobot_toothache"),
    (0x0064_7FC1, "xpd_hubre_repairrobot_dogexmachina"),
    (0x0064_9ED9, "xpd_hubre_takephoto_impostorsyndrome"),
    (0x0064_A14E, "xpd_hubre_settledispute_responderrecruitment"),
    (0x0064_A88E, "xpd_hubre_settledispute_loversquarrel"),
    (0x0064_ACD7, "xpd_hubre_repairrobot_mrmakeover"),
    (0x0064_BAD0, "xpd_hubre_takephoto_letterstohome"),
    (0x0064_DBEF, "xpd_hubre_settledispute_weaponofchoice"),
    (0x005A_77D4, "dailyops_mode01_quest"),
    (0x005F_0897, "dailyops_mode02_quest"),
];
/// FO76's region manager re-ran these ambient encounters every pulse; Tales' region pulse
/// restarts them, which FO4 refuses for a RunOnce quest.
pub const FO76_ROAMING_ENCOUNTER_QUESTS: [(u32, &str); 3] = [
    (0x0000_123F, "gq_horde"),
    (0x0018_6DEE, "gq_swarm"),
    (0x0019_B932, "gq_wanderingboss"),
];
/// Start-time aliases of the roaming encounters that FO76 filled from server state (a random player,
/// scope-free `ALFF` searches, a create-at on the event's Reference1). FO4 cannot fill them before start, and
/// a failed non-Optional fill aborts the start, so they become Optional and the encounter's script fills them
/// from the spawn anchor Tales hands it.
const ROAMING_ENCOUNTER_SCRIPT_FILLED_ALIASES: [(u32, &[u32]); 3] = [
    // AlphaSpawnMarker, EventStartMarker.
    (0x0000_123F, &[16, 31]),
    // NearbyLocation, LocationCenter, SwarmCenterMarker.
    (0x0018_6DEE, &[25, 26, 27]),
    // RandomPlayer, SpawnRegion (ALFA on RandomPlayer), EdgeMarkers.
    (0x0019_B932, &[0, 2, 5]),
];
pub const BURN_GRUNT_HUNT_FORM_ID: u32 = 0x007D_6A80;
const BURN_GRUNT_HUNT_EID: &str = "burn_bountyhunt_grunthunt";
pub const BOSZ01_REPEATABLE_FORM_ID: u32 = 0x0010_D89F;
const BOSZ01_REPEATABLE_EID: &str = "bosz01";
pub const FO76_QSDD_AUTO_RESTART_FLAG: u32 = 0x2;

/// Relayout a FO76 QUST `DATA` payload into a FO4 QUST `DNAM` payload. The low 16 flag bits are identical
/// except that a daily quest with FO76's repeat-controller binding, or a whitelisted repeatable event, must
/// become resettable in FO4. FO76-only bits (>= 0x10000) are dropped by the u16 truncation.
#[derive(Clone, Copy)]
pub struct Fo76QuestData {
    flags: u64,
    priority: u8,
    delay_time: [u8; 4],
    quest_type: u8,
}

pub fn parse_fo76_qust_data(data: &[u8]) -> Option<Fo76QuestData> {
    let (flags, priority, delay_time, quest_type) = match data.len() {
        FO76_QUST_DATA_FLAGS64_LEN => (
            u64::from_le_bytes(data[0..8].try_into().ok()?),
            data[8],
            [data[12], data[13], data[14], data[15]],
            data[16],
        ),
        FO76_QUST_DATA_FLAGS32_LEN => (
            u64::from(u32::from_le_bytes(data[0..4].try_into().ok()?)),
            data[4],
            [data[8], data[9], data[10], data[11]],
            data[12],
        ),
        _ => return None,
    };
    Some(Fo76QuestData {
        flags,
        priority,
        delay_time,
        quest_type,
    })
}


fn build_fo4_qust_dnam_with_daily_repeat_controller(
    source: Fo76QuestData,
    has_daily_repeat_controller: bool,
    is_repeatable_event: bool,
) -> Vec<u8> {
    let mut dnam: Vec<u8> = Vec::new();
    dnam.resize(FO4_QUST_DNAM_LEN, 0);
    let mut flags = source.flags as u16;
    if (source.quest_type == FO76_QUST_TYPE_DAILY && has_daily_repeat_controller)
        || is_repeatable_event
    {
        flags &= !QUST_DNAM_FLAG_RUN_ONCE;
    }
    dnam[0..2].copy_from_slice(&flags.to_le_bytes());
    dnam[2] = source.priority;
    dnam[4..8].copy_from_slice(&source.delay_time);
    dnam[8] = fo76_qust_type_to_fo4(source.quest_type);
    dnam
}


pub fn fo76_qust_type_to_fo4(quest_type: u8) -> u8 {
    match quest_type {
        0 => FO4_QUST_TYPE_NONE,
        1 => FO4_QUST_TYPE_MAIN_QUEST,
        2 | 3 | FO76_QUST_TYPE_DAILY => FO4_QUST_TYPE_SIDE_QUESTS,
        // Side quests retain each event's title and native quest-start notification.
        FO76_QUST_TYPE_PUBLIC_EVENT | FO76_QUST_TYPE_EVENT => FO4_QUST_TYPE_SIDE_QUESTS,
        7 => FO4_QUST_TYPE_MISCELLANEOUS,
        _ => FO4_QUST_TYPE_NONE,
    }
}

pub const QUST_DNAM_FLAG_START_GAME_ENABLED: u16 = 0x0001;
pub const QUST_DNAM_FLAG_STARTS_ENABLED: u16 = 0x0010;
pub const QUST_DNAM_FLAG_RUN_ONCE: u16 = 0x0100;
pub struct Rq {
    pub fo76: bool,
    pub local: u32,
    pub eid: Option<String>,
}

impl Rq {
    pub fn of(world: &World, c: &Cand) -> Self {
        Rq { fo76: from_fo76(world, c), local: c.rec.key.local, eid: eid_lower(c) }
    }

    fn is(&self, local: u32, eid: &str) -> bool {
        self.fo76 && self.local & 0x00FF_FFFF == local && self.eid.as_deref() == Some(eid)
    }

    fn eid_is_test_or_dev(&self) -> bool {
        self.eid.as_deref().is_some_and(|s| s.starts_with("test") || s.starts_with("debug") || s.starts_with("zz"))
    }
}

fn qust_has_daily_repeat_controller(q: &Rq, fields: &[Entry]) -> bool {
    if q.fo76 && FO76_ENGINE_MANAGED_REPEATABLE_DAILY_QUESTS.contains(&(q.local & 0x00FF_FFFF)) {
        return true;
    }
    let mut vmads = fields.iter().filter(|e| e.is(b"VMAD"));
    let Some(vmad) = vmads.next() else { return false };
    if vmads.next().is_some() {
        return false;
    }
    let Some(bytes) = vmad.raw() else { return false };
    let (Some(version), Some(object_format), Some(script_count)) = (qust_vmad_read_u16(bytes, 0), qust_vmad_read_u16(bytes, 2), qust_vmad_read_u16(bytes, 4)) else {
        return false;
    };
    if version != FO76_VMAD_VERSION || object_format != FO76_VMAD_OBJECT_FORMAT {
        return false;
    }
    let mut offset = 6;
    for _ in 0..script_count {
        let Some(name) = qust_vmad_read_script(bytes, &mut offset, object_format) else { return false };
        if name.eq_ignore_ascii_case(FO76_DAILY_REPEAT_CONTROLLER_SCRIPT) {
            return true;
        }
    }
    false
}

fn qust_is_repeatable_event(q: &Rq) -> bool {
    if !q.fo76 {
        return false;
    }
    let local = q.local & 0x00FF_FFFF;
    let eid = q.eid.as_deref();
    FO76_REPEATABLE_PUBLIC_EVENT_QUESTS.contains(&local)
        || FO76_REPEATABLE_ACTIVITY_QUESTS.contains(&local)
        || eid.is_some_and(|eid| {
            FO76_REPEATABLE_SINGLE_PLAYER_EVENT_QUESTS
                .iter()
                .chain(FO76_REPEATABLE_RAID_QUESTS.iter())
                .chain(FO76_REPEATABLE_EXPEDITION_QUESTS.iter())
                .chain(FO76_ROAMING_ENCOUNTER_QUESTS.iter())
                .any(|(l, e)| local == *l && eid == *e)
        })
        || (local == BOSZ01_REPEATABLE_FORM_ID && eid == Some(BOSZ01_REPEATABLE_EID))
}

fn qust_is_burn_grunt_hunt_autorestart(q: &Rq, fields: &[Entry]) -> bool {
    q.fo76
        && q.local & 0x00FF_FFFF == BURN_GRUNT_HUNT_FORM_ID
        && q.eid.as_deref() == Some(BURN_GRUNT_HUNT_EID)
        // shortcut: a struct QSDD is never decoded, so only its raw bytes are read.
        && fields.iter().any(|e| e.is(b"QSDD") && e.raw().is_some_and(|b| b.len() >= 12 && u32::from_le_bytes(b[8..12].try_into().unwrap()) & FO76_QSDD_AUTO_RESTART_FLAG != 0))
}

pub fn qust_eid_is_dialogue_conversation(c: &Cand) -> bool {
    eid_lower(c).is_some_and(|s| s.contains("dialogue") || s.contains("npcconversation"))
}

pub fn qust_uses_player_connect_autostart_fallback(world: &World, c: &Cand) -> bool {
    qust_autostart_fallback_flags(&Rq::of(world, c)) != 0
}

/// The DNAM bits an allowlisted quest gains to start on its own (radio stations also need `StartsEnabled`, as
/// every vanilla station has).
fn qust_autostart_fallback_flags(q: &Rq) -> u16 {
    let listed = |list: &[(u32, &str)]| q.fo76 && q.eid.as_deref().is_some_and(|eid| list.iter().any(|&(l, e)| q.local & 0x00FF_FFFF == l && eid == e));
    if listed(STANDING_RADIO_STATION_AUTOSTART_QUESTS) {
        QUST_DNAM_FLAG_START_GAME_ENABLED | QUST_DNAM_FLAG_STARTS_ENABLED
    } else if listed(PLAYER_CONNECT_AUTOSTART_FALLBACK_QUESTS) {
        QUST_DNAM_FLAG_START_GAME_ENABLED
    } else {
        0
    }
}

fn force_qust_autostart_flags(fields: &mut [Entry], force: u16) {
    for e in fields.iter_mut().filter(|e| e.is(b"DNAM")) {
        if let Some(b) = e.raw_mut().filter(|b| b.len() >= 2) {
            let flags = u16::from_le_bytes([b[0], b[1]]) | force;
            b[0..2].copy_from_slice(&flags.to_le_bytes());
        }
    }
}

/// Clears both autostart bits: FO4 starts a quest at game start by `StartsEnabled` alone
/// (`StartUpStartUpQuestsFunctor`), which every FO76 start-game quest also carries.
pub fn suppress_quest_autostart(dnam: &mut [u8]) -> Option<u16> {
    const AUTOSTART: u16 = QUST_DNAM_FLAG_START_GAME_ENABLED | QUST_DNAM_FLAG_STARTS_ENABLED;
    if dnam.len() < 2 {
        return None;
    }
    let mut flags = u16::from_le_bytes([dnam[0], dnam[1]]);
    if flags & AUTOSTART == 0 {
        return None;
    }
    let source_flags = flags;
    flags &= !AUTOSTART;
    dnam[0..2].copy_from_slice(&flags.to_le_bytes());
    Some(source_flags)
}

fn mark_optional(e: &mut Entry) {
    e.set_u32_bits(QUST_ALIAS_OPTIONAL_FLAG);
}

pub fn qust_alias_forced_reference_is_null(e: &Entry) -> bool {
    match e.v() {
        V::Fk(k) => k.local & 0x00FF_FFFF == 0,
        V::Bytes(b) => b.len() >= 4 && u32::from_le_bytes(b[..4].try_into().unwrap()) == 0,
        V::Uint(v) => v as u32 & 0x00FF_FFFF == 0,
        V::None => true,
        _ => false,
    }
}

fn fk_is(e: &Entry, plugin: u16, local: u32) -> bool {
    e.fk_key().is_some_and(|k| k.plugin == plugin && k.local == local)
}

pub fn is_mtns01_intro(world: &World, c: &Cand) -> bool {
    c.rec.sig == *b"QUST" && c.rec.key.local == 0x031163 && from_fo76(world, c) && eid_lower(c).as_deref() == Some("mtns01_intro")
}

pub fn adapt_mtns01_crafting_aliases(world: &World, c: &mut Cand) -> Outcome {
    if !is_mtns01_intro(world, c) {
        return Outcome::KEEP;
    }
    let own = c.rec.key.plugin;
    edit(c, |fields| {
        let Some(alias_scope) = fields.iter().position(|e| e.is(b"ANAM")) else { return };
        for (id, name, object) in [(61, "RadioParts01", 0x2D28A1), (77, "RadioParts02", 0x2D322C)] {
            let starts: Vec<usize> = fields.iter().enumerate().skip(alias_scope + 1).filter(|(_, e)| e.is(b"ALST") && e.u32() == Some(id)).map(|(i, _)| i).collect();
            let [start] = starts.as_slice() else { continue };
            let start = *start;
            let end = fields[start + 1..].iter().position(|e| e.is(b"ALED") || QUST_ALIAS_ANCHOR_SIGS.contains(&e.sig)).map(|o| start + 1 + o);
            let Some(end) = end.filter(|&i| fields[i].is(b"ALED")) else { continue };
            let alias = &fields[start + 1..end];
            let single = |sig: &[u8; 4]| {
                let mut it = alias.iter().enumerate().filter(|(_, e)| e.is(sig));
                let found = it.next()?;
                it.next().is_none().then_some(found)
            };
            let (Some((_, label)), Some((_, created)), Some((_, placement)), Some((_, level)), Some((flag_index, flags))) =
                (single(b"ALID"), single(b"ALCO"), single(b"ALCA"), single(b"ALCL"), single(b"FNAM"))
            else {
                continue;
            };
            if !label.zstr_is(name)
                || !fk_is(created, own, object)
                || created.kind != conv_translate::default::Kind::FormId
                || !matches!(placement.v(), V::Bytes(b) if b == [96, 0, 0, 0])
                || level.u32() != Some(0)
                || !flags.u32().is_some_and(|f| f & 0x80004 == 0x80004)
                || alias.iter().any(|e| matches!(&e.sig, b"ALFR" | b"ALFI" | b"ALFA" | b"ALFE" | b"ALEQ"))
            {
                continue;
            }
            mark_optional(&mut fields[start + 1 + flag_index]);
        }
    });
    Outcome::KEEP
}

fn add_storm_fabricator_wait_target(q: &Rq, fields: &mut Vec<Entry>) {
    if !q.is(0x006A_D506, "storm_regionboss") {
        return;
    }
    let mut objective = None;
    let mut lobby_target = None;
    let mut wait_end = None;
    let mut wait_has_target = false;
    for (index, e) in fields.iter().enumerate() {
        if e.is(b"QOBJ") || e.is(b"ANAM") {
            if objective == Some(10) {
                wait_end = Some(index);
            }
            objective = e.is(b"QOBJ").then(|| e.u16()).flatten();
        }
        if e.is(b"QSTA") {
            if objective == Some(5) {
                lobby_target = Some(e.clone());
            } else if objective == Some(10) {
                wait_has_target = true;
            }
        }
    }
    if !wait_has_target && let (Some(target), Some(index)) = (lobby_target, wait_end) {
        fields.insert(index, target);
    }
}

fn reference_alias_ranges(fields: &[Entry]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = None;
    for (i, e) in fields.iter().enumerate() {
        if e.is(b"ALST") {
            start = Some(i);
        } else if e.is(b"ALED") && let Some(s) = start.take() {
            ranges.push((s, i + 1));
        }
    }
    ranges
}

/// The one `ALFF` of each listed alias, checked against its expected ref type; `None` unless every listed
/// alias has exactly that shape (and none already has `ALFA`/`ALRT`).
fn alff_replacements(fields: &[Entry], expected: &[(u32, u32)]) -> Option<Vec<(usize, Entry)>> {
    let mut out = Vec::new();
    for (start, end) in reference_alias_ranges(fields) {
        let Some(alias_id) = fields[start].u32() else { continue };
        let Some(&(_, ref_type)) = expected.iter().find(|(a, _)| *a == alias_id) else { continue };
        if fields[start + 1..end].iter().any(|e| e.is(b"ALFA") || e.is(b"ALRT")) {
            return None;
        }
        let mut alffs = (start + 1..end).filter(|&i| fields[i].is(b"ALFF"));
        let at = alffs.next()?;
        if alffs.next().is_some() {
            return None;
        }
        let found = match fields[at].v() {
            V::Fk(k) => k.local & 0x00FF_FFFF,
            _ => fields[at].u32().unwrap_or_default() & 0x00FF_FFFF,
        };
        if found != ref_type {
            return None;
        }
        out.push((at, fields[at].clone()));
    }
    (out.len() == expected.len()).then_some(out)
}

fn alff_to_alfa(fields: &mut Vec<Entry>, replacements: Vec<(usize, Entry)>, location_alias: u32) {
    for (at, ref_type) in replacements.into_iter().rev() {
        fields[at] = Entry::uint(b"ALFA", location_alias);
        let mut alrt = ref_type;
        alrt.sig = *b"ALRT";
        fields.insert(at + 1, alrt);
    }
}

fn event_location_alias(id: u32, name: &str) -> [Entry; 6] {
    [
        Entry::uint(b"ALLS", id),
        Entry::str(b"ALID", name),
        Entry::uint(b"FNAM", 0),
        Entry::uint(b"ALFE", FO76_QUEST_EVENT_SCPT),
        Entry::uint(b"ALFD", FO4_QUEST_EVENT_LOCATION1),
        Entry::none(b"ALED"),
    ]
}

fn adapt_nuke_launch_card_patrol_location_ref_types(q: &Rq, fields: &mut Vec<Entry>) {
    if !(q.fo76 && q.local == NUKE_LAUNCH_CARD_PATROL_FORM_ID && q.eid.as_deref() == Some(NUKE_LAUNCH_CARD_PATROL_EID)) {
        return;
    }
    let id = NUKE_LAUNCH_CARD_PATROL_EVENT_LOCATION_ALIAS_ID;
    let Some(next_alias_index) = fields.iter().position(|e| e.is(b"ANAM") && e.u32() == Some(id)) else { return };
    if fields.iter().any(|e| e.is(b"ALLS") && e.u32() == Some(id)) {
        return;
    }
    let Some(replacements) = alff_replacements(fields, NUKE_LAUNCH_CARD_PATROL_LOCATION_REF_TYPES) else { return };
    alff_to_alfa(fields, replacements, id);
    fields[next_alias_index].set_u32_count(id + 1);
    for (k, e) in event_location_alias(id, NUKE_LAUNCH_CARD_PATROL_EVENT_LOCATION_ALIAS_EID).into_iter().enumerate() {
        fields.insert(next_alias_index + 1 + k, e);
    }
}

/// No location that can host the event has the vertibird's markers, so its start and departure use a placed
/// marker and the vertibird appears at the event's centre.
fn adapt_fly_swatter_location_ref_types(q: &Rq, own: u16, fields: &mut Vec<Entry>) {
    if !q.is(FLY_SWATTER_FORM_ID, FLY_SWATTER_EID) || !fields.iter().any(|e| e.is(b"ALLS") && e.u32() == Some(FLY_SWATTER_EVENT_LOCATION_ALIAS_ID)) {
        return;
    }
    let Some(replacements) = alff_replacements(fields, FLY_SWATTER_LOCATION_REF_TYPES) else { return };
    let own_key = |local| conv_translate::site::FormKey { plugin: own, local };
    for (at, ref_type) in replacements.into_iter().rev() {
        if ref_type.fk_key().map_or(ref_type.u32(), |k| Some(k.local)).is_some_and(|id| id & 0x00FF_FFFF == FLY_SWATTER_SPAWN_REF_TYPE) {
            alff_to_alfa(fields, vec![(at, Entry::fk(b"ALRT", own_key(FLY_SWATTER_CENTER_REF_TYPE)))], FLY_SWATTER_EVENT_LOCATION_ALIAS_ID);
            continue;
        }
        fields[at] = Entry::fk(b"ALFR", own_key(FLY_SWATTER_START_MARKER_REF));
        let end = fields[at..].iter().position(|e| e.is(b"ALED")).map_or(fields.len(), |i| at + i);
        let mut index = 0..;
        // The marker's old conditions ask the event location for its ref type.
        fields.retain(|e| {
            let i = index.next().unwrap();
            !(e.is(b"CTDA") && (at..end).contains(&i))
        });
    }
}

/// The mine field's objects are not converted, so its triggers have nothing to fill them with.
fn make_big_bloom_landmines_optional(q: &Rq, fields: &mut [Entry]) {
    if !q.is(0x0079_AA0F, "sse_bigbloom") {
        return;
    }
    let Some((start, end)) = alias_at(fields, b"ALST", BIG_BLOOM_LANDMINE_TRIGGERS_ALIAS_ID) else { return };
    if let Some(flags) = fields[start..end].iter_mut().find(|e| e.is(b"FNAM")) {
        mark_optional(flags);
    }
}

fn has_ref_type_condition(function: u16, form: u32) -> Entry {
    let mut condition = [0u8; 32];
    condition[4..8].copy_from_slice(&1.0_f32.to_le_bytes());
    condition[8..10].copy_from_slice(&function.to_le_bytes());
    condition[12..16].copy_from_slice(&form.to_le_bytes());
    condition[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
    Entry::bytes(b"CTDA", &condition)
}

/// `ALFF` searches by location ref type or keyword. FO4 has no such fill: it would take any reference that passes the
/// other conditions, or nothing at all when there are none.
fn ask_for_searched_type(fields: &mut Vec<Entry>, is_keyword: impl Fn(conv_translate::site::FormKey) -> bool) {
    for (start, end) in reference_alias_ranges(fields).into_iter().rev() {
        let alias = &fields[start..end];
        let Some(searched) = alias.iter().find(|e| e.is(b"ALFF")).and_then(Entry::fk_key) else { continue };
        if alias.iter().any(|e| QUST_ALIAS_FILL_SIGS.contains(&e.sig)) {
            continue;
        }
        let head = alias.iter().rposition(|e| matches!(&e.sig, b"ALST" | b"ALID" | b"FNAM" | b"ALFI" | b"ALCC")).unwrap_or(0);
        let function = if is_keyword(searched) { 560 } else { 561 };
        fields.insert(start + head + 1, has_ref_type_condition(function, searched.local));
    }
}

fn alias_at(fields: &[Entry], anchor: &[u8; 4], id: u32) -> Option<(usize, usize)> {
    let start = fields.iter().position(|e| e.is(anchor) && e.u32() == Some(id))?;
    let end = fields[start..].iter().position(|e| e.is(b"ALED"))? + start;
    Some((start, end))
}

/// RegionManagerScript relays these instances through the ILOC bridge. The speaker must
/// still resolve through the event location, including Audrey and Kevin's second sites.
pub fn storm_dialogue_location_event(q: &Rq, fields: &[Entry]) -> Option<usize> {
    if !q.fo76 {
        return None;
    }
    let (location, actor, ref_type) = match (q.local & 0x00FF_FFFF, q.eid.as_deref()?) {
        (0x727CD1, "storm_audrey_dialogue_instanced") => (1, 0, 0x72EE27),
        (0x7632F5, "storm_dialogue_kevin") => (2, 4, 0x763412),
        (0x7565B9, "storm_hilda_dialogue_instanced") => (3, 1, 0x72C014),
        (0x766427, "storm_hugo_dialogue_instanced") => (1, 2, 0x72EE2B),
        (0x762FEA, "storm_oberlin_dialogue_instanced") => (0, 2, 0x727C6E),
        (0x74F5BB, "storm_tunnsley_off-questdialogue") => (1, 0, 0x74F5EB),
        _ => return None,
    };
    if !fields.iter().any(|e| e.is(b"ENAM") && e.u32() == Some(ILOC_EVENT)) {
        return None;
    }
    let (start, end) = alias_at(fields, b"ALST", actor)?;
    let fill = alias_field_index(fields, start + 1..end, b"ALFA")?;
    if fields[fill].u32() != Some(location) || fill + 1 >= end || !fields[fill + 1].is(b"ALRT")
        || fields[fill + 1].fk_key()?.local != ref_type
    {
        return None;
    }
    let (start, end) = alias_at(fields, b"ALLS", location)?;
    let event = alias_field_index(fields, start + 1..end, b"ALFE")?;
    (fields[event].u32() == Some(ILOC_EVENT) && event + 1 < end && fields[event + 1].is(b"ALFD")
        && fields[event + 1].u32() == Some(FO4_QUEST_EVENT_LOCATION1)).then_some(event)
}

fn adapt_mom_active_location(q: &Rq, fields: &mut Vec<Entry>) {
    let (source_id, source_name, active_id, active_name) = if q.is(0x0034_5D52, "mom01") {
        (23, "LewisburgLocation", 2, "LewisburgLocationActive")
    } else if q.is(0x0035_7E7A, "mom04") {
        (8, "MoMBattleSiteSelectedLocation", 18, "MoMBattleSiteLocation")
    } else {
        return;
    };
    let Some((source_start, source_end)) = alias_at(fields, b"ALLS", source_id) else { return };
    let source = &fields[source_start + 1..source_end];
    if !source.iter().any(|e| e.is(b"ALID") && e.zstr_is_ci(source_name)) {
        return;
    }
    let Some(location) = source.iter().find(|e| e.is(b"ALFL") && e.fk_key().is_some()).cloned() else { return };
    let Some((start, end)) = alias_at(fields, b"ALLS", active_id) else { return };
    let active = &fields[start + 1..end];
    if !active.iter().any(|e| e.is(b"ALID") && e.zstr_is_ci(active_name))
        || active.iter().any(|e| !e.is(b"ALID") && !e.is(b"FNAM"))
    {
        return;
    }
    // FO76 filled this location at runtime; its dependent corpse/marker aliases must fill at FO4 quest start.
    fields.insert(end, location);
}

/// Nothing chooses the four hive locations, and their markers and hives can only fill while the quest starts.
fn choose_strange_brew_hives(q: &Rq, fields: &mut Vec<Entry>) {
    if !q.is(STRANGE_BREW_FORM_ID, STRANGE_BREW_EID) {
        return;
    }
    for &(chosen, hive) in STRANGE_BREW_HIVE_LOCATION_ALIASES {
        let Some((start, end)) = alias_at(fields, b"ALLS", hive) else { continue };
        let Some(location) = fields[start..end].iter().find(|e| e.is(b"ALFL")).cloned() else { continue };
        let Some((start, end)) = alias_at(fields, b"ALLS", chosen) else { continue };
        if !fields[start..end].iter().any(|e| e.is(b"ALFL")) {
            fields.insert(end, location);
        }
    }
}

fn adapt_trap_parent_location_fill(q: &Rq, fields: &mut [Entry]) {
    if !q.is(TRAP_FORM_ID, TRAP_EID) {
        return;
    }
    let Some((start, end)) = alias_at(fields, b"ALLS", TRAP_PARENT_LOCATION_ALIAS_ID) else { return };
    if fields[start + 1..end].iter().any(|e| e.is(b"CTDA")) {
        return;
    }
    let mut alfas = (start + 1..end).filter(|&i| fields[i].is(b"ALFA") && fields[i].u32() == Some(TRAP_LOCATION_ACTUAL_ALIAS_ID));
    let Some(at) = alfas.next() else { return };
    if alfas.next().is_some() {
        return;
    }
    fields[at] = has_ref_type_condition(FO4_LOCATION_HAS_REF_TYPE_FUNCTION, TRAP_SITE_LOCATION_REF_TYPE);
}

pub fn adapt_invaders_event_location_fill(q: &Rq, fields: &mut Vec<Entry>) {
    if !q.is(INVADERS_FORM_ID, INVADERS_EID) {
        return;
    }
    let Some((start, end)) = alias_at(fields, b"ALLS", INVADERS_EVENT_LOCATION_ALIAS_ID) else { return };
    if fields[start + 1..end].iter().any(|e| matches!(&e.sig, b"CTDA" | b"ALFL" | b"ALFA" | b"ALFE" | b"ALFD" | b"ALFF" | b"ALEQ" | b"ALEA")) {
        return;
    }
    fields.insert(end, has_ref_type_condition(FO4_LOCATION_HAS_REF_TYPE_FUNCTION, INVADERS_SITE_LOCATION_REF_TYPE));
}

fn make_roaming_encounter_aliases_script_filled(q: &Rq, fields: &mut [Entry]) {
    let local = q.local & 0x00FF_FFFF;
    if !q.fo76 {
        return;
    }
    let Some((_, eid)) = FO76_ROAMING_ENCOUNTER_QUESTS.iter().find(|(id, _)| *id == local) else { return };
    if q.eid.as_deref() != Some(*eid) {
        return;
    }
    let Some((_, alias_ids)) = ROAMING_ENCOUNTER_SCRIPT_FILLED_ALIASES.iter().find(|(id, _)| *id == local) else { return };
    let mut current = None;
    for e in fields.iter_mut() {
        if QUST_ALIAS_ANCHOR_SIGS.contains(&e.sig) {
            current = e.u32();
        } else if e.is(b"ALED") {
            current = None;
        } else if e.is(b"FNAM") && current.is_some_and(|a| alias_ids.contains(&a)) {
            mark_optional(e);
            current = None;
        }
    }
}

pub fn repair_mile_caravan_intro_cargo_alias(q: &Rq, own: u16, fields: &mut Vec<Entry>) {
    if !(q.fo76 && q.local == MILE_CARAVAN_INTRO_QUEST_FORM_ID && q.eid.as_deref() == Some(MILE_CARAVAN_INTRO_QUEST_EID)) {
        return;
    }
    let Some(scope) = fields.iter().position(|e| e.is(b"ANAM")).map(|i| i + 1) else { return };
    let mut cargo_start = None;
    for (i, e) in fields.iter().enumerate().skip(scope) {
        if e.is(b"ALST") && e.u32() == Some(MILE_CARAVAN_CARGO_ALIAS_ID) && cargo_start.replace(i).is_some() {
            return;
        }
    }
    let Some(cargo_start) = cargo_start else { return };
    let mut cargo_end = None;
    for (i, e) in fields.iter().enumerate().skip(cargo_start + 1) {
        if e.is(b"ALED") {
            cargo_end = Some(i);
            break;
        }
        if QUST_ALIAS_ANCHOR_SIGS.contains(&e.sig) {
            return;
        }
    }
    let Some(cargo_end) = cargo_end else { return };
    let cargo = &fields[cargo_start + 1..cargo_end];
    let mut names = cargo.iter().filter(|e| e.is(b"ALID"));
    if !names.next().is_some_and(|e| e.zstr_is("Cargo")) || names.next().is_some() || cargo.iter().any(|e| matches!(&e.sig, b"ALCO" | b"ALCA" | b"ALCL")) {
        return;
    }
    let mut bad = cargo.iter().enumerate().filter(|(_, e)| e.is(b"ALFR") && fk_is(e, own, MILE_CARAVAN_BAD_CARGO_REF_FORM_ID));
    let Some((bad_offset, _)) = bad.next() else { return };
    if bad.next().is_some() || cargo.iter().filter(|e| e.is(b"ALFR")).count() != 1 {
        return;
    }
    let at = cargo_start + 1 + bad_offset;
    let mut create_in_dead_brahmin = MILE_CARAVAN_DEAD_BRAHMIN_ALIAS_ID.to_le_bytes().to_vec();
    create_in_dead_brahmin.extend_from_slice(&QUST_CREATE_REFERENCE_IN_ALIAS.to_le_bytes());
    fields.splice(
        at..at + 1,
        [
            Entry::fk(b"ALCO", conv_translate::site::FormKey { plugin: own, local: MILE_CARAVAN_CARGO_MISC_FORM_ID }),
            Entry::bytes(b"ALCA", &create_in_dead_brahmin),
            Entry::uint(b"ALCL", QUST_CREATE_REFERENCE_DEFAULT_LEVEL as u32),
        ],
    );
}

pub fn remove_tw043_guard_startup_link(q: &Rq, own: u16, fields: &mut Vec<Entry>) {
    if !(q.fo76 && q.local == TW043_FORM_ID && q.eid.as_deref() == Some(TW043_EID)) {
        return;
    }
    let mut starts = fields.iter().enumerate().filter(|(_, e)| e.is(b"ALST") && e.u32() == Some(TW043_GUARD_ALIAS_ID)).map(|(i, _)| i);
    let Some(start) = starts.next() else { return };
    if starts.next().is_some() {
        return;
    }
    let Some(end) = fields[start + 1..].iter().position(|e| e.is(b"ALED")).map(|o| start + 1 + o) else { return };
    let guard = &fields[start + 1..end];
    if guard.iter().any(|e| QUST_ALIAS_ANCHOR_SIGS.contains(&e.sig)) {
        return;
    }
    let mut names = guard.iter().filter(|e| e.is(b"ALID"));
    if !names.next().is_some_and(|e| e.zstr_is("TW043Guard")) || names.next().is_some() {
        return;
    }
    let mut bases = guard.iter().filter(|e| e.is(b"ALCO"));
    if !bases.next().is_some_and(|e| fk_is(e, own, TW043_GUARD_BASE_FORM_ID)) || bases.next().is_some() {
        return;
    }
    let mut links = guard.iter().enumerate().filter(|(_, e)| e.is(b"ALLA"));
    let Some((link_offset, link)) = links.next() else { return };
    if links.next().is_some() {
        return;
    }
    let Some(p) = link.raw() else { return };
    if p.len() != 8
        || u32::from_le_bytes(p[0..4].try_into().unwrap()) != LINK_PROTECTRON_POD_FORM_ID
        || i32::from_le_bytes(p[4..8].try_into().unwrap()) != TW043_GUARD_POD_ALIAS_ID
    {
        return;
    }
    fields.remove(start + 1 + link_offset);
}

const ENCLAVE_EVENT_CENTERS: &[(u32, &str, u32, u32, u32)] = &[
    (0x003AF2, "enz01_above", 18, 3, 0x00BA1D),
    (0x00D02C, "enz04_bots", 11, 13, 0x3AAF4B),
    (0x00D053, "ens02_blast", 31, 25, 0x17CE71),
];

/// The landing pad makes its vertibird by script and keeps it switched off until it is called. FO4 lists no such actor at
/// its location, and leaves switched-off ones out of a search among actors.
fn call_the_waiting_vertibird(q: &Rq, fields: &mut Vec<Entry>) {
    const WORKSHOP: u32 = 16;
    if !q.is(0x24_5337, "sq_workshopvertibird") {
        return;
    }
    let Some((start, end)) = alias_at(fields, b"ALST", 14) else { return };
    let Some(role) = fields[start..end].iter().find(|e| e.is(b"ALRT")).and_then(Entry::fk_key) else { return };
    let Some(at) = fields[start..end].iter().position(|e| e.is(b"FNAM")).map(|i| start + i) else { return };
    let Some(flags) = fields[at].u32() else { return };
    fields[at].set_u32_count((flags | QUST_ALIAS_ALLOW_DISABLED_FLAG) & !QUST_ALIAS_ACTORS_ONLY_FLAG);
    let mut rest: Vec<Entry> = fields.drain(at + 1..end).filter(|e| !e.is(b"ALFA") && !e.is(b"ALRT")).collect();
    rest.splice(0..0, [Entry::uint(b"ALCC", WORKSHOP), has_ref_type_condition(561, role.local)]);
    fields.splice(at + 1..at + 1, rest);
}

/// Enclave events: FO76's `ALFF` search forced the event centre; FO4 resolves the same ref type inside a
/// location alias the local event producer fills.
fn adapt_enclave_event_center(q: &Rq, fields: &mut Vec<Entry>) {
    if !q.fo76 {
        return;
    }
    let Some(&(_, eid, selector_id, center_id, ref_type_id)) = ENCLAVE_EVENT_CENTERS.iter().find(|&&(id, ..)| q.local == id) else { return };
    if q.eid.as_deref() != Some(eid) {
        return;
    }
    let Some((selector_start, selector_end)) = alias_at(fields, b"ALST", selector_id) else { return };
    let selector = &fields[selector_start..selector_end];
    if !selector.iter().any(|e| e.is(b"ALFI") && e.u32() == Some(center_id)) {
        return;
    }
    let Some(ref_type) = selector.iter().find(|e| e.is(b"ALFF") && e.fk_key().is_some_and(|k| k.local == ref_type_id)).cloned() else { return };
    let Some((center_start, center_end)) = alias_at(fields, b"ALST", center_id) else { return };
    let center = &fields[center_start..center_end];
    if center.iter().any(|e| e.is(b"ALFA") || e.is(b"ALRT")) || !center.iter().any(|e| e.is(b"ALFR") && qust_alias_forced_reference_is_null(e)) {
        return;
    }
    let Some(next_alias_index) = fields.iter().position(|e| e.is(b"ANAM")) else { return };
    let Some(event_alias_id) = fields[next_alias_index].u32() else { return };
    let Some(next_alias_id) = event_alias_id.checked_add(1) else { return };
    if fields.iter().any(|e| QUST_ALIAS_ANCHOR_SIGS.contains(&e.sig) && e.u32().is_some_and(|id| id >= event_alias_id)) {
        return;
    }
    let Some(flags_index) = center.iter().position(|e| e.is(b"FNAM")) else { return };
    let Some(flags) = center[flags_index].u32() else { return };
    if flags & 0x800 == 0 {
        return;
    }
    let mut replacement: Vec<Entry> = center.iter().filter(|e| !e.is(b"ALFR")).cloned().collect();
    for e in replacement.iter_mut().filter(|e| e.is(b"FNAM")) {
        e.set_u32_count(flags & !0x800);
    }
    replacement.push(Entry::uint(b"ALFA", event_alias_id));
    let mut alrt = ref_type;
    alrt.sig = *b"ALRT";
    replacement.push(alrt);
    fields.splice(center_start..center_end, replacement);
    fields[next_alias_index].set_u32_count(next_alias_id);
    for (k, e) in event_location_alias(event_alias_id, "B21_EnclaveEventLocation").into_iter().enumerate() {
        fields.insert(next_alias_index + 1 + k, e);
    }
    // FO4 never looks up an alias itself once another one is forced into it.
    for (start, end) in reference_alias_ranges(fields).into_iter().rev() {
        if !fields[start + 1..end].iter().any(|e| e.is(b"ALFI") && e.u32() == Some(center_id)) {
            continue;
        }
        for i in (start + 1..end).rev() {
            if matches!(&fields[i].sig, b"ALFI" | b"ALFF" | b"CTDA") {
                fields.remove(i);
            } else if fields[i].is(b"FNAM") {
                let flags = fields[i].u32().unwrap_or_default();
                fields[i].set_u32_count(flags | QUST_ALIAS_OPTIONAL_FLAG);
            }
        }
    }
}

/// Fallout 4 puts a running quest whose dormancy location loads at the end of its greeting list, whatever its
/// priority, so the greeting of a lesser quest wins (Gearin' Up: the Beastmaster never offered the event).
fn drop_dormant_location(q: &Rq, fields: &mut Vec<Entry>) {
    if q.fo76 {
        fields.retain(|e| !e.is(b"LNAM"));
    }
}

/// The QUST runtime-scope strip: per-quest repairs, then FO76-only event types, objective `SNAM`s, FO76-only
/// alias subrecords and unprovable event fills go (their alias turns Optional).
pub fn strip_qust_runtime_scopes(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"QUST" {
        return Outcome::KEEP;
    }
    let q = Rq::of(world, c);
    let own = c.rec.key.plugin;
    let player = key(world, FO4_MASTER, FO4_PLAYER_REF_FORM_ID);
    edit(c, |fields| {
        drop_dormant_location(&q, fields);
        add_storm_fabricator_wait_target(&q, fields);
        adapt_nuke_launch_card_patrol_location_ref_types(&q, fields);
        adapt_fly_swatter_location_ref_types(&q, own, fields);
        make_big_bloom_landmines_optional(&q, fields);
        adapt_trap_parent_location_fill(&q, fields);
        adapt_mom_active_location(&q, fields);
        choose_strange_brew_hives(&q, fields);
        if let Some(event) = storm_dialogue_location_event(&q, fields) {
            fields[event].write_u32(FO76_QUEST_EVENT_SCPT);
        }
        adapt_invaders_event_location_fill(&q, fields);
        make_roaming_encounter_aliases_script_filled(&q, fields);
        force_player_into_player_search_aliases(&q, player, fields);
        adapt_enclave_event_center(&q, fields);
        call_the_waiting_vertibird(&q, fields);
        repair_mile_caravan_intro_cargo_alias(&q, own, fields);
        remove_tw043_guard_startup_link(&q, own, fields);
        if q.fo76 {
            ask_for_searched_type(fields, |k| world.sig_of(k) == Some(*b"KYWD"));
        }
        strip_fo4_shutdown_script_bindings(&q, fields);
        strip_rd01_enc02_dead_topic_bindings(&q, fields);
        strip_en07_invalid_code_topic_bindings(&q, fields);
        strip_unpicked_struct_aliases(&q, fields);
        let player_event_consumer_alias_ids = qust_vmad_player_event_consumer_alias_ids(fields);
        let remove_players_alias_ids = qust_vmad_remove_players_alias_ids(&q, fields);
        let reference1_event_alias_ids = qust_reference1_event_alias_ids(&q, fields);
        let reset_squad_bosses = q.is(0x0078_B59E, "rd01_enc04_enclavesquad");
        let reset_drill_rocks = q.is(0x0078_F7A1, "rd01_enc02_drill");
        let unlit_bonfire = q.is(0x0049_886E, "e01f_fasnacht");

        let mut retained: Vec<Entry> = Vec::with_capacity(fields.len());
        let mut after_next_alias_id = false;
        let mut in_objective = false;
        let mut current_alias_id = None;
        let mut current_alias_is_location = false;
        let mut current_alias_fnam_index: Option<usize> = None;
        let mut current_alias_lost_event_fill = false;
        let mut it = std::mem::take(fields).into_iter().peekable();
        while let Some(mut entry) = it.next() {
            if entry.is(b"ENAM") && entry.u32().is_some_and(|event| FO76_ONLY_QUST_EVENT_TYPES.contains(&event)) {
                continue;
            }
            if entry.is(b"QOBJ") {
                in_objective = true;
            }
            if entry.is(b"ANAM") {
                after_next_alias_id = true;
                in_objective = false;
                retained.push(entry);
                continue;
            }
            // Objective-scope SNAM is FO76's StageToSet; FO4 reads an unscoped SNAM as a SWF path.
            if in_objective && entry.is(b"SNAM") {
                continue;
            }
            if after_next_alias_id && QUST_ALIAS_SIGS.contains(&entry.sig) {
                if QUST_ALIAS_ANCHOR_SIGS.contains(&entry.sig) {
                    current_alias_is_location = entry.is(b"ALLS");
                    current_alias_id = entry.is(b"ALST").then(|| entry.u32()).flatten();
                    current_alias_fnam_index = None;
                    current_alias_lost_event_fill = false;
                }
                if entry.is(b"ALED") {
                    current_alias_id = None;
                    current_alias_is_location = false;
                    current_alias_fnam_index = None;
                    current_alias_lost_event_fill = false;
                    retained.push(entry);
                    continue;
                }
                if entry.is(b"ALFE") {
                    let event = entry.u32();
                    let event_data = it.peek().filter(|n| n.is(b"ALFD")).and_then(Entry::u32);
                    if current_alias_is_location && event.zip(event_data).is_some_and(|(e, d)| qust_location_event_alias_is_proven(e, d)) {
                        let data = it.next().expect("validated ALFD event data");
                        retained.push(entry);
                        retained.push(data);
                        continue;
                    }
                    if let (Some(alias_id), Some(event), Some(event_data)) = (current_alias_id, event, event_data)
                        && qust_event_alias_rewrites_to_reference1(alias_id, event, event_data, &reference1_event_alias_ids)
                    {
                        let mut data = it.next().expect("validated ALFD event data");
                        data.set_u32_count(FO4_QUEST_EVENT_REFERENCE1);
                        retained.push(entry);
                        retained.push(data);
                        continue;
                    }
                    if let (Some(alias_id), Some(event), Some(event_data)) = (current_alias_id, event, event_data)
                        && qust_event_alias_rewrites_to_player(alias_id, event, event_data, &player_event_consumer_alias_ids, &remove_players_alias_ids)
                    {
                        it.next();
                        retained.push(Entry::fk(b"ALFR", player));
                        continue;
                    }
                    if let (Some(_), Some(event), Some(event_data)) = (current_alias_id, event, event_data)
                        && qust_event_alias_is_proven(event, event_data)
                    {
                        let data = it.next().expect("validated ALFD event data");
                        retained.push(entry);
                        retained.push(data);
                        continue;
                    }
                    if event_data.is_some() {
                        it.next();
                    }
                    current_alias_lost_event_fill = true;
                    if let Some(fnam) = current_alias_fnam_index.and_then(|i| retained.get_mut(i)) {
                        mark_optional(fnam);
                    }
                    continue;
                }
                if entry.is(b"ALFD") {
                    current_alias_lost_event_fill = true;
                    if let Some(fnam) = current_alias_fnam_index.and_then(|i| retained.get_mut(i)) {
                        mark_optional(fnam);
                    }
                    continue;
                }
                if entry.is(b"ALFC") && current_alias_id.is_some() && entry.fk_key().is_some_and(|f| f.local & 0x00FF_FFFF != 0) {
                    retained.push(entry);
                    continue;
                }
                // FO76's script-filled `ALFR = NULL`: FO4 spells it as no fill subrecord at all.
                if entry.is(b"ALFR") && qust_alias_forced_reference_is_null(&entry) {
                    continue;
                }
                if QUST_DROP_SIGS.contains(&entry.sig) {
                    continue;
                }
                if entry.is(b"FNAM") {
                    if reset_squad_bosses && matches!(current_alias_id, Some(41..=43)) {
                        entry.set_u32_bits(QUST_ALIAS_ALLOW_DEAD_FLAG | QUST_ALIAS_ALLOW_DISABLED_FLAG);
                    } else if (reset_drill_rocks && current_alias_id == Some(42)) || (unlit_bonfire && current_alias_id == Some(61)) {
                        entry.set_u32_bits(QUST_ALIAS_ALLOW_DISABLED_FLAG);
                    }
                    if current_alias_lost_event_fill {
                        mark_optional(&mut entry);
                    }
                    current_alias_fnam_index = Some(retained.len());
                }
                retained.push(entry);
                continue;
            }
            if QUST_DROP_SIGS.contains(&entry.sig) {
                continue;
            }
            retained.push(entry);
        }
        *fields = retained;
    });
    Outcome::KEEP
}

fn qust_editor_id_autostart_disable_reason(q: &Rq) -> Option<&'static str> {
    if q.eid.as_deref() == Some("cb_highschoolpasystem_radioscenes") {
        return Some("explicit_high_school_pa_exclusion");
    }
    q.eid_is_test_or_dev().then_some("test_or_dev_editor_id")
}

/// FO76 `holotape_only` with displayable objectives: a dev/QA harness that would surface as an
/// untitled Pip-Boy entry, so it does not autostart.
fn qust_flags_autostart_disable_reason(flags: u64, has_displayed_objectives: bool) -> Option<&'static str> {
    (flags & FO76_QUST_FLAG_HOLOTAPE_ONLY != 0 && has_displayed_objectives).then_some("holotape_only_with_objectives")
}

fn qust_type_autostart_disable_reason(quest_type: u8) -> Option<&'static str> {
    match quest_type {
        FO76_QUST_TYPE_PUBLIC_EVENT => Some("quest_type_public_event"),
        FO76_QUST_TYPE_EVENT => Some("quest_type_event"),
        _ => None,
    }
}

fn autostart_disabled_warning(world: &World, c: &Cand, q: &Rq, reason: &str, source_flags: u16) -> Warning {
    let plugin = world.names.name(c.rec.key.plugin);
    let eid = q.eid.as_deref().unwrap_or("<none>");
    Warning::new("qust_start_game_disabled", format!("form={plugin}:{:06X};editor_id={eid};reason={reason};source_flags=0x{source_flags:04X}", c.rec.key.local))
}

// DLCRobot.esm owns the real controller (0008BA). The FO76 copy has no fragment script
// and its stale DLC property IDs resolve to unrelated objects in SeventySix.esm.
fn retire_automatron_duplicate(q: &Rq, fields: &mut Vec<Entry>) -> Option<u16> {
    if !q.is(0x5690FE, "dlc01masterquest") {
        return None;
    }
    const RUN_ON_START: u8 = 0x02;
    let mut disabled = None;
    fields.retain_mut(|e| {
        if e.is(b"DNAM") {
            disabled = suppress_quest_autostart(&mut e.data);
        } else if e.is(b"INDX") && e.data.len() == 4 && e.u16() == Some(10) {
            e.data[2] &= !RUN_ON_START;
        }
        !e.is(b"VMAD")
    });
    disabled
}

/// FO76 QUST `DATA` becomes FO4 `DNAM` (before the map drops `DATA`): flags (low 16 bits, RunOnce cleared for
/// repeatable quests), priority, delay, quest type; startup suppressed for events and dev quests, forced for
/// the allowlisted ones.
pub fn convert_qust_data_to_fo4_dnam(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"QUST" {
        return Outcome::KEEP;
    }
    let q = Rq::of(world, c);
    let mut fields = take(c);
    let editor_id_disable_reason = qust_editor_id_autostart_disable_reason(&q);
    let has_daily_repeat_controller = qust_has_daily_repeat_controller(&q, &fields);
    let is_repeatable_event = qust_is_repeatable_event(&q) || storm_dialogue_location_event(&q, &fields).is_some();
    let is_burn_grunt_hunt_autorestart = qust_is_burn_grunt_hunt_autorestart(&q, &fields);
    let has_displayed_objectives = fields.iter().any(|e| e.is(b"QOBJ"));
    let force_autostart_flags = qust_autostart_fallback_flags(&q);
    let mut disabled = None;
    if fields.iter().any(|e| e.is(b"DNAM")) {
        for e in fields.iter_mut().filter(|e| e.is(b"DNAM")) {
            let Some(bytes) = e.raw_mut() else { continue };
            if (has_daily_repeat_controller || is_repeatable_event || is_burn_grunt_hunt_autorestart) && bytes.len() >= 2 {
                let flags = u16::from_le_bytes([bytes[0], bytes[1]]) & !QUST_DNAM_FLAG_RUN_ONCE;
                bytes[0..2].copy_from_slice(&flags.to_le_bytes());
            }
            if let Some(reason) = editor_id_disable_reason.or_else(|| bytes.get(8).and_then(|&t| qust_type_autostart_disable_reason(t)))
                && let Some(source_flags) = suppress_quest_autostart(bytes)
            {
                disabled = Some((reason, source_flags));
            }
        }
    } else {
        for e in fields.iter_mut().filter(|e| e.is(b"DATA")) {
            let Some(bytes) = e.raw() else { continue };
            let Some(source) = parse_fo76_qust_data(bytes) else {
                put(c, fields);
                return Outcome::KEEP;
            };
            let mut dnam = build_fo4_qust_dnam_with_daily_repeat_controller(source, has_daily_repeat_controller, is_repeatable_event || is_burn_grunt_hunt_autorestart);
            if let Some(reason) = editor_id_disable_reason
                .or_else(|| qust_type_autostart_disable_reason(source.quest_type))
                .or_else(|| qust_flags_autostart_disable_reason(source.flags, has_displayed_objectives))
                && let Some(source_flags) = suppress_quest_autostart(&mut dnam)
            {
                disabled = Some((reason, source_flags));
            }
            *e = Entry::bytes(b"DNAM", &dnam);
            break;
        }
    }
    if force_autostart_flags != 0 {
        force_qust_autostart_flags(&mut fields, force_autostart_flags);
    }
    if let Some(source_flags) = retire_automatron_duplicate(&q, &mut fields) {
        disabled = Some(("duplicate_automatron_controller", source_flags));
    }
    put(c, fields);
    if let Some((reason, source_flags)) = disabled {
        let w = autostart_disabled_warning(world, c, &q, reason, source_flags);
        c.rec.warnings.push(w);
    }
    Outcome::KEEP
}

const FISHING_CONTRACTS: [(u32, &str); 5] = [
    (0x7BD0A8, "fishing_mq01_changelocation"),
    (0x7ACB4C, "fishing_mq01_casting"),
    (0x7B95E1, "fishing_bigfish"),
    (0x7B7338, "fishing_fishermansrest_dialogue"),
    (0x7D18D3, "fishing_mq01_casting_radio"),
];

/// Fishing quests share their cast between per-player quests in FO76: aliases allow reserved refs, the
/// big-fish voice is fixed, and the starter's player alias is forced to the player.
pub fn adapt_fishing_quest_aliases(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"QUST" || !from_fo76(world, c) {
        return Outcome::KEEP;
    }
    let q = Rq::of(world, c);
    if !FISHING_CONTRACTS.iter().any(|(id, name)| q.local == *id && q.eid.as_deref() == Some(*name)) {
        return Outcome::KEEP;
    }
    let own = c.rec.key.plugin;
    let starter = q.local == 0x7BD0A8;
    let player = key(world, FO4_MASTER, FO4_PLAYER_REF_FORM_ID);
    edit(c, |fields| {
        let mut alias = None;
        fields.retain_mut(|e| {
            match &e.sig {
                b"ALST" | b"ALLS" => alias = e.u32(),
                b"ALED" => alias = None,
                b"FNAM" if alias.is_some() => {
                    if let Some(flags) = e.u32() {
                        *e = Entry::uint(b"FNAM", flags | 0x200);
                    }
                }
                b"VTCK" if q.local == 0x7B95E1 && alias == Some(3) => {
                    if fk_is(e, own, 0x7ACD7A) {
                        *e = Entry::fk(b"VTCK", conv_translate::site::FormKey { plugin: own, local: 0x7ACD7E });
                    }
                }
                b"ALFD" if starter && alias == Some(0) => return false,
                b"ALFE" if starter && alias == Some(0) => *e = Entry::fk(b"ALFR", player),
                _ => {}
            }
            true
        });
    });
    Outcome::KEEP
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DirectStartKind {
    PlayerReference,
    ModuleLocation,
    SpecificLocation(u32),
}

struct DirectStartRule {
    local: u32,
    eid: &'static str,
    anchor: [u8; 4],
    alias_id: u32,
    alias_name: &'static str,
    event_data: u32,
    kind: DirectStartKind,
}

const fn player_rule(local: u32, eid: &'static str, alias_id: u32, alias_name: &'static str) -> DirectStartRule {
    DirectStartRule { local, eid, anchor: *b"ALST", alias_id, alias_name, event_data: FO76_QUEST_EVENT_REFERENCE3, kind: DirectStartKind::PlayerReference }
}

const fn module_location_rule(local: u32, eid: &'static str) -> DirectStartRule {
    DirectStartRule { local, eid, anchor: *b"ALLS", alias_id: 3, alias_name: "ModuleLocation", event_data: FO4_QUEST_EVENT_LOCATION1, kind: DirectStartKind::ModuleLocation }
}

const RD01_GLEAMING_DEPTHS_LOCATION_FORM_ID: u32 = 0x0077_0117;

const fn raid_module_location_rule(local: u32, eid: &'static str, alias_id: u32) -> DirectStartRule {
    DirectStartRule {
        local,
        eid,
        anchor: *b"ALLS",
        alias_id,
        alias_name: "ModuleLocation",
        event_data: FO4_QUEST_EVENT_LOCATION1,
        kind: DirectStartKind::SpecificLocation(RD01_GLEAMING_DEPTHS_LOCATION_FORM_ID),
    }
}

const DIRECT_START_ALIAS_RULES: &[DirectStartRule] = &[
    player_rule(0x006B_AA3D, "xpd_ac01_mission_tax", 19, "ExpeditionLeader"),
    player_rule(0x006B_231C, "xpd_ac02_mission_sensation", 19, "ExpeditionLeader"),
    player_rule(0x0062_74EC, "xpd_pitt01_mission", 19, "ExpeditionLeader"),
    player_rule(0x0064_8280, "xpd_pitt02_mission", 19, "ExpeditionLeader"),
    player_rule(0x0064_6E8B, "xpd_hubre_takephoto_camerashy", 1, "Player"),
    player_rule(0x0064_22F9, "xpd_hubre_lostandfound_chessproblem", 1, "Player"),
    player_rule(0x0064_53B9, "xpd_hubre_repairrobot_conversionerror", 1, "Player"),
    player_rule(0x0064_7FC1, "xpd_hubre_repairrobot_dogexmachina", 1, "Player"),
    player_rule(0x0063_272C, "xpd_hubre_settledispute_garbageday", 1, "Player"),
    player_rule(0x0064_5790, "xpd_hubre_lostandfound_honorroll", 1, "Player"),
    player_rule(0x0063_3790, "xpd_hubre_takephoto_hotelmakeover", 1, "Player"),
    player_rule(0x0064_9ED9, "xpd_hubre_takephoto_impostorsyndrome", 1, "Player"),
    player_rule(0x0064_BAD0, "xpd_hubre_takephoto_letterstohome", 1, "Player"),
    player_rule(0x0064_A88E, "xpd_hubre_settledispute_loversquarrel", 1, "Player"),
    player_rule(0x0064_ACD7, "xpd_hubre_repairrobot_mrmakeover", 1, "Player"),
    player_rule(0x0064_54DF, "xpd_hubre_takephoto_nosurprises", 1, "Player"),
    player_rule(0x0064_3EB9, "xpd_hubre_lostandfound_readingmaterial", 1, "Player"),
    player_rule(0x0064_A14E, "xpd_hubre_settledispute_responderrecruitment", 1, "Player"),
    player_rule(0x0064_5D90, "xpd_hubre_repairrobot_fussfungle", 1, "Player"),
    player_rule(0x0064_7A3E, "xpd_hubre_repairrobot_toothache", 1, "Player"),
    player_rule(0x0064_78A4, "xpd_hubre_settledispute_ultimateshowdown", 1, "Player"),
    player_rule(0x0064_DBEF, "xpd_hubre_settledispute_weaponofchoice", 1, "Player"),
    player_rule(0x006D_5082, "xpd_ac_dialogue_billy", 2, "Player"),
    player_rule(0x006C_3517, "xpd_ac_dialogue_sal", 2, "Player"),
    player_rule(0x006F_A1DF, "xpd_ac_dialogue_mothercharlotte", 2, "Player"),
    player_rule(0x006F_AA69, "xpd_ac_dialogue_veraciocruz", 2, "Player"),
    module_location_rule(0x0064_BC52, "xpd_module_assassination"),
    module_location_rule(0x0064_D26C, "xpd_module_freeprisoners"),
    module_location_rule(0x006B_ABB6, "xpd_module_race"),
    module_location_rule(0x0065_07B5, "xpd_module_proximitytracker"),
    module_location_rule(0x0064_DD30, "xpd_module_gatheranddeposit"),
    module_location_rule(0x0064_BC50, "xpd_module_solvelocks"),
    module_location_rule(0x0064_CD4E, "xpd_module_repelenemies"),
    module_location_rule(0x0064_EA14, "xpd_module_defendnpc"),
    module_location_rule(0x0064_CD4D, "xpd_module_carryandthrow"),
    module_location_rule(0x0064_C2D0, "xpd_module_objectdestruction"),
    raid_module_location_rule(0x0077_2A47, "rd01_enc01_bot", 1),
    raid_module_location_rule(0x0078_F7A1, "rd01_enc02_drill", 0),
    raid_module_location_rule(0x0078_B59E, "rd01_enc04_enclavesquad", 1),
    raid_module_location_rule(0x0078_8127, "rd01_enc05_researchlab", 0),
    raid_module_location_rule(0x0078_6D41, "rd01_enc06_scorchtongue", 1),
];

fn alias_field_index(fields: &[Entry], range: std::ops::Range<usize>, sig: &[u8; 4]) -> Option<usize> {
    range.into_iter().find(|&i| fields[i].is(sig))
}

fn adapt_player_alias(player: conv_translate::site::FormKey, fields: &mut Vec<Entry>, start: usize, end: usize) {
    let already_forced = fields[start..end].iter().any(|e| e.is(b"ALFR") && e.fk_key().is_some_and(|k| k.local & 0x00FF_FFFF == FO4_PLAYER_REF_FORM_ID && k.plugin == player.plugin));
    if already_forced && !fields[start..end].iter().any(|e| e.is(b"ALFE") || e.is(b"ALFD")) {
        return;
    }
    let Some(event_index) = alias_field_index(fields, start..end, b"ALFE") else { return };
    let Some(event_data_index) = alias_field_index(fields, start..end, b"ALFD") else { return };
    if event_data_index != event_index + 1 || fields[event_index].u32() != Some(FO76_QUEST_EVENT_SCPT) || fields[event_data_index].u32() != Some(FO76_QUEST_EVENT_REFERENCE3) {
        return;
    }
    fields[event_index] = Entry::fk(b"ALFR", player);
    fields.remove(event_data_index);
}

fn adapt_module_location_alias(fields: &mut [Entry], start: usize, end: usize) {
    let Some(flags_index) = alias_field_index(fields, start..end, b"FNAM") else { return };
    let Some(flags) = fields[flags_index].u32() else { return };
    let Some(event_index) = alias_field_index(fields, start..end, b"ALFE") else { return };
    let Some(event_data_index) = alias_field_index(fields, start..end, b"ALFD") else { return };
    if flags & QUST_ALIAS_OPTIONAL_FLAG != 0
        || event_data_index != event_index + 1
        || fields[event_index].u32() != Some(FO76_QUEST_EVENT_SCPT)
        || fields[event_data_index].u32() != Some(FO4_QUEST_EVENT_LOCATION1)
    {
        return;
    }
    mark_optional(&mut fields[flags_index]);
}

fn force_specific_location_alias(own: u16, fields: &mut Vec<Entry>, start: usize, end: usize, location: u32) {
    let Some(event_index) = alias_field_index(fields, start..end, b"ALFE") else { return };
    if !fields.get(event_index + 1).is_some_and(|e| e.is(b"ALFD")) || fields[event_index].u32() != Some(FO76_QUEST_EVENT_SCPT) {
        return;
    }
    fields[event_index] = Entry::fk(b"ALFL", conv_translate::site::FormKey { plugin: own, local: location });
    fields.remove(event_index + 1);
}

/// FO4's find-matching fill skips the player and takes any other reference the conditions allow, so a
/// "find a player" alias held objects (`MTNM04_Guest`: everything within 45000 units), or nothing without conditions,
/// which keeps the quest from starting (`RE_SceneCMB02`). The player is forced in
/// instead; FO4 still tests the alias conditions on a forced reference.
fn force_player_into_player_search_aliases(q: &Rq, player: conv_translate::site::FormKey, fields: &mut Vec<Entry>) {
    if !q.fo76 {
        return;
    }
    let mut at = 0;
    while let Some(start) = fields[at..].iter().position(|e| e.is(b"ALST")).map(|o| at + o) {
        let Some(end) = fields[start..].iter().position(|e| e.is(b"ALED")).map(|o| start + o) else { return };
        at = end;
        let Some(flags) = alias_field_index(fields, start..end, b"FNAM") else { continue };
        // ALCS and ALMI open a collection right before its ALST; a collection holds no forced reference.
        let collection = fields[start.saturating_sub(2)..end].iter().any(|e| e.is(b"ALCS"));
        let searches = fields[flags].u32().is_some_and(|f| f & FO76_QUST_ALIAS_PLAYER_FLAG != 0)
            && fields[start..end].iter().any(|e| e.is(b"CTDA") || (e.is(b"ALCC") && !collection))
            && !fields[start..end].iter().any(|e| QUST_ALIAS_FILL_SIGS.contains(&e.sig));
        if !searches {
            continue;
        }
        fields[flags].set_u32_bits(QUST_ALIAS_ALLOW_RESERVED_FLAG);
        // FO4 reads ALCC as a search again, whatever fill came before it.
        if let Some(closest) = alias_field_index(fields, start..end, b"ALCC") {
            fields.remove(closest);
        }
        let flags = alias_field_index(fields, start..end, b"FNAM").expect("alias flags");
        fields.insert(flags + 1, Entry::fk(b"ALFR", player));
    }
}

/// Quests FO4 starts directly (expeditions, hub REs, raid modules) have no story event to fill their event
/// aliases: the player alias is forced to the player, module locations go Optional or are forced.
pub fn adapt_direct_start_quest_aliases(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"QUST" || !from_fo76(world, c) {
        return Outcome::KEEP;
    }
    let local = c.rec.key.local & 0x00FF_FFFF;
    let own = c.rec.key.plugin;
    let player = key(world, FO4_MASTER, FO4_PLAYER_REF_FORM_ID);
    edit(c, |fields| {
        let Some(editor_id) = fields.iter().find(|e| e.is(b"EDID")) else { return };
        let Some(rule) = DIRECT_START_ALIAS_RULES.iter().find(|r| r.local == local && editor_id.zstr_is_ci(r.eid)) else { return };
        let Some(start) = fields.iter().position(|e| e.is(&rule.anchor) && e.u32() == Some(rule.alias_id)) else { return };
        let Some(end) = fields[start + 1..].iter().position(|e| e.is(b"ALED")).map(|o| start + 1 + o + 1) else { return };
        let Some(name_index) = alias_field_index(fields, start..end, b"ALID") else { return };
        if !fields[name_index].zstr_is_ci(rule.alias_name) {
            return;
        }
        let Some(event_data_index) = alias_field_index(fields, start..end, b"ALFD") else {
            if rule.kind == DirectStartKind::PlayerReference {
                adapt_player_alias(player, fields, start, end);
            }
            return;
        };
        if fields[event_data_index].u32() != Some(rule.event_data) {
            return;
        }
        match rule.kind {
            DirectStartKind::PlayerReference => adapt_player_alias(player, fields, start, end),
            DirectStartKind::ModuleLocation => adapt_module_location_alias(fields, start, end),
            DirectStartKind::SpecificLocation(location) => force_specific_location_alias(own, fields, start, end, location),
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_translate::site::FormKey;

    #[test]
    fn storm_dialogue_requires_the_original_location_and_speaker_pair() {
        let mut q = Rq { fo76: true, local: 0x727CD1, eid: Some("storm_audrey_dialogue_instanced".into()) };
        let mut fields = vec![Entry::uint(b"ENAM", ILOC_EVENT)];
        fields.extend(event_location_alias(1, "InstancedLocation"));
        fields[4].write_u32(ILOC_EVENT);
        fields.extend([
            Entry::uint(b"ALST", 0), Entry::uint(b"ALFA", 1),
            Entry::fk(b"ALRT", FormKey { plugin: 0, local: 0x72EE27 }), Entry::none(b"ALED"),
        ]);
        assert!(qust_has_untranslatable_event_alias_for_source(&q, &fields));
        let event = storm_dialogue_location_event(&q, &fields).unwrap();
        assert_eq!(event, 4);
        let mut adapted = fields.clone();
        adapted[event].write_u32(FO76_QUEST_EVENT_SCPT);
        assert!(!qust_has_untranslatable_event_alias_for_source(&q, &adapted));
        assert_eq!(adapted[event + 1].u32(), Some(FO4_QUEST_EVENT_LOCATION1));
        assert_eq!(&adapted[7..], &fields[7..]);
        q.fo76 = false;
        assert_eq!(storm_dialogue_location_event(&q, &fields), None);
        q.fo76 = true;
        fields[5].write_u32(FO76_QUEST_EVENT_PLAYER1);
        assert_eq!(storm_dialogue_location_event(&q, &fields), None);
        fields[5].write_u32(FO4_QUEST_EVENT_LOCATION1);
        fields[9] = Entry::fk(b"ALRT", FormKey { plugin: 0, local: 0x75CBEE });
        assert_eq!(storm_dialogue_location_event(&q, &fields), None);
    }

    #[test]
    fn a_player_search_alias_gets_the_player() {
        let player = FormKey { plugin: 1, local: FO4_PLAYER_REF_FORM_ID };
        let alias = |flags: u32, extra: Entry| {
            vec![Entry::uint(b"ALST", 1), Entry::uint(b"FNAM", flags), Entry::uint(b"ALCC", 0), extra, Entry::none(b"ALED")]
        };
        let condition = || Entry::bytes(b"CTDA", &[0; 32]);
        let run = |fo76, mut fields: Vec<Entry>| {
            let q = Rq { fo76, local: 0x04E257, eid: Some("mtnm04_guest".into()) };
            force_player_into_player_search_aliases(&q, player, &mut fields);
            fields
        };
        let searching = [alias(0x0400_0002, condition()), alias(0x0400_0002, condition())].concat();
        let forced = [
            Entry::uint(b"ALST", 1), Entry::uint(b"FNAM", 0x0400_0202), Entry::fk(b"ALFR", player), condition(), Entry::none(b"ALED"),
        ];
        assert_eq!(run(true, searching.clone()), [forced.clone(), forced].concat());
        assert_eq!(run(false, searching.clone()), searching);
        let bare = run(true, alias(0x0400_0000, Entry::uint(b"VTCK", 0)));
        assert!(bare.iter().any(|e| e.is(b"ALFR")) && !bare.iter().any(|e| e.is(b"ALCC")), "a search without conditions");
        for other in [alias(0x2, condition()), alias(0x0400_0002, Entry::uint(b"ALUA", 7)), alias(0x0400_0002, Entry::none(b"ALCS"))] {
            assert_eq!(run(true, other.clone()), other);
        }
    }

    #[test]
    fn a_failed_training_course_can_be_started_again() {
        let source = parse_fo76_qust_data(&[&0x0380_8100_u64.to_le_bytes()[..], &[50, 0, 0, 0], &[0; 4], &[1, 0, 0, 0]].concat()).unwrap();
        let run_once = |local, eid: &str| {
            let q = Rq { fo76: true, local, eid: Some(eid.into()) };
            let dnam = build_fo4_qust_dnam_with_daily_repeat_controller(source, false, qust_is_repeatable_event(&q));
            u16::from_le_bytes([dnam[0], dnam[1]]) & QUST_DNAM_FLAG_RUN_ONCE != 0
        };
        assert!(!run_once(0x08D23B, "en05_marksmanshiptraining"));
        assert!(!run_once(0x09C824, "en05_obstaclecourse"));
        assert!(!run_once(0x0714FE, "en01_mq_bunker"));
        assert!(!run_once(0x071505, "en01_mq_bunker_master"));
        assert!(run_once(0x08C881, "en05_patriotismcourse"));
        assert!(!run_once(0x00D783, "mtr06_physicalexam"));
        assert!(!run_once(0x6274EC, "xpd_pitt01_mission"));
        assert!(!run_once(0x54A71B, "w05_daily_f01_radio"));
        assert!(!run_once(0x04E89B, "bos02_dmv_support"));
    }

    #[test]
    fn fly_swatter_uses_a_placed_marker_and_the_event_centre() {
        let q = Rq { fo76: true, local: FLY_SWATTER_FORM_ID, eid: Some(FLY_SWATTER_EID.into()) };
        let alias = |id, ref_type| {
            vec![
                Entry::uint(b"ALST", id), Entry::uint(b"FNAM", 0), Entry::fk(b"ALFF", FormKey { plugin: 0, local: ref_type }),
                Entry::bytes(b"CTDA", &[0; 32]), Entry::none(b"ALED"),
            ]
        };
        let mut fields = vec![Entry::uint(b"ALLS", 6), Entry::none(b"ALED")];
        for &(id, ref_type) in FLY_SWATTER_LOCATION_REF_TYPES {
            fields.extend(alias(id, ref_type));
        }
        adapt_fly_swatter_location_ref_types(&q, 0, &mut fields);
        let sigs = |id| {
            let (start, end) = alias_at(&fields, b"ALST", id).unwrap();
            fields[start + 2..end].iter().map(|e| e.sig).collect::<Vec<_>>()
        };
        assert_eq!((sigs(2), sigs(11)), (vec![*b"ALFR"], vec![*b"ALFR"]));
        assert_eq!(sigs(4), [*b"ALFA", *b"ALRT", *b"CTDA"]);
        let (spawn, _) = alias_at(&fields, b"ALST", 4).unwrap();
        assert!(fk_is(&fields[spawn + 3], 0, FLY_SWATTER_CENTER_REF_TYPE));
        let (start, _) = alias_at(&fields, b"ALST", 11).unwrap();
        assert!(fk_is(&fields[start + 2], 0, FLY_SWATTER_START_MARKER_REF));
    }

    #[test]
    fn an_enclave_event_looks_up_its_centre_at_its_own_place() {
        let q = Rq { fo76: true, local: 0x00D053, eid: Some("ens02_blast".into()) };
        let search = |id, flags| {
            vec![
                Entry::uint(b"ALST", id), Entry::uint(b"FNAM", flags), Entry::uint(b"ALFI", 25), Entry::bytes(b"CTDA", &[0; 32]),
                Entry::fk(b"ALFF", FormKey { plugin: 0, local: 0x17CE71 }), Entry::none(b"ALED"),
            ]
        };
        let centre = vec![
            Entry::uint(b"ALST", 25), Entry::uint(b"FNAM", 0x808), Entry::fk(b"ALFR", FormKey { plugin: 0, local: 0 }), Entry::none(b"ALED"),
        ];
        let mut fields = [vec![Entry::uint(b"ANAM", 64)], search(31, 0x8), search(32, 0xA), centre].concat();
        adapt_enclave_event_center(&q, &mut fields);
        let alias = |id| {
            let (start, end) = alias_at(&fields, b"ALST", id).unwrap();
            (fields[start + 1].u32().unwrap(), fields[start + 2..end].iter().map(|e| e.sig).collect::<Vec<_>>())
        };
        assert_eq!(alias(25), (0x8, vec![*b"ALFA", *b"ALRT"]));
        assert_eq!((alias(31), alias(32)), ((0xA, vec![]), (0xA, vec![])));
        assert!(alias_at(&fields, b"ALLS", 64).is_some());
    }

    #[test]
    fn a_search_keeps_the_type_it_looks_for() {
        let search = |id, rest: Vec<Entry>| [vec![Entry::uint(b"ALST", id), Entry::uint(b"FNAM", 0)], rest, vec![Entry::none(b"ALED")]].concat();
        let searched = |local| Entry::fk(b"ALFF", FormKey { plugin: 0, local });
        let distance = Entry::bytes(b"CTDA", &[1; 32]);
        let forced = Entry::fk(b"ALFR", FormKey { plugin: 0, local: 0 });
        let mut fields = [
            search(1, vec![Entry::uint(b"ALCC", 0), searched(0x549DE5)]),
            search(2, vec![distance.clone(), searched(0x05231A)]),
            search(3, vec![forced.clone(), searched(0x7697F6)]),
        ]
        .concat();
        ask_for_searched_type(&mut fields, |k| k.local == 0x05231A);
        let expected = [
            search(1, vec![Entry::uint(b"ALCC", 0), has_ref_type_condition(561, 0x549DE5), searched(0x549DE5)]),
            search(2, vec![has_ref_type_condition(560, 0x05231A), distance, searched(0x05231A)]),
            search(3, vec![forced, searched(0x7697F6)]),
        ]
        .concat();
        assert_eq!(fields, expected);
    }

    #[test]
    fn the_call_finds_the_vertibird_that_waits_switched_off() {
        let slot = |flags, fill: Vec<Entry>| {
            [vec![Entry::uint(b"ALST", 14), Entry::uint(b"FNAM", flags)], fill, vec![Entry::uint(b"ALPC", 1), Entry::none(b"ALED")]].concat()
        };
        let mut fields = slot(0xC0001, vec![Entry::uint(b"ALFA", 18), Entry::fk(b"ALRT", FormKey { plugin: 0, local: 0x04DFD3 })]);
        call_the_waiting_vertibird(&Rq { fo76: true, local: 0x24_5337, eid: Some("sq_workshopvertibird".into()) }, &mut fields);
        assert_eq!(fields, slot(0x80081, vec![Entry::uint(b"ALCC", 16), has_ref_type_condition(561, 0x04DFD3)]));
    }

    #[test]
    fn a_quest_keeps_its_priority_among_the_greetings() {
        let source = vec![Entry::uint(b"DNAM", 0), Entry::uint(b"LNAM", 0x7D6A9A), Entry::uint(b"ALST", 1)];
        for (fo76, kept) in [(true, 2), (false, 3)] {
            let mut fields = source.clone();
            drop_dormant_location(&Rq { fo76, local: 0x7F1E8A, eid: Some("burn_e01_gear".into()) }, &mut fields);
            assert_eq!(fields.len(), kept);
            assert!(fields[0].is(b"DNAM") && fields[kept - 1].is(b"ALST"));
        }
    }

    #[test]
    fn strange_brew_has_four_hive_locations_at_its_start() {
        let q = Rq { fo76: true, local: STRANGE_BREW_FORM_ID, eid: Some(STRANGE_BREW_EID.into()) };
        let mut fields = Vec::new();
        for id in 28..=39 {
            fields.extend([Entry::uint(b"ALLS", id), Entry::fk(b"ALFL", FormKey { plugin: 0, local: id }), Entry::none(b"ALED")]);
        }
        for id in [26, 41, 42, 43] {
            fields.extend([Entry::uint(b"ALLS", id), Entry::uint(b"FNAM", QUST_ALIAS_OPTIONAL_FLAG), Entry::none(b"ALED")]);
        }
        choose_strange_brew_hives(&q, &mut fields);
        let once = fields.clone();
        choose_strange_brew_hives(&q, &mut fields);
        assert_eq!(fields, once);
        for &(chosen, hive) in STRANGE_BREW_HIVE_LOCATION_ALIASES {
            let (start, end) = alias_at(&fields, b"ALLS", chosen).unwrap();
            assert_eq!(end - start, 3);
            assert!(fk_is(&fields[start + 2], 0, hive));
        }
    }

    #[test]
    fn suppressed_autostart_clears_starts_enabled_too() {
        for (source, target) in [(0x8111_u16, 0x8100_u16), (0x8511, 0x8500), (0x0010, 0x0000)] {
            let mut dnam = [source.to_le_bytes().as_slice(), &[0; 10]].concat();
            assert_eq!(suppress_quest_autostart(&mut dnam), Some(source));
            assert_eq!(u16::from_le_bytes([dnam[0], dnam[1]]), target);
        }
        assert_eq!(suppress_quest_autostart(&mut [0x08, 0x01]), None);
    }

    #[test]
    fn automatron_duplicate_retires_only_the_fo76_startup_payload() {
        let q = Rq { fo76: true, local: 0x5690FE, eid: Some("dlc01masterquest".into()) };
        let original = vec![
            Entry::str(b"EDID", "DLC01MasterQuest"),
            Entry::bytes(b"VMAD", &[6, 0, 2, 0]),
            Entry::bytes(b"DNAM", &[0x11, 0x81, 100, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Entry::bytes(b"INDX", &[10, 0, 6, 116]),
            Entry::bytes(b"INDX", &[20, 0, 0, 116]),
            Entry::uint(b"ALST", 10),
        ];
        let mut expected = original.clone();
        expected[2].data[0] = 0;
        expected[3].data[2] = 4;
        expected.remove(1);
        let mut fields = original.clone();
        assert_eq!(retire_automatron_duplicate(&q, &mut fields), Some(0x8111));
        assert_eq!(fields, expected);
        assert_eq!(retire_automatron_duplicate(&q, &mut fields), None);
        assert_eq!(fields, expected);
        for other in [
            Rq { fo76: false, local: q.local, eid: q.eid.clone() },
            Rq { fo76: false, local: 0x0008BA, eid: q.eid.clone() },
            Rq { fo76: true, local: 0x0008BA, eid: q.eid.clone() },
            Rq { fo76: true, local: q.local, eid: Some("other".into()) },
        ] {
            let mut untouched = original.clone();
            assert_eq!(retire_automatron_duplicate(&other, &mut untouched), None);
            assert_eq!(untouched, original);
        }
    }

    fn event_alias(id: u32, name: &str, event: u32, data: u32) -> Vec<Entry> {
        vec![Entry::uint(b"ALST", id), Entry::str(b"ALID", name), Entry::uint(b"FNAM", 0), Entry::uint(b"ALFE", event), Entry::uint(b"ALFD", data), Entry::none(b"ALED")]
    }

    // COMP_RQ_Specific_Node_Astronaut's quests (CompanionScript sends the companion as Reference1; FO76
    // fills the player from Reference3) were rejected, so the node and every ally radiant never started.
    #[test]
    fn script_event_reference_slots_and_the_reference3_player_are_translatable() {
        let q = Rq { fo76: true, local: 0x55_9348, eid: Some("comp_rq_fetch_specificaliases_astronaut_000_onesmallstep".into()) };
        let fields: Vec<Entry> = [
            event_alias(0, "Player", FO76_QUEST_EVENT_SCPT, FO76_QUEST_EVENT_REFERENCE3),
            event_alias(1, "Companion", FO76_QUEST_EVENT_SCPT, FO4_QUEST_EVENT_REFERENCE1),
            event_alias(2, "SceneTarget", FO76_QUEST_EVENT_SCPT, FO4_QUEST_EVENT_REFERENCE2),
        ]
        .concat();
        assert!(!qust_has_untranslatable_event_alias_for_source(&q, &fields));
        assert_eq!(qust_vmad_player_event_consumer_alias_ids(&fields), [0]);

        for unproven in [
            event_alias(3, "Attacker", FO76_QUEST_EVENT_SCPT, FO76_QUEST_EVENT_REFERENCE3),
            event_alias(3, "Enemy", u32::from_le_bytes(*b"KILL"), FO4_QUEST_EVENT_REFERENCE2),
        ] {
            assert!(qust_has_untranslatable_event_alias_for_source(&q, &[fields.clone(), unproven].concat()));
        }
    }
}
