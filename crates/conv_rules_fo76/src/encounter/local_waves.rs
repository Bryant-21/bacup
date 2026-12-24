//! Binds `B21:LocalEncounterMaterializer` to the FO76 quests whose encounter waves the server spawned. The
//! quests and waves are a fixed table checked against the source plugin before anything is written.

use conv_codecs::vmad::Value;
use rustc_hash::FxHashSet;

use super::vmad::{self, AttachResult};
use super::{Report, new_report, editor_id, target_quests};
use conv_core::plugin::Rec;
use conv_core::world::{FormKey, World};

const RULE: &str = "materialize_fo76_local_encounter_waves";
const MATERIALIZER_SCRIPT_NAME: &str = "B21:LocalEncounterMaterializer";
const WAVD_ROW_LEN: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CandidateSpec {
    source_actor: u32,
    spawn_slot: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SourceWaveContract {
    source_wave: u32,
    source_wave_eid: &'static str,
    candidates: &'static [CandidateSpec],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WaveSpec {
    source_wave: u32,
    source_wave_eid: &'static str,
    source_wave_contracts: &'static [SourceWaveContract],
    collection_alias: i32,
    spawn_marker_alias: i32,
    preparation_stage: i32,
    stage_after_preparation: i32,
    replace_collection: bool,
    actor_count: i32,
    spawn_slot_count: i32,
    start_stage: i32,
    end_stage: i32,
    candidates: &'static [CandidateSpec],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QuestSpec {
    source_quest: u32,
    source_quest_eid: &'static str,
    waves: &'static [WaveSpec],
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TargetWaveSpec {
    collection_alias: i32,
    spawn_marker_alias: i32,
    preparation_stage: i32,
    stage_after_preparation: i32,
    replace_collection: bool,
    actor_count: i32,
    spawn_slot_count: i32,
    candidates: Vec<(FormKey, i32)>,
}

const MQ003_WAVE0_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x08E624,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x31B1FF,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x08E624,
        spawn_slot: 2,
    },
    CandidateSpec {
        source_actor: 0x31B1FF,
        spawn_slot: 2,
    },
    CandidateSpec {
        source_actor: 0x31B1FF,
        spawn_slot: 3,
    },
];
const MQ003_WAVE1_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x59BBDA,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x31B1FF,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x31B1FF,
        spawn_slot: 2,
    },
];
const MQ003_WAVES: &[WaveSpec] = &[
    WaveSpec {
        source_wave: 0x529DF0,
        source_wave_eid: "WaveTypeScorched",
        source_wave_contracts: &[],
        collection_alias: 17,
        spawn_marker_alias: 43,
        preparation_stage: -1,
        stage_after_preparation: -1,
        replace_collection: false,
        actor_count: 4,
        spawn_slot_count: 4,
        start_stage: 710,
        end_stage: 715,
        candidates: MQ003_WAVE0_CANDIDATES,
    },
    WaveSpec {
        source_wave: 0x59BBDD,
        source_wave_eid: "W05_MQ_003P_Muscle_ScorchedBoss",
        source_wave_contracts: &[],
        collection_alias: 17,
        spawn_marker_alias: 69,
        preparation_stage: 715,
        stage_after_preparation: 725,
        replace_collection: true,
        actor_count: 3,
        spawn_slot_count: 3,
        start_stage: 725,
        end_stage: 800,
        candidates: MQ003_WAVE1_CANDIDATES,
    },
];

const MQR203_WAVE0_CANDIDATES: &[CandidateSpec] = &[CandidateSpec {
    source_actor: 0x075337,
    spawn_slot: 0,
}];
const MQR203_WAVE1_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x572552,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x572359,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x572353,
        spawn_slot: 0,
    },
];
const MQR203_WAVES: &[WaveSpec] = &[
    WaveSpec {
        source_wave: 0x4F60B4,
        source_wave_eid: "WaveTypeGhouls",
        source_wave_contracts: &[],
        collection_alias: 15,
        spawn_marker_alias: 24,
        preparation_stage: -1,
        stage_after_preparation: -1,
        replace_collection: false,
        actor_count: 1,
        spawn_slot_count: 1,
        start_stage: 800,
        end_stage: 810,
        candidates: MQR203_WAVE0_CANDIDATES,
    },
    WaveSpec {
        source_wave: 0x59253F,
        source_wave_eid: "W05_MQR_203P_WaveType_Floaters",
        source_wave_contracts: &[],
        collection_alias: 16,
        spawn_marker_alias: 24,
        preparation_stage: -1,
        stage_after_preparation: -1,
        replace_collection: false,
        actor_count: 5,
        spawn_slot_count: 1,
        start_stage: 1200,
        end_stage: 1210,
        candidates: MQR203_WAVE1_CANDIDATES,
    },
];

const MQS203_WAVE0_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x0EF3F2,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x0E9293,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x43E946,
        spawn_slot: 2,
    },
    CandidateSpec {
        source_actor: 0x43E946,
        spawn_slot: 3,
    },
    CandidateSpec {
        source_actor: 0x186E01,
        spawn_slot: 4,
    },
];
const MQS203_TOOL_WAVE_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x186E01,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x186E01,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x43E946,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x10EAE6,
        spawn_slot: 2,
    },
];
const MQS203_WAVES: &[WaveSpec] = &[
    WaveSpec {
        source_wave: 0x59DA1A,
        source_wave_eid: "W05_MQS_203PWaveTypeProtectron",
        source_wave_contracts: &[],
        collection_alias: 120,
        spawn_marker_alias: 108,
        preparation_stage: -1,
        stage_after_preparation: -1,
        replace_collection: false,
        actor_count: 5,
        spawn_slot_count: 5,
        start_stage: 1001,
        end_stage: -1,
        candidates: MQS203_WAVE0_CANDIDATES,
    },
    WaveSpec {
        source_wave: 0x5A1C76,
        source_wave_eid: "W05_MQS_203P_ToolWaveRobots",
        source_wave_contracts: &[],
        collection_alias: 121,
        spawn_marker_alias: 109,
        preparation_stage: -1,
        stage_after_preparation: -1,
        replace_collection: false,
        actor_count: 3,
        spawn_slot_count: 3,
        start_stage: 2000,
        end_stage: 2050,
        candidates: MQS203_TOOL_WAVE_CANDIDATES,
    },
    WaveSpec {
        source_wave: 0x5A1C76,
        source_wave_eid: "W05_MQS_203P_ToolWaveRobots",
        source_wave_contracts: &[],
        collection_alias: 121,
        spawn_marker_alias: 109,
        preparation_stage: 2050,
        stage_after_preparation: -1,
        replace_collection: true,
        actor_count: 3,
        spawn_slot_count: 3,
        start_stage: 2100,
        end_stage: 2150,
        candidates: MQS203_TOOL_WAVE_CANDIDATES,
    },
];

const ASTRONAUT_WAVE_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x14AE58,
        spawn_slot: 0,
    },
];
const ASTRONAUT_SOURCE_WAVES: &[SourceWaveContract] = &[SourceWaveContract {
    source_wave: 0x5A1246,
    source_wave_eid: "WaveType_COMP_Astronaut_SuperMutant",
    candidates: ASTRONAUT_WAVE_CANDIDATES,
}];
const ASTRONAUT_WAVES: &[WaveSpec] = &[WaveSpec {
    source_wave: 0x5A1246,
    source_wave_eid: "WaveType_COMP_Astronaut_SuperMutant",
    source_wave_contracts: ASTRONAUT_SOURCE_WAVES,
    collection_alias: 2,
    spawn_marker_alias: 0,
    preparation_stage: -1,
    stage_after_preparation: -1,
    replace_collection: false,
    actor_count: 3,
    spawn_slot_count: 1,
    start_stage: 10,
    end_stage: 9000,
    candidates: ASTRONAUT_WAVE_CANDIDATES,
}];

const BECKETT_NARROW_ESCAPE_WAVE_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x53C52F,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x53C531,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x588087,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x53C52F,
        spawn_slot: 2,
    },
    CandidateSpec {
        source_actor: 0x53C531,
        spawn_slot: 2,
    },
    CandidateSpec {
        source_actor: 0x53C531,
        spawn_slot: 3,
    },
];
const BECKETT_NARROW_ESCAPE_SOURCE_WAVES: &[SourceWaveContract] = &[SourceWaveContract {
    source_wave: 0x55DE43,
    source_wave_eid: "WaveTypeBloodEagle",
    candidates: BECKETT_NARROW_ESCAPE_WAVE_CANDIDATES,
}];
const BECKETT_NARROW_ESCAPE_WAVES: &[WaveSpec] = &[WaveSpec {
    source_wave: 0x55DE43,
    source_wave_eid: "WaveTypeBloodEagle",
    source_wave_contracts: BECKETT_NARROW_ESCAPE_SOURCE_WAVES,
    collection_alias: 24,
    spawn_marker_alias: 27,
    preparation_stage: 595,
    stage_after_preparation: -1,
    replace_collection: false,
    actor_count: 8,
    spawn_slot_count: 4,
    start_stage: 595,
    end_stage: -1,
    candidates: BECKETT_NARROW_ESCAPE_WAVE_CANDIDATES,
}];

const BURN_GRUNT_HEAVY_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x7D1086,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x7D107F,
        spawn_slot: 0,
    },
];
const BURN_GRUNT_HEAVY_AUTO_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x7D1085,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x7D107E,
        spawn_slot: 0,
    },
];
const BURN_GRUNT_MELEE_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x7D1084,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x7D107C,
        spawn_slot: 0,
    },
];
const BURN_GRUNT_PISTOL_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x7D1083,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x7D107D,
        spawn_slot: 0,
    },
];
const BURN_GRUNT_RIFLE_AUTO_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x7D1082,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x7D107B,
        spawn_slot: 0,
    },
];
const BURN_GRUNT_SHOTGUN_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x7D1081,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x7D107A,
        spawn_slot: 0,
    },
];
const BURN_GRUNT_SNIPER_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x7D1080,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x7D1079,
        spawn_slot: 0,
    },
];
const BURN_GRUNT_TARGET_CANDIDATES: &[CandidateSpec] = &[
    BURN_GRUNT_HEAVY_CANDIDATES[0],
    BURN_GRUNT_HEAVY_CANDIDATES[1],
    BURN_GRUNT_HEAVY_AUTO_CANDIDATES[0],
    BURN_GRUNT_HEAVY_AUTO_CANDIDATES[1],
    BURN_GRUNT_MELEE_CANDIDATES[0],
    BURN_GRUNT_MELEE_CANDIDATES[1],
    BURN_GRUNT_PISTOL_CANDIDATES[0],
    BURN_GRUNT_PISTOL_CANDIDATES[1],
    BURN_GRUNT_RIFLE_AUTO_CANDIDATES[0],
    BURN_GRUNT_RIFLE_AUTO_CANDIDATES[1],
    BURN_GRUNT_SHOTGUN_CANDIDATES[0],
    BURN_GRUNT_SHOTGUN_CANDIDATES[1],
    BURN_GRUNT_SNIPER_CANDIDATES[0],
    BURN_GRUNT_SNIPER_CANDIDATES[1],
];
const BURN_GRUNT_SOURCE_WAVES: &[SourceWaveContract] = &[
    SourceWaveContract {
        source_wave: 0x833A1B,
        source_wave_eid: "Burn_Bounty_Grunt_Heavy",
        candidates: BURN_GRUNT_HEAVY_CANDIDATES,
    },
    SourceWaveContract {
        source_wave: 0x833A1A,
        source_wave_eid: "Burn_Bounty_Grunt_HeavyAuto",
        candidates: BURN_GRUNT_HEAVY_AUTO_CANDIDATES,
    },
    SourceWaveContract {
        source_wave: 0x833A1E,
        source_wave_eid: "Burn_Bounty_Grunt_Melee",
        candidates: BURN_GRUNT_MELEE_CANDIDATES,
    },
    SourceWaveContract {
        source_wave: 0x833A19,
        source_wave_eid: "Burn_Bounty_Grunt_Pistol",
        candidates: BURN_GRUNT_PISTOL_CANDIDATES,
    },
    SourceWaveContract {
        source_wave: 0x833A1C,
        source_wave_eid: "Burn_Bounty_Grunt_RifleAuto",
        candidates: BURN_GRUNT_RIFLE_AUTO_CANDIDATES,
    },
    SourceWaveContract {
        source_wave: 0x833A1D,
        source_wave_eid: "Burn_Bounty_Grunt_Shotgun",
        candidates: BURN_GRUNT_SHOTGUN_CANDIDATES,
    },
    SourceWaveContract {
        source_wave: 0x833A1F,
        source_wave_eid: "Burn_Bounty_Grunt_Sniper",
        candidates: BURN_GRUNT_SNIPER_CANDIDATES,
    },
];
const BURN_GRUNT_WAVES: &[WaveSpec] = &[WaveSpec {
    source_wave: 0x833A1B,
    source_wave_eid: "Burn_Bounty_Grunt_Heavy",
    source_wave_contracts: BURN_GRUNT_SOURCE_WAVES,
    collection_alias: 17,
    spawn_marker_alias: 3,
    preparation_stage: -1,
    stage_after_preparation: -1,
    replace_collection: false,
    actor_count: 1,
    spawn_slot_count: 1,
    start_stage: 200,
    end_stage: 300,
    candidates: BURN_GRUNT_TARGET_CANDIDATES,
}];

const EN05_NORMAL_SOURCE: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x440C80,
        spawn_slot: 2,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 3,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 4,
    },
    CandidateSpec {
        source_actor: 0x440C80,
        spawn_slot: 5,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 6,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 7,
    },
    CandidateSpec {
        source_actor: 0x440C80,
        spawn_slot: 8,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 9,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 10,
    },
    CandidateSpec {
        source_actor: 0x440C80,
        spawn_slot: 11,
    },
];
const EN05_NORMAL_CONTRACT: &[SourceWaveContract] = &[SourceWaveContract {
    source_wave: 0x4F60F3,
    source_wave_eid: "WaveType_SpecialEN05CombatExercise",
    candidates: EN05_NORMAL_SOURCE,
}];
const EN05_BOSS_SOURCE: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x43C423,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 2,
    },
    CandidateSpec {
        source_actor: 0x440C80,
        spawn_slot: 3,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 4,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 5,
    },
    CandidateSpec {
        source_actor: 0x440C80,
        spawn_slot: 6,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 7,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 8,
    },
    CandidateSpec {
        source_actor: 0x440C80,
        spawn_slot: 9,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 10,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 11,
    },
];
const EN05_BOSS_CONTRACT: &[SourceWaveContract] = &[SourceWaveContract {
    source_wave: 0x45311B,
    source_wave_eid: "WaveType_SpecialEN05CombatExerciseBoss",
    candidates: EN05_BOSS_SOURCE,
}];
const EN05_LACKEYS: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x15E058,
        spawn_slot: 1,
    },
];
const EN05_COMBAT_WAVES: &[WaveSpec] = &[
    WaveSpec {
        source_wave: 0x4F60F3,
        source_wave_eid: "WaveType_SpecialEN05CombatExercise",
        source_wave_contracts: EN05_NORMAL_CONTRACT,
        collection_alias: 6,
        spawn_marker_alias: 8,
        preparation_stage: 20,
        stage_after_preparation: -1,
        replace_collection: false,
        actor_count: 3,
        spawn_slot_count: 3,
        start_stage: 20,
        end_stage: 30,
        candidates: EN05_NORMAL_SOURCE,
    },
    WaveSpec {
        source_wave: 0x4F60F3,
        source_wave_eid: "WaveType_SpecialEN05CombatExercise",
        source_wave_contracts: EN05_NORMAL_CONTRACT,
        collection_alias: 6,
        spawn_marker_alias: 8,
        preparation_stage: 32,
        stage_after_preparation: -1,
        replace_collection: true,
        actor_count: 3,
        spawn_slot_count: 3,
        start_stage: 32,
        end_stage: 40,
        candidates: EN05_NORMAL_SOURCE,
    },
    WaveSpec {
        source_wave: 0x45311B,
        source_wave_eid: "WaveType_SpecialEN05CombatExerciseBoss",
        source_wave_contracts: EN05_BOSS_CONTRACT,
        collection_alias: 13,
        spawn_marker_alias: 8,
        preparation_stage: 42,
        stage_after_preparation: -1,
        replace_collection: false,
        actor_count: 1,
        spawn_slot_count: 1,
        start_stage: 42,
        end_stage: 100,
        candidates: EN05_BOSS_SOURCE,
    },
    WaveSpec {
        source_wave: 0x45311B,
        source_wave_eid: "WaveType_SpecialEN05CombatExerciseBoss",
        source_wave_contracts: EN05_BOSS_CONTRACT,
        collection_alias: 6,
        spawn_marker_alias: 8,
        preparation_stage: 42,
        stage_after_preparation: -1,
        replace_collection: true,
        actor_count: 2,
        spawn_slot_count: 2,
        start_stage: 42,
        end_stage: 100,
        candidates: EN05_LACKEYS,
    },
];

const MTNS01_SOURCE_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x075341,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x117D85,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x088F14,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x0948B3,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 2,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 3,
    },
    CandidateSpec {
        source_actor: 0x088F14,
        spawn_slot: 4,
    },
    CandidateSpec {
        source_actor: 0x0948B3,
        spawn_slot: 4,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 5,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 6,
    },
    CandidateSpec {
        source_actor: 0x088F14,
        spawn_slot: 7,
    },
    CandidateSpec {
        source_actor: 0x0948B3,
        spawn_slot: 7,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 8,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 9,
    },
    CandidateSpec {
        source_actor: 0x088F14,
        spawn_slot: 10,
    },
    CandidateSpec {
        source_actor: 0x0948B3,
        spawn_slot: 10,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 11,
    },
];
// Three occupied source slots are the bounded single-player substitute for server difficulty scaling.
const MTNS01_WAVES: &[WaveSpec] = &[WaveSpec {
    source_wave: 0x43D199,
    source_wave_eid: "WaveTypeSuperMutantBoss",
    source_wave_contracts: &[SourceWaveContract {
        source_wave: 0x43D199,
        source_wave_eid: "WaveTypeSuperMutantBoss",
        candidates: MTNS01_SOURCE_CANDIDATES,
    }],
    collection_alias: 101,
    spawn_marker_alias: 86,
    preparation_stage: 401,
    stage_after_preparation: -1,
    replace_collection: false,
    actor_count: 3,
    spawn_slot_count: 3,
    start_stage: 401,
    end_stage: 420,
    candidates: MTNS01_SOURCE_CANDIDATES,
}];

const FS02_SOURCE_CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 0,
    },
    CandidateSpec {
        source_actor: 0x088F14,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x0948B3,
        spawn_slot: 1,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 2,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 3,
    },
    CandidateSpec {
        source_actor: 0x088F14,
        spawn_slot: 4,
    },
    CandidateSpec {
        source_actor: 0x0948B3,
        spawn_slot: 4,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 5,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 6,
    },
    CandidateSpec {
        source_actor: 0x088F14,
        spawn_slot: 7,
    },
    CandidateSpec {
        source_actor: 0x0948B3,
        spawn_slot: 7,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 8,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 9,
    },
    CandidateSpec {
        source_actor: 0x088F14,
        spawn_slot: 10,
    },
    CandidateSpec {
        source_actor: 0x0948B3,
        spawn_slot: 10,
    },
    CandidateSpec {
        source_actor: 0x075335,
        spawn_slot: 11,
    },
];
const FS02_WAVES: &[WaveSpec] = &[WaveSpec {
    source_wave: 0x4F60F1,
    source_wave_eid: "WaveTypeSuperMutant",
    source_wave_contracts: &[SourceWaveContract {
        source_wave: 0x4F60F1,
        source_wave_eid: "WaveTypeSuperMutant",
        candidates: FS02_SOURCE_CANDIDATES,
    }],
    collection_alias: 22,
    spawn_marker_alias: 25,
    preparation_stage: 205,
    stage_after_preparation: -1,
    replace_collection: false,
    actor_count: 3,
    spawn_slot_count: 3,
    start_stage: 205,
    end_stage: 260,
    candidates: FS02_SOURCE_CANDIDATES,
}];

const MTNL01_GLOWING_ONE: &[CandidateSpec] = &[CandidateSpec {
    source_actor: 0x48F2AC,
    spawn_slot: 0,
}];
const MTNL01_WENDIGO: &[CandidateSpec] = &[CandidateSpec {
    source_actor: 0x48F2AD,
    spawn_slot: 0,
}];
const MTNL01_DAVID: &[CandidateSpec] = &[CandidateSpec {
    source_actor: 0x4EA3FB,
    spawn_slot: 0,
}];

const MTNL01_WAVES: &[WaveSpec] = &[
    WaveSpec {
        source_wave: 0x43C0C8,
        source_wave_eid: "WaveType_SpecialMTNL01GlowingOne",
        source_wave_contracts: &[SourceWaveContract {
            source_wave: 0x43C0C8,
            source_wave_eid: "WaveType_SpecialMTNL01GlowingOne",
            candidates: MTNL01_GLOWING_ONE,
        }],
        collection_alias: 25,
        spawn_marker_alias: 40,
        preparation_stage: -1,
        stage_after_preparation: -1,
        replace_collection: false,
        actor_count: 1,
        spawn_slot_count: 1,
        start_stage: 211,
        end_stage: -1,
        candidates: MTNL01_GLOWING_ONE,
    },
    WaveSpec {
        source_wave: 0x43C0CC,
        source_wave_eid: "WaveType_SpecialMTNL01ProgenitorWendigoBoss",
        source_wave_contracts: &[SourceWaveContract {
            source_wave: 0x43C0CC,
            source_wave_eid: "WaveType_SpecialMTNL01ProgenitorWendigoBoss",
            candidates: MTNL01_WENDIGO,
        }],
        collection_alias: 26,
        spawn_marker_alias: 41,
        preparation_stage: -1,
        stage_after_preparation: -1,
        replace_collection: false,
        actor_count: 1,
        spawn_slot_count: 1,
        start_stage: 511,
        end_stage: -1,
        candidates: MTNL01_WENDIGO,
    },
    WaveSpec {
        source_wave: 0x43C0CD,
        source_wave_eid: "WaveType_SpecialMTNL01DavidScorchedBoss",
        source_wave_contracts: &[SourceWaveContract {
            source_wave: 0x43C0CD,
            source_wave_eid: "WaveType_SpecialMTNL01DavidScorchedBoss",
            candidates: MTNL01_DAVID,
        }],
        collection_alias: 35,
        spawn_marker_alias: 42,
        preparation_stage: -1,
        stage_after_preparation: -1,
        replace_collection: false,
        actor_count: 1,
        spawn_slot_count: 1,
        start_stage: 611,
        end_stage: -1,
        candidates: MTNL01_DAVID,
    },
];

const SFM04_DEATHCLAW: &[CandidateSpec] = &[CandidateSpec {
    source_actor: 0x075338,
    spawn_slot: 0,
}];
const SFM04_WAVES: &[WaveSpec] = &[WaveSpec {
    source_wave: 0x4F60B0,
    source_wave_eid: "WaveTypeDeathclaw",
    source_wave_contracts: &[SourceWaveContract {
        source_wave: 0x4F60B0,
        source_wave_eid: "WaveTypeDeathclaw",
        candidates: SFM04_DEATHCLAW,
    }],
    collection_alias: 50,
    spawn_marker_alias: 13,
    preparation_stage: 300,
    stage_after_preparation: -1,
    replace_collection: false,
    actor_count: 1,
    spawn_slot_count: 1,
    start_stage: 330,
    end_stage: -1,
    candidates: SFM04_DEATHCLAW,
}];

const QUEST_SPECS: &[QuestSpec] = &[
    QuestSpec {
        source_quest: 0x10AE02,
        source_quest_eid: "SFM04_Organic",
        waves: SFM04_WAVES,
    },
    QuestSpec {
        source_quest: 0x052A62,
        source_quest_eid: "EN05_CombatCourse",
        waves: EN05_COMBAT_WAVES,
    },
    QuestSpec {
        source_quest: 0x4E0719,
        source_quest_eid: "FS02_MQ_Reassembly",
        waves: FS02_WAVES,
    },
    QuestSpec {
        source_quest: 0x031163,
        source_quest_eid: "MTNS01_Intro",
        waves: MTNS01_WAVES,
    },
    QuestSpec {
        source_quest: 0x045A40,
        source_quest_eid: "MTNL01_Raiders",
        waves: MTNL01_WAVES,
    },
    QuestSpec {
        source_quest: 0x41A39D,
        source_quest_eid: "W05_MQ_003P_Muscle",
        waves: MQ003_WAVES,
    },
    QuestSpec {
        source_quest: 0x42F31B,
        source_quest_eid: "W05_MQR_203P",
        waves: MQR203_WAVES,
    },
    QuestSpec {
        source_quest: 0x40571C,
        source_quest_eid: "W05_MQS_203P",
        waves: MQS203_WAVES,
    },
    QuestSpec {
        source_quest: 0x5A0675,
        source_quest_eid: "COMP_Quest_Intro_Astronaut_CrashSpawnQuest",
        waves: ASTRONAUT_WAVES,
    },
    QuestSpec {
        source_quest: 0x574625,
        source_quest_eid: "COMP_Quest_Intro_Full_Beckett",
        waves: BECKETT_NARROW_ESCAPE_WAVES,
    },
    QuestSpec {
        source_quest: 0x7D6A80,
        source_quest_eid: "Burn_BountyHunt_GruntHunt",
        waves: BURN_GRUNT_WAVES,
    },
];

#[cfg(test)]
mod legacy_quest_tests {
    use super::*;

    #[test]
    fn legacy_quest_wave_contracts_match_source_waves() {
        let wave = &SFM04_WAVES[0];
        assert_eq!(
            (wave.source_wave, wave.candidates[0].source_actor),
            (0x4F60B0, 0x075338)
        );
        assert_eq!((wave.collection_alias, wave.spawn_marker_alias), (50, 13));
        assert_eq!((wave.actor_count, wave.spawn_slot_count), (1, 1));
        assert_eq!(
            (wave.preparation_stage, wave.start_stage, wave.end_stage),
            (300, 330, -1)
        );
        assert_eq!(wave.stage_after_preparation, -1);
        assert_eq!(wave.source_wave_contracts[0].candidates, wave.candidates);
        assert!(!wave.replace_collection);
        assert!(
            QUEST_SPECS
                .iter()
                .any(|quest| quest.source_quest == 0x10AE02 && quest.waves == SFM04_WAVES)
        );

        let rows = EN05_COMBAT_WAVES
            .iter()
            .map(|wave| {
                (
                    wave.collection_alias,
                    wave.spawn_marker_alias,
                    wave.preparation_stage,
                    wave.actor_count,
                    wave.replace_collection,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            vec![
                (6, 8, 20, 3, false),
                (6, 8, 32, 3, true),
                (13, 8, 42, 1, false),
                (6, 8, 42, 2, true),
            ]
        );
        assert_eq!(EN05_COMBAT_WAVES[2].candidates[0].source_actor, 0x43C423);
        assert_eq!(EN05_COMBAT_WAVES[2].spawn_slot_count, 1);
        assert!(
            EN05_LACKEYS
                .iter()
                .all(|candidate| candidate.source_actor == 0x15E058)
        );
        assert!(
            EN05_COMBAT_WAVES
                .iter()
                .all(|wave| wave.stage_after_preparation == -1)
        );

        for (wave, collection, marker, start, stop) in [
            (&MTNS01_WAVES[0], 101, 86, 401, 420),
            (&FS02_WAVES[0], 22, 25, 205, 260),
        ] {
            assert_eq!(
                (wave.collection_alias, wave.spawn_marker_alias),
                (collection, marker)
            );
            assert_eq!(
                (wave.preparation_stage, wave.start_stage, wave.end_stage),
                (start, start, stop)
            );
            assert_eq!((wave.actor_count, wave.spawn_slot_count), (3, 3));
            assert_eq!(wave.source_wave_contracts[0].candidates, wave.candidates);
            assert_eq!(wave.stage_after_preparation, -1);
            for slot in 0..3 {
                assert!(
                    wave.candidates
                        .iter()
                        .any(|candidate| candidate.spawn_slot == slot)
                );
            }
        }
        assert_eq!(MTNS01_WAVES[0].source_wave, 0x43D199);
        assert_eq!(FS02_WAVES[0].source_wave, 0x4F60F1);

        let rows = MTNL01_WAVES
            .iter()
            .map(|wave| {
                (
                    wave.source_wave,
                    wave.candidates[0].source_actor,
                    wave.collection_alias,
                    wave.spawn_marker_alias,
                    wave.start_stage,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            vec![
                (0x43C0C8, 0x48F2AC, 25, 40, 211),
                (0x43C0CC, 0x48F2AD, 26, 41, 511),
                (0x43C0CD, 0x4EA3FB, 35, 42, 611),
            ]
        );
        for wave in MTNL01_WAVES {
            assert_eq!(wave.actor_count, 1);
            assert_eq!(wave.spawn_slot_count, 1);
            assert_eq!(wave.source_wave_contracts[0].candidates, wave.candidates);
            assert_eq!(wave.end_stage, -1);
            assert!(!wave.replace_collection);
        }
        assert!(
            QUEST_SPECS
                .iter()
                .any(|q| q.source_quest == 0x045A40 && q.waves == MTNL01_WAVES)
        );
    }
}

pub fn run(world: &mut World<'_>) -> Report {
    let mut report = new_report(RULE);
    let Some(source) = world.source.as_ref() else {
        return report;
    };
    let source_plugin = world.plugin_id(&source.name.clone()).expect("source interned");
    let target_quests = target_quests(world);

    let mut attached = 0u32;
    let mut present = 0u32;
    let mut unresolved = 0u32;
    for quest in QUEST_SPECS {
        let source_quest = FormKey { local: quest.source_quest, plugin: source_plugin };
        if let Err(reason) = validate_source_contract(world, source_plugin, quest) {
            unresolved += 1;
            warn(&mut report, quest.source_quest, reason);
            continue;
        }
        let Some(target_quest) = world.map_source(source_quest) else {
            unresolved += 1;
            warn(&mut report, quest.source_quest, "quest_unmapped");
            continue;
        };
        if !target_quests.contains(&target_quest) {
            unresolved += 1;
            warn(&mut report, quest.source_quest, "target_quest_missing");
            continue;
        }
        let Some(target_waves) = map_target_waves(world, quest, source_plugin) else {
            unresolved += 1;
            warn(&mut report, quest.source_quest, "wave_actor_unmapped");
            continue;
        };
        let Some(script) = materializer_script(world, target_quest, &target_waves) else {
            unresolved += 1;
            warn(&mut report, quest.source_quest, "materializer_vmad_encode_failed");
            continue;
        };

        let raw = world.target_raw(target_quest).expect("target quest is in the target");
        let mut rec = world.target_record(raw).expect("target quest exists");
        match vmad::attach_to_record(&mut rec, &script) {
            Some(AttachResult::Changed) => {
                world.commit(vec![rec]);
                report.changed += 1;
                attached += 1;
            }
            Some(AttachResult::AlreadyPresent) => present += 1,
            Some(AttachResult::Conflict(reason)) => {
                // Only the first of several VMADs is edited.
                world.commit(vec![rec]);
                unresolved += 1;
                warn(&mut report, quest.source_quest, reason);
            }
            None => {
                unresolved += 1;
                warn(&mut report, quest.source_quest, "quest_vmad_missing");
            }
        }
    }

    report.message = Some(format!(
        "fo76_local_encounter_waves:attached={attached};present={present};unresolved={unresolved};quests={}",
        QUEST_SPECS.len()
    ));
    report
}

fn source_record(world: &World, source_plugin: u32, local: u32) -> Option<Rec> {
    world.source_record(FormKey { local, plugin: source_plugin })
}

fn validate_source_contract(world: &World, source_plugin: u32, quest: &QuestSpec) -> Result<(), &'static str> {
    let quest_record = source_record(world, source_plugin, quest.source_quest).ok_or("source_quest_unreadable")?;
    if quest_record.sig != *b"QUST" || editor_id(&quest_record) != Some(quest.source_quest_eid.as_bytes()) {
        return Err("source_quest_contract_mismatch");
    }

    let mut checked_waves = FxHashSet::default();
    let mut checked_actors = FxHashSet::default();
    for wave in quest.waves {
        if wave.source_wave_contracts.is_empty() {
            if checked_waves.insert(wave.source_wave) {
                validate_source_wave_identity(world, source_plugin, wave.source_wave, wave.source_wave_eid)?;
            }
        } else {
            for contract in wave.source_wave_contracts {
                if checked_waves.insert(contract.source_wave) {
                    let wave_record =
                        validate_source_wave_identity(world, source_plugin, contract.source_wave, contract.source_wave_eid)?;
                    let candidates =
                        source_wave_candidates(world, &wave_record, source_plugin).ok_or("source_wave_candidates_unreadable")?;
                    if candidates != contract.candidates {
                        return Err("source_wave_candidates_mismatch");
                    }
                }
            }
        }
        for candidate in wave.candidates {
            if !checked_actors.insert(candidate.source_actor) {
                continue;
            }
            let actor = source_record(world, source_plugin, candidate.source_actor).ok_or("source_wave_actor_unreadable")?;
            if actor.sig != *b"NPC_" {
                return Err("source_wave_actor_not_npc");
            }
        }
    }
    Ok(())
}

fn validate_source_wave_identity(world: &World, source_plugin: u32, wave: u32, eid: &str) -> Result<Rec, &'static str> {
    let record = source_record(world, source_plugin, wave).ok_or("source_wave_unreadable")?;
    if record.sig != *b"WAVE" || editor_id(&record) != Some(eid.as_bytes()) {
        return Err("source_wave_contract_mismatch");
    }
    Ok(record)
}

/// The WAVE's single `WAVD` as (spawn reference, spawn order) rows; `None` unless there is exactly one
/// `WAVD`, every reference is a form of the source plugin and every order fits an i32.
fn source_wave_candidates(world: &World, wave: &Rec, source_plugin: u32) -> Option<Vec<CandidateSpec>> {
    let mut wavd = wave.subs.iter().filter(|sub| sub.sig == *b"WAVD");
    let rows = &wavd.next()?.data;
    if wavd.next().is_some() || rows.len() % WAVD_ROW_LEN != 0 {
        return None;
    }
    rows.chunks_exact(WAVD_ROW_LEN)
        .map(|row| {
            let spawn_slot = i32::try_from(u32::from_le_bytes(row[0..4].try_into().unwrap())).ok()?;
            let raw_actor = u32::from_le_bytes(row[4..8].try_into().unwrap());
            let actor = world.source_key(raw_actor);
            (raw_actor != 0 && actor.plugin == source_plugin)
                .then_some(CandidateSpec { source_actor: actor.local, spawn_slot })
        })
        .collect()
}

fn map_target_waves(world: &World, quest: &QuestSpec, source_plugin: u32) -> Option<Vec<TargetWaveSpec>> {
    quest
        .waves
        .iter()
        .map(|wave| {
            let candidates = wave
                .candidates
                .iter()
                .map(|candidate| {
                    world
                        .map_source(FormKey { local: candidate.source_actor, plugin: source_plugin })
                        .map(|target| (target, candidate.spawn_slot))
                })
                .collect::<Option<Vec<_>>>()?;
            Some(TargetWaveSpec {
                collection_alias: wave.collection_alias,
                spawn_marker_alias: wave.spawn_marker_alias,
                preparation_stage: wave.preparation_stage,
                stage_after_preparation: wave.stage_after_preparation,
                replace_collection: wave.replace_collection,
                actor_count: wave.actor_count,
                spawn_slot_count: wave.spawn_slot_count,
                candidates,
            })
        })
        .collect()
}

fn materializer_script(world: &World, target_quest: FormKey, waves: &[TargetWaveSpec]) -> Option<conv_codecs::vmad::Script> {
    if waves.is_empty() {
        return None;
    }
    let alias_object = |alias: i32| vmad::object(world, Some(target_quest), alias as i16);
    let mut candidate_forms = Vec::new();
    let mut candidate_wave_indices = Vec::new();
    let mut candidate_spawn_slots = Vec::new();
    for (wave_index, wave) in waves.iter().enumerate() {
        for (form, spawn_slot) in &wave.candidates {
            candidate_forms.push(vmad::object(world, Some(*form), -1)?);
            candidate_wave_indices.push(i32::try_from(wave_index).ok()?);
            candidate_spawn_slots.push(*spawn_slot);
        }
    }
    let ints = |f: fn(&TargetWaveSpec) -> i32| Value::IntArray(waves.iter().map(f).collect());
    let properties = vec![
        vmad::property(
            "WaveCollections",
            Value::ObjectArray(waves.iter().map(|w| alias_object(w.collection_alias)).collect::<Option<_>>()?),
        ),
        vmad::property(
            "WaveSpawnMarkers",
            Value::ObjectArray(waves.iter().map(|w| alias_object(w.spawn_marker_alias)).collect::<Option<_>>()?),
        ),
        vmad::property("WavePreparationStages", ints(|w| w.preparation_stage)),
        vmad::property("StageAfterPreparation", ints(|w| w.stage_after_preparation)),
        vmad::property(
            "ReplaceCollectionOnPrepare",
            Value::BoolArray(waves.iter().map(|w| u8::from(w.replace_collection)).collect()),
        ),
        vmad::property("WaveActorCounts", ints(|w| w.actor_count)),
        vmad::property("WaveSpawnSlotCounts", ints(|w| w.spawn_slot_count)),
        vmad::property("CandidateForms", Value::ObjectArray(candidate_forms)),
        vmad::property("CandidateWaveIndices", Value::IntArray(candidate_wave_indices)),
        vmad::property("CandidateSpawnSlots", Value::IntArray(candidate_spawn_slots)),
    ];
    Some(vmad::script(MATERIALIZER_SCRIPT_NAME, properties))
}

fn warn(report: &mut Report, source_quest: u32, reason: &str) {
    report.warnings.push(format!("{RULE}:{source_quest:06X}:{reason}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_collections_are_replaced_only_at_prior_wave_endpoints() {
        assert_eq!(MQ003_WAVES[1].preparation_stage, MQ003_WAVES[0].end_stage);
        assert!(MQ003_WAVES[1].replace_collection);
        assert_eq!(MQ003_WAVES[1].stage_after_preparation, 725);
        assert_eq!(MQS203_WAVES[2].preparation_stage, MQS203_WAVES[1].end_stage);
        assert!(MQS203_WAVES[2].replace_collection);
        assert!(
            MQ003_WAVES[0..1]
                .iter()
                .chain(MQR203_WAVES.iter())
                .chain(MQS203_WAVES[0..2].iter())
                .all(|wave| !wave.replace_collection)
        );
        assert!(
            QUEST_SPECS
                .iter()
                .flat_map(|quest| quest.waves)
                .filter(|wave| wave.stage_after_preparation >= 0)
                .all(|wave| wave.source_wave == 0x59BBDD)
        );
    }
}
