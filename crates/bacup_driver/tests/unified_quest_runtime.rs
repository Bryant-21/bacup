mod unified_common;

use conversion_native::game::Game;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use unified_common::RecordingSink;
use bacup_driver::api::PapyrusCompiler;
use bacup_driver::model::models::{ConversionContext, PluginPortRequest};
use bacup_driver::unified::UnifiedCtx;
use bacup_driver::unified::record::quest_runtime::{
    PscManifestEntry, compile_fnv_generated_psc_manifest, generated_psc_manifest, generated_psc_validation_errors,
    source_script_roots, target_script_roots,
};
use bacup_driver::unified::record::script_compile::{ScriptCompileEnv, ScriptCompiler};
use conversion_native::fnv_legacy_scripting::FnvLegacyScriptingResult;
use conversion_native::fnv_legacy_scripting::psc_emission::GeneratedPscClass;
use conversion_native::script_patches::{self, Patch};
use regex::Regex;
use serde_json::{Value, json};

fn driver_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn patch_dir() -> PathBuf {
    driver_root().join("resources/script_patches")
}

fn patch_source(name: &str) -> Option<String> {
    script_patches::patch_source(patch_dir().to_str().unwrap(), name).unwrap()
}

fn read_patch(relative: &str) -> String {
    fs::read_to_string(patch_dir().join(relative)).unwrap().replace("\r\n", "\n")
}

fn merge(skeleton: &str, patch: &str) -> String {
    script_patches::merge(skeleton, patch).unwrap()
}

struct Member {
    kind: String,
    name: String,
    lines: Vec<String>,
}

impl Member {
    fn interior(&self) -> &[String] {
        &self.lines[1..self.lines.len() - 1]
    }

    fn text(&self) -> String {
        self.lines.join("\n")
    }
}

fn top_members(source: &str) -> Vec<Member> {
    Patch::parse(source)
        .unwrap()
        .members
        .into_iter()
        .filter(|(state, ..)| state.is_empty())
        .map(|(_, kind, name, lines)| Member { kind, name, lines })
        .collect()
}

fn callable_names(source: &str) -> Vec<String> {
    top_members(source).into_iter().filter(|m| m.kind == "function" || m.kind == "event").map(|m| m.name).collect()
}

fn member_text(source: &str, name: &str) -> String {
    top_members(source)
        .into_iter()
        .find(|m| (m.kind == "function" || m.kind == "event") && m.name.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("member {name}"))
        .text()
}

fn at(haystack: &str, needle: &str) -> usize {
    haystack.find(needle).unwrap_or_else(|| panic!("missing {needle:?}"))
}

fn before(haystack: &str, first: &str, second: &str) {
    assert!(at(haystack, first) < at(haystack, second), "{first:?} must precede {second:?}");
}

fn kind_body(source: &str, kind: &str, name: &str) -> String {
    let pattern = Regex::new(&format!(r"(?s)\b{kind} {name}\([^\n]*\)\s*(.*?)End{kind}")).unwrap();
    let all: Vec<String> = pattern.captures_iter(source).map(|c| c[1].to_owned()).collect();
    assert_eq!(all.len(), 1, "{name}");
    all.into_iter().next().unwrap()
}

#[test]
fn guardian_hazards_never_wait_for_a_trigger_or_light_to_load_3d() {
    // Latent Enable() on the converted platform trigger (FO76 cylinder, no 3D) held ReleaseBoss until the player died.
    let latent = Regex::new(r"\.(Enable|Disable)\(").unwrap();
    let quest = read_patch("Raids/RD01/Enc01/QuestScript.psc");
    let triggers = read_patch("Raids/RD01/Enc01/DamagingFloorTriggerScript.psc");
    for (source, name) in [(&quest, "SetRefEnabled"), (&quest, "StartFloorDamage"), (&triggers, "SetTriggersEnabled")] {
        let body = kind_body(source, "Function", name);
        assert!(!latent.is_match(&body), "{name} waits for 3D");
        assert!(body.contains("EnableNoWait()"), "{name}");
    }
    let release = kind_body(&quest, "Function", "ReleaseBoss");
    assert!(!latent.is_match(&release[at(&release, "Guardian released")..]), "ReleaseBoss waits after release");
}

#[test]
fn guardian_platform_guns_and_turrets_stay_down_after_a_victory_during_set_phase() {
    // A kill sets stages 300 and 9000 together; EncounterVictory ran while SetPhase(3) waited on the gun base, and the cannons fired for good.
    let quest = read_patch("Raids/RD01/Enc01/QuestScript.psc");
    let guns = kind_body(&quest, "Function", "SetPlatformGunsFiring");
    before(&guns, "If abFiring && Phase >= 3", "gun.StartFiring()");
    let phase = kind_body(&quest, "Function", "SetPhase");
    before(&phase, "SetPlatformGunsFiring(True)", "Alias_Actors_Turrets.DisableAll()");
    before(&phase[at(&phase, "SetPlatformGunsFiring(True)")..], "If Phase <= 0", "Alias_Actors_Turrets.DisableAll()");
    let victory = kind_body(&quest, "Function", "EncounterVictory");
    before(&victory, "Phase = 0", "StopHazards()");
}

const REQUESTED_QUEST_MEMBERS: &[(&str, &str, usize)] = &[
    ("Fragments:Quests:QF_W05_MQ_001P_Wayward_00405E14", "10,103,105,200,300,301,302,310,400,445,450,455,460,470,491,500,510,515,516,520,522,530,550,598,599,600,610,620,660,680,705,710,805,807,809,820,900,905,1000,9000", 40),
    ("Fragments:Quests:QF_W05_MQ_002P_Radical_0040F5BE", "1,2,5,6,10,100,110,125,130,140,150,160,200,270,400,450,460,475,498,501,502,504,505,510,511,515,525,610,700,707,709,710,720,725,735,736,745,746,760,764,765,766,799,998,1000,1020,1030,1100,1101,1140,1210,1220,1240,1290,1310,1315,1320,1350,1500,1550,1575,1600,1700,2000,2115,8950,9000", 67),
    ("Fragments:Quests:QF_W05_MQ_003P_Muscle_0041A39D", "1,2,3,4,5,6,7,8,10,100,103,150,200,300,400,410,415,450,476,499,500,550,600,700,710,715,725,800,900,999,1000,1005,1015,1020,1025,1050,1100,1150,1200,1205,1224,1225,1226,1229,1230,1232,1240,1251,1270,1275,1280,1300,1310,1311,1312,1320,1321,1325,1390,1500,9000,10000", 62),
    ("Fragments:Quests:QF_W05_MQ_004P_Crane_0041C976", "1,2,3,4,5,6,10,50,100,102,103,105,108,109,110,111,112,125,200,210,300,301,310,399,400,401,495,500,600,650,700,701,702,703,704,710,750,760,765,775,800,820,830,1000,1100,1105,1150,1170,1180,1200,1220,1221,1230,1235,1240,1242,1243,1244,1245,1250,1260,1261,1265,1300,8999,9000", 66),
    ("Fragments:Quests:QF_W05_MQ_101P_003FBBB2", "5,10,13,15,20,30,40,50,51,52,100,110,120,150,200,300,400,500,550,600,700,800,805,810,820,830,900,1000,1100,1200,1290,1300,1310,1400,1450,1500,1510,1600,1610,1700,1800,1810,1820,1900,1910,1920,2000,9000", 48),
    ("Fragments:Quests:QF_W05_MQ_101P_A_003FBC0D", "0,1,2,3,4,5,6,10,50,100,100:1,200,300,310,311,320,330,331,350,375,400,500,600,650,680,700,710,730,800,810,820,830,900,910,930,950,960,970,1000,1050,1100,1110,1200,1210,1300,1400,1415,1420,1430,1440,1450,1500,1530,8000,9000", 55),
    ("Fragments:Quests:QF_W05_MQ_101P_B_003FBC10", "10,100,200,230,231,232,240,300,350,400,450,500,590,600,700,9000", 16),
    ("Fragments:Quests:QF_W05_MQ_102P_003FFACF", "10,15,20,30,200,300,400,450,530,540,550,560,565,580,582,584,585,586,590,595,610,615,630,640,665,680,682,684,685,686,690,695,700,710,720,730,740,800,850,900,1000,1200,1300,1400,1500,1600,1700,9000,10000", 49),
    ("Fragments:Quests:QF_W05_MQA_206P_0054EDB9", "4,5,6,20,21,22,30,33,35,50,60,70,75,80,81,82,83,85,90,91,92,93,94,95,96,97,98,100,105,150,200,250,300,400,450,460,471,472,473,474,475,476,477,478,479,481,500,525,550,575,585,590,600,700,800,5000,5010,5011,5012,5013,5050,5200,5205,5210,5220,5230,5240,5250,5275,5300,5400,5500,9000,9999", 74),
    ("Fragments:Quests:QF_W05_MQR_201P_0040D28D", "1,2,3,4,100,200,210,211,220,300,400,410,500,600,610,615,620,700,800,860,900,1000,1100,1200,1300,1400,1410,1420,1430,1440,1500,1510,1520,1530,1600,1620,1700,1705,1740,1745,1800,1801,1810,1900,1901,1910,9000,9999,10000", 49),
    ("Fragments:Quests:QF_W05_MQR_202P_0041C9E6", "1,2,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,100,200,300,301,310,400,500,550,600,605,610,620,630,650,700,750,800,900,910,920,930,940,970,1000,1010,1017,1020,1100,1150,1210,1220,1300,1400,1500,1510,1511,1520,1530,1600,1610,1650,1700,1800,1810,1811,9000,9999", 67),
    ("Fragments:Quests:QF_W05_MQR_203P_0042F31B", "2,100,200,300,400,405,410,420,499,500,510,550,600,605,610,700,710,800,800:1,810,815,820,822,900,901,910,950,1000,1050,1100,1110,1200,1200:1,1205,1210,1215,1220,1222,1300,1301,1310,1350,1400,1450,1500,1510,1600,1601,1602,1605,1610,1700,1703,1705,1706,1710,1715,1720,1750,1800,1900,2000,2010,2100,2110,2200,2210,2220,2221,2300,2400,5000,5100,5200,5300,6000,7000,7100,7110,7120,7200,7300,8000,8100,8110,8200,8210,8220,8230,8250,9000,9001,9998,9999,10000", 95),
    ("Fragments:Quests:QF_W05_MQR_Choice_005930B2", "100,200,9000,9999", 4),
    ("Fragments:Quests:QF_W05_MQR_204P_00535E55", "2,3,4,100,150,151,160,200,300,310,400,500,510,511,512,513,520,521,522,530,531,532,533,540,541,550,560,600,700,800,810,820,830,840,850,900,950,960,970,1000,1100,1110,1120,5000,5100,5200,5210,5300,5310,9000,10000", 51),
    ("Fragments:Quests:QF_W05_MQR_205P_00548B7A", "1,100,105,106,110,200,210,250,260,300,305,310,315,320,325,330,400,410,500,550,560,600,610,615,620,700,710,800,810,900,905,906,910,915,920,921,930,930:1,940,940:1,1100,1105,1106,1107,1110,1111,1120,1200,1210,1220,1230,1240,1250,9000", 54),
    ("Fragments:Quests:QF_W05_MQR_205P_A_005588EF", "100,200,300,400,500,600,9000", 7),
    ("Fragments:Quests:QF_W05_MQSettlers_201P_Indus_003F28C3", "1,10,100,125,150,175,200,225,250,300,310,311,325,400,425,426,427,428,429,430,431,432,449,450,490,500,510,525,550,600,625,700,725,730,731,750,800,810,825,850,851,875,900,901,902,925,950,951,952,953,975,1000,1010,1025,1200,1225,9000,9999,10000", 59),
    ("Fragments:Quests:QF_W05_MQS_202P_Acrobat_003F28C7", "10,50,51,75,100,150,200,201,202,210,211,225,250,251,275,300,500,600,700,720,721,725,726,727,730,746,747,748,749,750,751,752,800,851,899,900,999,9000,9999,10000", 40),
    ("Fragments:Quests:QF_W05_MQS_203P_0040571C", "10,100,200,300,301,310,400,500,600,700,710,720,730,800,801,900,905,910,920,921,930,931,940,941,950,1000,1001,1002,1003,1004,1005,1100,1200,1300,1400,1500,1501,1510,1520,1530,1600,1700,1800,2000,2100,9000,9999,10000", 48),
    ("Fragments:Quests:QF_W05_MQS_Choice_00592500", "100,9000,9999", 3),
    ("Fragments:Quests:QF_W05_MQS_204P_0040C458", "10,15,90,100,200,210,250,275,300,360,370,375,380,390,400,500,525,550,600,610,615,620,625,630,635,640,645,650,655,700,800,900,1000,1100,9000,10000", 36),
    ("Fragments:Quests:QF_W05_MQS_205P_0041CB6D", "10,20,30,40,50,100,200,250,300,350,400,450,500,700,800,900,950,1000,1050,1100,1300,1400,1500,1600,1800,1900,1950,2000,2100,2200,2300,9000,10000", 33),
];

const WAYWARD: &str = "Fragments:Quests:QF_W05_MQ_001P_Wayward_00405E14";
// The moment-of-silence scene sets 495 through a remote Scene.OnEnd, since neither scene carries it.
const RADICAL: &str = "Fragments:Quests:QF_W05_MQ_002P_Radical_0040F5BE";
const CRANE: &str = "Fragments:Quests:QF_W05_MQ_004P_Crane_0041C976";
// Every end of the Mochou confrontation calls a helper that sets 800.
const ACROBAT: &str = "Fragments:Quests:QF_W05_MQS_202P_Acrobat_003F28C7";
const RARA_RESCUE: &str = "Fragments:Quests:QF_W05_MQR_202P_0041C9E6";

fn expected_members(spec: &str) -> Vec<String> {
    spec.split(',')
        .map(|token| {
            let (stage, item) = token.split_once(':').unwrap_or((token, "0"));
            format!("fragment_stage_{:04}_item_{:02}", stage.parse::<u32>().unwrap(), item.parse::<u32>().unwrap())
        })
        .collect()
}

#[test]
fn requested_22_quest_patches_have_exact_reconciled_member_sets() {
    assert_eq!(REQUESTED_QUEST_MEMBERS.len(), 22);
    for (script_name, spec, count) in REQUESTED_QUEST_MEMBERS {
        let patch = patch_source(script_name).unwrap_or_else(|| panic!("{script_name}"));
        let expected = expected_members(spec);
        assert_eq!(expected.len(), expected.iter().collect::<BTreeSet<_>>().len(), "{script_name}");
        assert_eq!(expected.len(), *count, "{script_name}");

        let mut expected_set: BTreeSet<(String, String)> = expected.iter().map(|n| ("function".to_owned(), n.clone())).collect();
        if *script_name == WAYWARD {
            expected_set.insert(("function".into(), "attemptradicalhandoff".into()));
            expected_set.insert(("event".into(), "ontimer".into()));
        }
        if *script_name == RADICAL {
            expected_set.insert(("function".into(), "advanceduchesscheckpoint".into()));
            expected_set.insert(("function".into(), "sendfirstvisitoraway".into()));
            expected_set.insert(("function".into(), "sendgangersaway".into()));
        }
        if *script_name == CRANE {
            expected_set.insert(("event".into(), "scene.onend".into()));
        }
        if *script_name == "Fragments:Quests:QF_W05_MQS_203P_0040571C" {
            expected_set.insert(("function".into(), "b21_checkprepnotes".into()));
        }
        if *script_name == ACROBAT {
            expected_set.insert(("function".into(), "b21_pointbacktofoundation".into()));
        }
        if *script_name == RARA_RESCUE {
            expected_set.insert(("function".into(), "changeraraopinion".into()));
        }
        let members: Vec<Member> =
            top_members(&patch).into_iter().filter(|m| m.kind == "function" || m.kind == "event").collect();
        let actual: BTreeSet<(String, String)> = members.iter().map(|m| (m.kind.clone(), m.name.clone())).collect();
        assert_eq!(actual, expected_set, "{script_name}");
        let names: BTreeSet<&String> = members.iter().map(|m| &m.name).collect();
        assert_eq!(names.len(), members.len(), "{script_name}");

        let hollow: Vec<&String> = members
            .iter()
            .filter(|m| !m.interior().iter().any(|l| !l.trim().is_empty() && !l.trim_start().starts_with(';')))
            .map(|m| &m.name)
            .collect();
        assert!(hollow.is_empty(), "{script_name}: hollow members {hollow:?}");
    }
}

const QF_201: &str = "Fragments:Quests:QF_W05_MQR_201P_0040D28D";
const TRACK_RADIO: &str = "Fragments:Quests:QF_W05_MQR_201P_Track_RadioQ_0040D28C";
const INTERCOM: &str = "W05_MQR_201P_IntercomTriggerScript";
const EXPLOSIVE_BREAKERS: &str = "W05_MQR_201P_ExplosiveBreakerScript";

fn tracked_skeleton(script_name: &str) -> String {
    match script_name {
        QF_201 => {
            let properties = "Topic Property W05_MQR_201P_Weasel_Deathtrap03_Comment01 Auto
ReferenceAlias Property Alias_Kogan Auto
ReferenceAlias Property Alias_LouNoteMarker Auto
ActorValue Property W05_MQR_201P_ToldMegAboutLouValue Auto
ActorValue Property W05_MQR_201P_KoganValue Auto
ActorValue Property W05_MQR_201P_CompletedMineValue Auto
ActorValue Property W05_MQR_GailAwayValue Auto
ReferenceAlias Property Alias_RespawnCheckPoint01 Auto
GlobalVariable Property Rep_Mod_Add_MQ Auto
ReferenceAlias Property Alias_Gail Auto
ActorValue Property Reputation_AV_Crater Auto
Keyword Property W05_MQR_201P_Track_RadioQuestStartKeyword Auto
ReferenceAlias Property Alias_LouNote Auto
Topic Property W05_MQR_201P_Weasel_ApproachingLou Auto
Scene Property W05_MQR_201P_Weasel_007_BlowUpWall02 Auto
Topic Property W05_MQR_201P_Weasel_Deathtrap02_Comment01 Auto
Topic Property W05_MQR_201P_Weasel_Deathtrap01_Comment01 Auto
ReferenceAlias Property Alias_WallActivator02 Auto
ReferenceAlias Property Alias_WallActivator01 Auto
Topic Property W05_MQR_201P_Weasel_Deathtrap03_Comment03B Auto
Topic Property W05_MQR_201P_Weasel_Deathtrap03_Comment03A Auto
Scene Property W05_MQR_201P_Weasel_006_BlowUpWall01 Auto
Scene Property W05_MQR_201P_Weasel_004_GoToWall01 Auto
Scene Property W05_MQR_201P_Weasel_000_StandAndFacePlayer Auto
Keyword Property W05_MQR_202P_QuestStart_Keyword Auto
ReferenceAlias Property Alias_Lou Auto
ReferenceAlias Property Alias_Weasel Auto
Quest Property W05_MQR_201P_Track_RadioQuest Auto
ActorValue Property W05_MQR_201P_FisherLieValue Auto
ActorValue Property W05_MQR_201P_PlayerFisherTerminalValue Auto
ActorValue Property W05_MQR_201P_FisherStimpakValue Auto
Potion Property SuperStimpak Auto
ActorValue Property W05_MQR_LouPromiseValue Auto
";
            format!("Scriptname {QF_201} Extends Quest\n\n{properties}")
        }
        TRACK_RADIO => format!("Scriptname {TRACK_RADIO} Extends Quest\n"),
        INTERCOM => "Scriptname W05_MQR_201P_IntercomTriggerScript Extends ReferenceAlias

Int Property WeaselFollowingStage = 1100 Auto
Topic Property W05_MQR_201P_LouSaysTopic_IntercomGreeting Auto
ReferenceAlias Property LouIntercom Auto
ReferenceAlias Property Lou Auto
ReferenceAlias Property currentPlayer Auto
Int Property SayTimerID = 1 Auto
Int Property PlayerTalkedToIntercomStage = 1210 Auto
"
        .to_owned(),
        EXPLOSIVE_BREAKERS => "Scriptname W05_MQR_201P_ExplosiveBreakerScript Extends RefCollectionAlias\n".to_owned(),
        other => panic!("{other}"),
    }
}

const MINIMAL_COMPILE_IMPORTS: &[(&str, &str)] = &[
    ("Actor.psc", "Scriptname Actor Extends ObjectReference\nFunction EvaluatePackage() Native\nFunction SetValue(ActorValue akActorValue, Float afValue) Native\nFunction ModValue(ActorValue akActorValue, Float afAmount) Native\n"),
    ("ActorValue.psc", "Scriptname ActorValue Extends Form\n"),
    ("Alias.psc", "Scriptname Alias Extends Form\nQuest Function GetOwningQuest() Native\n"),
    ("Form.psc", "Scriptname Form\nFunction StartTimer(Float afInterval, Int aiTimerID = 0) Native\nFunction CancelTimer(Int aiTimerID = 0) Native\n"),
    ("Game.psc", "Scriptname Game\nActor Function GetPlayer() Global Native\n"),
    ("GlobalVariable.psc", "Scriptname GlobalVariable Extends Form\nFloat Function GetValue() Native\n"),
    ("Keyword.psc", "Scriptname Keyword Extends Form\nFunction SendStoryEvent(Location akLocation = None, ObjectReference akRef1 = None, ObjectReference akRef2 = None) Native\n"),
    ("Location.psc", "Scriptname Location Extends Form\n"),
    ("ObjectReference.psc", "Scriptname ObjectReference Extends Form\nFunction EnableNoWait() Native\nFunction Activate(ObjectReference akActivator) Native\nFunction MoveTo(ObjectReference akTarget) Native\nFunction Say(Topic akTopic, Actor akActor = None, Bool abPlayersHead = False, ObjectReference akTarget = None) Native\nFunction AddItem(Form akItem, Int aiCount = 1, Bool abSilent = False) Native\nInt Function GetOpenState() Native\n"),
    ("Potion.psc", "Scriptname Potion Extends Form\n"),
    ("Quest.psc", "Scriptname Quest Extends Form\nFunction SetObjectiveDisplayed(Int aiObjective, Bool abDisplayed = True, Bool abForce = False) Native\nFunction SetObjectiveCompleted(Int aiObjective) Native\nFunction SetObjectiveFailed(Int aiObjective) Native\nBool Function IsObjectiveDisplayed(Int aiObjective) Native\nBool Function IsObjectiveCompleted(Int aiObjective) Native\nBool Function IsObjectiveFailed(Int aiObjective) Native\nBool Function IsStageDone(Int aiStage) Native\nBool Function SetStage(Int aiStage) Native\nInt Function GetStage() Native\nFunction Stop() Native\n"),
    ("RefCollectionAlias.psc", "Scriptname RefCollectionAlias Extends ReferenceAlias\nInt Function GetCount() Native\nObjectReference Function GetAt(Int aiIndex) Native\n"),
    ("ReferenceAlias.psc", "Scriptname ReferenceAlias Extends Alias\nObjectReference Function GetReference() Native\nActor Function GetActorReference() Native\n"),
    ("Scene.psc", "Scriptname Scene Extends Form\nBool Function IsPlaying() Native\nFunction Start() Native\n"),
    ("Topic.psc", "Scriptname Topic Extends Form\n"),
    ("W05_MQR_201P_QuestScript.psc", "Scriptname W05_MQR_201P_QuestScript Extends Quest\nFunction StartSignalTracking()\nEndFunction\nFunction StopSignalTracking()\nEndFunction\n"),
];

#[test]
fn tracked_merge_is_idempotent_and_native_compiles() {
    let temp = tempfile::tempdir().unwrap();
    let imports = temp.path().join("papyrus_imports");
    fs::create_dir_all(&imports).unwrap();
    for (file, source) in MINIMAL_COMPILE_IMPORTS {
        fs::write(imports.join(file), source).unwrap();
    }
    for script_name in [QF_201, TRACK_RADIO, INTERCOM, EXPLOSIVE_BREAKERS] {
        let patch = patch_source(script_name).unwrap();
        let skeleton = tracked_skeleton(script_name);
        let merged = merge(&skeleton, &patch);

        assert!(callable_names(&skeleton).is_empty());
        let mut merged_names = callable_names(&merged);
        let mut patch_names = callable_names(&patch);
        merged_names.sort();
        patch_names.sort();
        assert_eq!(merged_names, patch_names, "{script_name}");
        assert_eq!(merge(&merged, &patch), merged, "{script_name} merge must be idempotent");

        let result = papyrus_core::compiler::compile_source_with_path(
            &merged,
            &[imports.to_string_lossy().into_owned()],
            papyrus_core::profile::Game::Fo4,
            None,
            Some(&format!("{}.psc", script_name.replace(':', "/"))),
        );
        assert!(result.ok, "{script_name}: {:?}", result.diagnostics);
        assert!(result.pex_bytes.is_some());
    }
}

fn request(source: &str) -> PluginPortRequest {
    PluginPortRequest::new(Game::from_str(source).unwrap(), Game::Fo4, Vec::new(), PathBuf::new())
}

fn ctx(mod_path: &Path) -> UnifiedCtx {
    UnifiedCtx::new(ConversionContext { mod_path: mod_path.to_path_buf(), ..Default::default() }, PathBuf::from("FalloutNV.esm"))
}

fn messages(sink: &RecordingSink) -> Vec<String> {
    sink.events().iter().filter(|e| e["type"] == "log").map(|e| format!("{} {}", e["level"], e["message"].as_str().unwrap())).collect()
}

fn class(name: &str, path: &str) -> GeneratedPscClass {
    GeneratedPscClass { class_name: name.into(), relative_source_path: path.into(), kind: "script".into(), required: true }
}

#[test]
fn script_roots_follow_the_baseline_candidates_with_case_insensitive_dedupe() {
    let source = Path::new("src");
    let extra = vec![PathBuf::from("extra"), PathBuf::from("SRC")];
    let roots = source_script_roots(Some(source), &extra);
    let rendered: Vec<String> = roots.iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
    assert_eq!(
        rendered,
        ["src/scripts/client", "src/Scripts", "src/Data/Scripts", "extra/scripts/client", "extra/Scripts", "extra/Data/Scripts"]
    );
    let targets = target_script_roots(Some(Path::new("Data")), Some(Path::new("ext")));
    assert_eq!(targets.len(), 2);
    assert!(target_script_roots(None, None).is_empty());
}

#[test]
fn manifest_normalizes_and_rejects_bad_entries() {
    let manifest = generated_psc_manifest(&[class(" Alpha.psc ", "Sub\\.\\Alpha.PSC"), class("Beta", "Beta.psc")]).unwrap();
    assert_eq!(manifest[0].class_name, "Alpha");
    assert_eq!(manifest[0].relative_source_path, "Sub/Alpha.PSC");
    for (entry, needle) in [
        (class("1Bad", "x.psc"), "invalid generated PSC class name: '1Bad'"),
        (class("Ok", "../x.psc"), "invalid generated PSC relative source path"),
        (class("Ok", "x.txt"), "invalid generated PSC relative source path"),
        (class("Ok", "C:/x.psc"), "invalid generated PSC relative source path"),
    ] {
        let err = generated_psc_manifest(&[entry]).unwrap_err().message();
        assert!(err.contains(needle), "{err}");
    }
    let err = generated_psc_manifest(&[class("Dup", "a.psc"), class("dup.psc", "b.psc")]).unwrap_err().message();
    assert!(err.starts_with("duplicate generated PSC class name"), "{err}");
}

fn entry(name: &str, relative: &str) -> PscManifestEntry {
    PscManifestEntry { class_name: name.into(), relative_source_path: relative.into(), kind: "script".into(), required: true, raw: None }
}

#[test]
fn validation_reports_each_source_problem() {
    let temp = tempfile::tempdir().unwrap();
    let mod_path = temp.path().join("mod");
    let root = mod_path.join("Scripts/Source/User");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("Good.psc"), "\u{feff}Scriptname Good extends Form\n").unwrap();
    fs::write(root.join("Wrong.psc"), "ScriptName Other extends Form\n").unwrap();
    fs::write(root.join("Empty.psc"), "; nothing\n").unwrap();
    let long = "L".repeat(39);
    fs::write(root.join(format!("{long}.psc")), format!("Scriptname {long}\n")).unwrap();

    let manifest = vec![
        entry("Good", "Good.psc"),
        entry("Wrong", "Wrong.psc"),
        entry("Empty", "Empty.psc"),
        entry("Missing", "Missing.psc"),
        entry(&long, &format!("{long}.psc")),
        entry("Outside", "Outside.psc"),
    ];
    let mut paths: HashMap<String, PathBuf> = manifest.iter().map(|e| (e.class_name.clone(), root.join(&e.relative_source_path))).collect();
    paths.insert("Outside".into(), temp.path().join("elsewhere/Outside.psc"));
    let errors = generated_psc_validation_errors(&manifest, &paths, Some(&mod_path));

    let by_name: BTreeMap<&str, &str> = errors.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert!(!by_name.contains_key("Good"));
    assert_eq!(by_name["Wrong"], "ScriptName 'Other' does not match manifest class_name 'Wrong'");
    assert!(by_name["Empty"].starts_with("current-run source has no ScriptName declaration"));
    assert!(by_name["Missing"].starts_with("missing current-run source"));
    assert!(by_name[long.as_str()].starts_with("Papyrus PSC filename stem exceeds 38 characters"));
    assert!(by_name["Outside"].starts_with("generated PSC source is outside current run"));

    let mut missing_path = paths.clone();
    missing_path.remove("Good");
    let errors = generated_psc_validation_errors(&manifest[..1], &missing_path, None);
    assert_eq!(errors["Good"], "missing generated PSC source path");
}

fn compiler_for<'a>(mod_path: &'a Path, sink: &'a RecordingSink) -> ScriptCompiler<'a> {
    ScriptCompiler::new(
        ScriptCompileEnv {
            mod_path,
            source_game: "fnv",
            target_game: "fo4",
            target_data_dir: None,
            target_extracted_dir: None,
            output_root: mod_path,
            target_store: None,
            companion_search_start: mod_path,
            selector: PapyrusCompiler::Native,
            base_script_roots: Vec::new(),
        },
        sink,
    )
}

fn read_report(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap().replace("\r\n", "\n")).unwrap()
}

fn fnv_result(classes: Vec<GeneratedPscClass>, written: u32) -> FnvLegacyScriptingResult {
    FnvLegacyScriptingResult { generated_psc_classes: classes, psc_files_written: written, ..Default::default() }
}

#[test]
fn disabled_script_conversion_reports_every_class_and_still_returns_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let mod_path = temp.path().join("mod");
    let root = mod_path.join("Scripts/Source/User");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("Zed.psc"), "Scriptname Zed extends Form\n").unwrap();
    fs::write(root.join("alpha.psc"), "Scriptname alpha extends Form\n").unwrap();
    let sink = RecordingSink::default();
    let mut req = request("fnv");
    req.options.convert_scripts = false;
    let result = fnv_result(vec![class("Zed", "Zed.psc"), class("alpha", "alpha.psc")], 2);

    let evidence = compile_fnv_generated_psc_manifest(&compiler_for(&mod_path, &sink), &ctx(&mod_path), &req, &sink, &result).unwrap();
    assert_eq!(
        evidence.iter().map(|e| (e.class_name.as_str(), e.relative_pex_path.as_str(), e.compiled_success)).collect::<Vec<_>>(),
        [("Zed", "Scripts/Zed.pex", false), ("alpha", "Scripts/alpha.pex", false)]
    );

    let report = read_report(&mod_path.join("fnv_script_compile_manifest.json"));
    assert_eq!(report["source"], "fnv_legacy_scripting");
    assert_eq!(report["strict_quest_slice"], false);
    assert_eq!(report["psc_files_written"], 2);
    let results = report["results"].as_array().unwrap();
    assert_eq!(results.iter().map(|r| r["class_name"].as_str().unwrap()).collect::<Vec<_>>(), ["alpha", "Zed"]);
    assert_eq!(results[0]["status"], "compile_disabled");
    assert_eq!(results[0]["message"], "convert_scripts is disabled");
    assert_eq!(results[0]["pex_path"], Value::Null);
    assert_eq!(report["generated_psc_classes"][0], json!({"class_name": "Zed", "relative_source_path": "Zed.psc", "kind": "script", "required": true}));
    let log = messages(&sink);
    assert!(log.iter().any(|m| m.starts_with("\"WARN\" [FNV Scripts] current-run PSC manifest: classes=2 compiled=0 failed=2 report=")), "{log:?}");
    let raw = fs::read_to_string(mod_path.join("fnv_script_compile_manifest.json")).unwrap();
    assert!(raw.ends_with("}\n") || raw.ends_with("}\r\n"));
    assert!(raw.contains("  \"source\""), "indent=2");
}

#[test]
fn native_compile_returns_exact_evidence_when_the_toolchain_is_present() {
    let Ok(Some(_)) = papyrus_core::corpus::bundled_corpus_root("fo4") else {
        eprintln!("skipped: the bundled fo4 Papyrus corpus (native Papyrus toolchain) is unavailable");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let mod_path = temp.path().join("mod");
    let root = mod_path.join("Scripts/Source/User");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("T13Good.psc"), "Scriptname T13Good extends Form\n\nInt Function Add(Int a, Int b)\n  return a + b\nEndFunction\n").unwrap();
    fs::write(root.join("T13Bad.psc"), "Scriptname T13Bad extends Form\n\nFunction Broken()\n  Int x = NoSuchSymbol\nEndFunction\n").unwrap();
    let sink = RecordingSink::default();
    let result = fnv_result(vec![class("T13Good", "T13Good.psc"), class("T13Bad", "T13Bad.psc")], 2);

    let evidence =
        compile_fnv_generated_psc_manifest(&compiler_for(&mod_path, &sink), &ctx(&mod_path), &request("fnv"), &sink, &result).unwrap();
    assert_eq!(evidence[0].class_name, "T13Good");
    assert!(evidence[0].compiled_success);
    assert_eq!(evidence[0].relative_pex_path, "data/Scripts/T13Good.pex");
    assert!(!evidence[1].compiled_success);
    assert_eq!(evidence[1].relative_pex_path, "Scripts/T13Bad.pex");
    assert!(mod_path.join("data/Scripts/T13Good.pex").is_file());

    let report = read_report(&mod_path.join("fnv_script_compile_manifest.json"));
    let results = report["results"].as_array().unwrap();
    assert_eq!(results[0]["class_name"], "T13Bad");
    assert_eq!(results[0]["status"], "compile_failed");
    assert_eq!(results[1]["status"], "compiled");
    assert!(results[1]["pex_path"].as_str().unwrap().ends_with("T13Good.pex"));

}

// Wayward 625 soft lock: Duchess's offer must reach 0601 (680/650).

const WAYWARD_QUEST_SCRIPT: &str = "W05_001P_Wayward_QuestScript";
const WAYWARD_PLAYER_ALIAS: &str = "W05_001P_PlayerKillAliasScript";

#[test]
fn wayward_duchess_handoff_guards_replay_only_the_source_flow() {
    let quest = patch_source(WAYWARD_QUEST_SCRIPT).unwrap();
    let guards = member_text(&quest, "RunDuchessHandoffGuards");
    for needle in ["!IsStageDone(600) || IsStageDone(650)", "0x0040BD47", "\"OnPhaseEnd\"", "\"OnEnd\"", "GuardBatterDied()"] {
        assert!(guards.contains(needle), "{needle}");
    }
    let batter = member_text(&quest, "GuardBatterDied");
    assert!(batter.contains("0x0040BD25") && batter.contains("< 1.0") && batter.contains("SetValue(batterDied, 1.0)"));
    // Only the DecisionAction phase's start-scene action (INAM 4) arms the retries.
    assert!(member_text(&quest, "OnOfferSceneProgress").contains("IsActionComplete(4)"));
    let handoff = member_text(&quest, "CheckDuchessHandoff");
    before(&handoff, "IsStageDone(650) || IsStageDone(680)", "negotiation.Start()");
    before(&handoff, "negotiation.Start()", "SetStage(680)");
    before(&handoff, "SetStage(680)", "SetStage(650)");
    assert!(!handoff.contains("ForceStart"), "a retry never kills other scenes");
    for (member, stage_hook) in [("OnQuestInit", "RunDuchessHandoffGuards()"), ("Actor.OnLocationChange", "RunDuchessHandoffGuards()"), ("OnStageSet", "auiStageID >= 600 && auiStageID <= 625")] {
        assert!(member_text(&quest, member).contains(stage_hook), "{member}");
    }
    assert!(member_text(&patch_source(WAYWARD_PLAYER_ALIAS).unwrap(), "OnPlayerLoadGame").contains("RunDuchessHandoffGuards()"));
}

/// FO4 sends OnHolotapePlay to the holotape reference, never to the player alias that watches for it.
#[test]
fn player_alias_holotape_watchers_also_fire_on_equip() {
    for script in ["DefaultAliasOnPlayerHolotape", "AliasOnPlayerHolotapeSetAV"] {
        let body = member_text(&patch_source(script).unwrap(), "OnItemEquipped");
        assert!(body.contains("akBaseObject == HolotapeToWatchFor") && body.contains("OnHolotapePlay(None)"), "{script}");
    }
}

/// The 30 s tick burned the soup and 380 completed the quest: standing by Esme finished it.
#[test]
fn recipe_soup_burns_on_the_objective_timer_and_burned_soup_is_delivered() {
    let source = patch_source("Quests:XPD_Hub_Recipe:QuestScript").unwrap();
    assert!(!source.contains("StartTimer(incrementTimer"));
    assert!(!member_text(&source, "OnTimer").contains("SetStage(375)"));
    let stages = member_text(&source, "OnStageSet");
    assert!(stages.contains("auiStageID == 380 || auiStageID == 450"));
    assert!(member_text(&source, "AdvanceKitchen").contains("If IsStageDone(450) || IsStageDone(380)"));
}

/// The scheduler started dailies on the arrival autosave; A Better Tomorrow reloaded stuck starting.
#[test]
fn region_dailies_start_after_the_arrival_autosave() {
    let source = patch_source("RegionManagerScript").unwrap();
    let change = member_text(&source, "Actor.OnLocationChange");
    assert!(change.contains("StartTimer(5.0, 3)") && !change.contains("RunDailyQuestController"));
    assert!(member_text(&source, "OnTimer").contains("RunDailyQuestController"));
}

/// Nothing in Fallout 4 raises the two events behind these speakers' Story Manager nodes: Dodge, Roper and Vinny stayed silent.
#[test]
fn arriving_starts_the_standing_dialogue_quests() {
    let source = patch_source("RegionManagerScript").unwrap();
    assert!(member_text(&source, "OnTimer").contains("StartStandingDialogue()"));
    let start = member_text(&source, "StartStandingDialogue");
    assert!(start.contains("0x0056019B") && start.contains("0x003F840E") && start.contains("IsInInterior()"));
    let intro = member_text(&patch_source("W05_MQ_002P_StartSceneOnTriggerEnter").unwrap(), "PlayIntro");
    assert!(intro.find("EvaluateSwapCriteria()").unwrap() < intro.find("JackyRoperIntro.Start()").unwrap());
}

/// Their exit packages read the value on the visitor himself; ours sat on the player, so the treasure hunter stayed for good.
#[test]
fn camp_visitors_of_hunter_for_hire_leave_and_the_quest_goes_on() {
    let source = patch_source(RADICAL).unwrap();
    for (stage, call) in [
        ("0505", "SendFirstVisitorAway(1.0)"),
        ("0510", "SendFirstVisitorAway(1.0)"),
        ("0511", "SendFirstVisitorAway(2.0)"),
        ("0799", "SendFirstVisitorAway(1.0)"),
        ("0720", "SendGangersAway(1.0)"),
        ("0725", "SendGangersAway(2.0)"),
        ("0735", "SendGangersAway(2.0)"),
        ("0736", "SendGangersAway(2.0)"),
        ("0799", "SetStage(1000)"),
        ("1020", "SetStage(1050)"),
        ("1030", "SetStage(1050)"),
    ] {
        assert!(member_text(&source, &format!("Fragment_Stage_{stage}_Item_00")).contains(call), "{stage}");
    }
    assert!(!Regex::new(r"playerRef\.SetValue\(W05_MQ_002P_Radical_(First|Second)EncDismissed").unwrap().is_match(&source));
    assert!(member_text(&source, "SendGangersAway").contains("SetStage(760)"));
    let storm = patch_source("Fragments:Quests:QF_Storm_MQ13_Finale_Pt2_0075A8F1").unwrap();
    for stage in ["0610", "0620", "0630"] {
        assert!(member_text(&storm, &format!("Fragment_Stage_{stage}_Item_00")).contains("RecordHugoChoice("), "{stage}");
    }
    let stages = member_text(&patch_source("W05_002P_Radical_QuestScript").unwrap(), "OnStageSet");
    assert!(stages.contains("(auiStageID == 505 || auiStageID == 510) && !IsStageDone(iGangersSpawnedStage)"));
}

/// Lane draws at random among the greetings whose conditions hold: his job offer has to leave the draw once accepted,
/// and come back at the next day's start.
#[test]
fn better_tomorrow_offers_its_job_once_a_day() {
    let source = patch_source("Fragments:Quests:QF_NPE_DQ01_BetterTomorrow_006FD072").unwrap();
    assert!(member_text(&source, "Fragment_Stage_0100_Item_00").contains("SetFirstMeetingDone(0.0)"));
    assert!(member_text(&source, "Fragment_Stage_0200_Item_00").contains("SetFirstMeetingDone(1.0)"));
}

/// Nothing in the plugin holds these items, so the steps that wait for them could never be finished.
#[test]
fn quests_hand_out_the_items_only_they_can_supply() {
    let committee = patch_source("Fragments:Quests:QF_BURN_SQ01_007DF76B").unwrap();
    assert!(member_text(&committee, "Fragment_Stage_1120_Item_00").contains("silas.AddItem(BURN_SQ01_Silas_DogTag, 1, True)"));
    let source = patch_source("Fragments:Quests:QF_NPE_DQ01_BetterTomorrow_006FD072").unwrap();
    assert!(member_text(&source, "StockCultistArtifacts").contains("AddItem(NPE_DQ01_CultistArtifact, 1, True)"));
    let ring = "AddItemOnce(Corpse_Owen.GetReference(), Item_Ring)";
    let insurrection = patch_source("Fragments:Quests:QF_BURN_SQ02_Outro_00815C9A").unwrap();
    assert!(member_text(&source, "Fragment_Stage_0505_Item_00").contains("StockCultistArtifacts()"), "a cell reset empties what was stocked from afar");
    assert!(member_text(&insurrection, "Fragment_Stage_1200_Item_00").contains(ring), "a cell reset empties what was stocked from afar");
    let inventory = member_text(&patch_source("DefaultAliasInventoryManagement").unwrap(), "EvaluateInventoryState");
    assert_eq!(inventory.matches("hostQuest.GetStage()").count(), 1, "two reads can straddle a stage change");
}

/// Over a hundred quests use this script on the player, so an open filter runs it many times for each item picked up.
#[test]
fn inventory_quests_listen_only_for_their_own_items() {
    let source = patch_source("DefaultAliasInventoryManagement").unwrap();
    for member in ["OnAliasInit", "Actor.OnPlayerLoadGame", "RefreshWatchedReference", "SetRequiredItems"] {
        assert!(member_text(&source, member).contains("WatchRequiredItems()"), "{member}");
    }
    assert!(member_text(&source, "WatchRequiredItems").contains("AddInventoryEventFilter(items[i])"));
    assert_eq!(source.matches("AddInventoryEventFilter(None)").count(), 1);
}

#[test]
fn quest_fragment_patches_with_events_are_bound_to_their_quest() {
    let event = Regex::new(r"(?im)^\s*event\s").unwrap();
    let with_events: BTreeSet<String> = fs::read_dir(patch_dir().join("Fragments/Quests"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| event.is_match(&fs::read_to_string(path).unwrap()))
        .map(|path| path.file_stem().unwrap().to_str().unwrap().to_ascii_lowercase())
        .collect();
    let bound: BTreeSet<String> = conv_rules_fo76::quests::EVENT_QUEST_FRAGMENT_SCRIPTS.iter().map(|name| name.to_string()).collect();
    assert_eq!(with_events, bound, "update EVENT_QUEST_FRAGMENT_SCRIPTS");

    let cast = Regex::new(r"(?i)\bas\s+fragments:quests:(qf_\w+)").unwrap();
    let mut called = BTreeSet::new();
    for entry in walkdir::WalkDir::new(patch_dir()) {
        let entry = entry.unwrap();
        if entry.path().extension().is_some_and(|ext| ext == "psc") {
            let source = fs::read_to_string(entry.path()).unwrap();
            for line in source.lines() {
                for found in cast.captures_iter(line.split(';').next().unwrap()) {
                    called.insert(found[1].to_ascii_lowercase());
                }
            }
        }
    }
    let extra: BTreeSet<_> = called.difference(&with_events).cloned().collect();
    let cast_bound: BTreeSet<_> = conv_rules_fo76::quests::CAST_QUEST_FRAGMENT_SCRIPTS.iter().map(|name| name.to_string()).collect();
    assert_eq!(extra, cast_bound, "update CAST_QUEST_FRAGMENT_SCRIPTS");
}

#[test]
fn stages_write_the_player_values_that_later_dialogue_asks_for() {
    // (quest fragment script, stage, write). Later lines and placed actors read these values and nothing else sets them.
    let rows = [
        ("QF_BS01_MQ06B_Settlers_005D1F89", 1201, "SetStage(1213)"),
        ("QF_BS01_MQ06B_Settlers_005D1F89", 1202, "SetStage(1212)"),
        ("QF_BS01_MQ06B_Settlers_005D1F89", 1204, "SetStage(1211)"),
        ("QF_BS01_MQ06B_Settlers_005D1F89", 1205, "SetStage(1212)"),
        ("QF_BS01_MQ06B_Settlers_005D1F89", 1206, "SetStage(1212)"),
        ("QF_BS01_MQ06B_Settlers_005D1F89", 1207, "SetStage(1211)"),
        ("QF_BS02_MQ02_Missing_005F56C4_1", 1850, "SetValue(BS02_MQ02_Missing_MarciaLocation, 1.0)"),
        ("QF_BS02_MQ02_Missing_005F56C4_1", 1875, "SetValue(BS02_MQ02_Missing_MarciaLocation, 2.0)"),
        ("QF_COMP_Astronaut_Initial_0054EB40", 305, "SetValue(AV_PlayerGave_MedKit, 1.0)"),
        ("QF_MTNZ03_Box_002E89B3", 200, "ModValue(box.MTNZ03_EnclaveDropOffsPlayerValue, 1.0)"),
        ("QF_MTNZ03_Box_002E89B3", 300, "ModValue(box.MTNZ03_DIADropOffsPlayerValue, 1.0)"),
        ("QF_Moon_SQ02_Eugenie_006A173A", 9000, "SetValue(Moon_SQ02_AV_EugenieCompoundChoice, choice)"),
        ("QF_Moon_SQ03_Libby_006A1030", 510, "SetValue(Moon_SQ03_AV_LibbysChoice, 1.0)"),
        ("QF_Moon_SQ03_Libby_006A1030", 520, "SetValue(Moon_SQ03_AV_LibbysChoice, 2.0)"),
        ("QF_Moon_SQ03_Libby_006A1030", 530, "SetValue(Moon_SQ03_AV_LibbysChoice, 3.0)"),
        ("QF_Moon_SQ03_Libby_006A1030", 620, "SetValue(Moon_SQ03_AV_LibbysChoice, 4.0)"),
        ("QF_Moon_SQ05_Herschel_006A17A9", 610, "SetValue(Moon_SQ05_AV_QuestChoice, 1.0)"),
        ("QF_Moon_SQ05_Herschel_006A17A9", 620, "SetValue(Moon_SQ05_AV_QuestChoice, 2.0)"),
        ("QF_TWZ03_001155AF", 1000, "SetValue(TWZ03status, 1.0)"),
        ("QF_TWZ11_0015B1E2", 1000, "SetValue(TWZ11status, 1.0)"),
        ("QF_W05_MQA_206P_0054EDB9", 5205, "SetValue(W05_MQR_Vault79BasePlayerRewardValue, 25.0)"),
        ("QF_W05_MQA_206P_0054EDB9", 5210, "SetValue(W05_MQR_Vault79BasePlayerRewardValue, 0.0)"),
        ("QF_W05_MQA_206P_0054EDB9", 5250, "SetValue(W05_MQR_Vault79BasePlayerRewardValue, 75.0)"),
        ("QF_W05_MQR_202P_0041C9E6", 13, "ChangeRaRaOpinion(1.0)"),
        ("QF_W05_MQR_202P_0041C9E6", 16, "ChangeRaRaOpinion(-1.0)"),
        ("QF_W05_MQR_202P_0041C9E6", 930, "ChangeRaRaOpinion(1.0)"),
        ("QF_W05_MQR_202P_0041C9E6", 1800, "SetValue(W05_MQR_RaRaRelationshipValue, player.GetValue(W05_MQR_202P_TempRaRaRelationshipValue))"),
        ("QF_W05_MQR_202P_0041C9E6", 1800, "SetValue(W05_MQR_202P_RaRaRescuedValue, 1.0)"),
        ("QF_W05_MQR_203P_0042F31B", 810, "SetValue(W05_MQR_203P_PlacementValue, 1.0)"),
        ("QF_W05_MQR_203P_0042F31B", 1210, "SetValue(W05_MQR_203P_PlacementValue, 2.0)"),
        ("QF_W05_MQR_205P_00548B7A", 620, "SetValue(W05_MQR_205P_FooledGarrisonValue, 1.0)"),
        ("QF_W05_MQR_205P_A_005588EF", 200, "SetValue(W05_MQR_LouFeralPromiseValue, 1.0)"),
        ("QF_W05_MQR_205P_A_005588EF", 400, "SetValue(W05_MQR_LouFeralPromiseValue, 2.0)"),
        ("QF_W05_MQR_205P_A_005588EF", 600, "SetValue(W05_MQR_LouDeadValue, 1.0)"),
        ("QF_W05_MQS_202P_Acrobat_003F28C7", 51, "ModValue(acrobat.W05_MQS_202P_JenDisposition, 1.0)"),
        ("QF_W05_MQS_202P_Acrobat_003F28C7", 251, "ModValue(acrobat.W05_MQS_202P_JenDisposition, 1.0)"),
        ("QF_W05_MQS_202P_Acrobat_003F28C7", 851, "ModValue(acrobat.W05_MQS_202P_JenDisposition, 1.0)"),
        ("QF_W05_MQ_001P_Wayward_00405E14", 400, "SetValue(W05_MQ_001P_Wayward_PlayerApproachedWayward, 1.0)"),
        ("QF_W05_MQ_001P_Wayward_00405E14", 705, "SetValue(W05_MQ_001P_Wayward_PlayerGotSpecialReward, 1.0)"),
        ("QF_W05_MQ_002P_Radical_0040F5BE", 725, "SetValue(W05_MQ_002P_Radical_SecondEncChoiceIndex, 4.0)"),
        ("QF_W05_MQ_002P_Radical_0040F5BE", 735, "SetValue(W05_MQ_002P_Radical_SecondEncChoiceIndex, 3.0)"),
        ("QF_W05_MQ_002P_Radical_0040F5BE", 736, "SetValue(W05_MQ_002P_Radical_SecondEncChoiceIndex, 4.0)"),
        ("QF_W05_MQ_003P_Muscle_0041A39D", 1224, "SetValue(W05_MQ_003P_Muscle_SkinnerResultValue, 4.0)"),
        ("QF_W05_MQ_003P_Muscle_0041A39D", 1225, "SetValue(W05_MQ_003P_Muscle_SkinnerResultValue, 3.0)"),
        ("QF_W05_MQ_003P_Muscle_0041A39D", 1229, "SetValue(W05_MQ_003P_Muscle_SkinnerResultValue, 2.0)"),
        ("QF_W05_MQ_003P_Muscle_0041A39D", 1232, "SetValue(W05_MQ_003P_Muscle_SkinnerResultValue, 1.0)"),
        ("QF_W05_MQ_102P_003FFACF", 10, "SetValue(W05_MQ_102P_VaultSimProgress, 1.0)"),
        ("QF_W05_MQ_102P_003FFACF", 300, "SetValue(W05_MQ_102P_VaultSimProgress, 2.0)"),
        ("QF_W05_MQ_102P_003FFACF", 800, "SetValue(W05_MQ_102P_VaultSimProgress, 3.0)"),
    ];
    for (script, stage, write) in rows {
        let source = patch_source(&format!("Fragments:Quests:{script}")).unwrap_or_else(|| panic!("{script}"));
        let body = member_text(&source, &format!("Fragment_Stage_{stage:04}_Item_00"));
        assert!(body.contains(write), "{script} stage {stage}: {write}");
    }
}

#[test]
fn raras_opinion_reaches_the_lasting_value_and_starts_over_with_the_quest() {
    let source = patch_source(RARA_RESCUE).unwrap();
    let start = member_text(&source, "Fragment_Stage_0100_Item_00");
    assert!(start.contains("SetValue(W05_MQR_202P_TempRaRaRelationshipValue, player.GetValue(W05_MQR_RaRaRelationshipValue))"));
    assert!(member_text(&source, "ChangeRaRaOpinion").contains("ModValue(W05_MQR_202P_TempRaRaRelationshipValue, afChange)"));
}

#[test]
fn garrison_is_only_fooled_when_gail_was_not_seen_through() {
    let source = patch_source("Fragments:Quests:QF_W05_MQR_205P_00548B7A").unwrap();
    let fooled = member_text(&source, "Fragment_Stage_0620_Item_00");
    before(&fooled, "If !IsStageDone(615)", "SetValue(W05_MQR_205P_FooledGarrisonValue, 1.0)");
}

#[test]
fn eugenies_choice_is_stored_before_her_quest_stops() {
    let source = patch_source("Fragments:Quests:QF_Moon_SQ02_Eugenie_006A173A").unwrap();
    let done = member_text(&source, "Fragment_Stage_9000_Item_00");
    before(&done, "SetValue(Moon_SQ02_AV_EugenieCompoundChoice, choice)", "Stop()");
}

#[test]
fn finished_dailies_with_a_done_value_can_start_again() {
    // Their start triggers name the done value as a gate, which would close for good after the first run.
    let gate = read_patch("DefaultRefSendStoryEvent.psc");
    let reset = member_text(&gate, "IsDailyResetGate");
    for value in ["0x0004C314", "0x0004C429"] {
        assert!(reset.contains(value), "{value}");
    }
}
