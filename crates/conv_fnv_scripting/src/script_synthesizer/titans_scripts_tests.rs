//! Compile failures of Titans of the New West's converted scripts, each reproduced from the script that showed it and
//! compiled against the FO4 headers and the Fusion natives.

use super::tests::{compiles_on_fo4, fnv_object_script};
use super::*;
use serde_json::json;

const EQUIP: (&str, &str, &str) = ("000A01", "TNWEquip", "SCPT");
const UDF: (&str, &str, &str) = ("000A02", "TNWUDF", "SCPT");
const ANIM: (&str, &str, &str) = ("000A03", "TNWScriptedAnim", "SCPT");

/// The converted UDF headers the callers compile against, as `lower_function` declares them.
const UDF_CLASSES: [(&str, &str); 3] = [
    ("B21_S_000A01", "ScriptName B21_S_000A01\nFunction Call(ObjectReference rActor = None, Form rForm = None) Global\nEndFunction\n"),
    ("B21_S_000A02", "ScriptName B21_S_000A02\nFunction Call(Int iUDF = 0) Global\nEndFunction\n"),
    ("B21_S_000A03", "ScriptName B21_S_000A03\nFunction Call(ObjectReference rActor = None) Global\nEndFunction\n"),
];

fn script_psc(eid: &str, source: &str, forms: &[(&str, &str, &str)], udf_int_params: &[(&str, &[bool])]) -> String {
    let mut record = fnv_object_script(eid, source, forms, &[]);
    for (name, params) in udf_int_params {
        record["__source_form_symbols"][name.to_ascii_lowercase()][UDF_INT_PARAMS_KEY] = json!(params);
    }
    translate_scpt_record(&record, "B21", "800800:FalloutNV.esm").unwrap().psc_text
}

#[test]
fn foreach_over_a_form_list_walks_its_forms() {
    let source = "scn ListProbe\nref rForm\nbegin gamemode\n\tForEach rForm <- TNWList\n\t\tAssignKeyword rForm \"TNW1H2HA\"\n\tLoop\nend\n";
    let psc = script_psc("ListProbe", source, &[("000B01", "TNWList", "FLST")], &[]);
    assert!(psc.contains("FormList B21List1 = TNWList") && psc.contains("rForm = B21List1.GetAt(B21Index1)"), "{psc}");
    assert!(!psc.contains("B21Container"), "{psc}");
    compiles_on_fo4(&psc, &[]);
}

#[test]
fn udf_parameters_and_calls_convert_to_the_udfs_signature() {
    let source = "scn PostLoadProbe\nbegin gamemode\n\tCall TNWEquip Player\n\tCall TNWEquip Player ArmorPowerT51b\n\tCall TNWEquip Player (Player.GetEqObj 2)\nend\n";
    let psc = script_psc("PostLoadProbe", source, &[EQUIP, ("000B02", "ArmorPowerT51b", "ARMO")], &[]);
    assert!(psc.contains("B21_S_000A01.Call(Game.GetPlayer())") && psc.contains("B21_S_000A01.Call(Game.GetPlayer(), ArmorPowerT51b)"), "{psc}");
    assert!(psc.contains("B21_S_000A01.Call(Game.GetPlayer(), Fusion:NVSE.GetEquippedObject("), "{psc}");
    compiles_on_fo4(&psc, &UDF_CLASSES);

    {
        let source = "scn DeferProbe\nfloat fAux\nbegin gamemode\n\tCallAfterFrames 3 TNWUDF 2 (2 + fAux)\n\tCallAfterFrames 3 TNWScriptedAnim 2 Player\nend\n";
        let psc = script_psc("DeferProbe", source, &[UDF, ANIM], &[("TNWUDF", &[true]), ("TNWScriptedAnim", &[false])]);
        assert!(psc.contains("((2 + fAux)) as Int)") || psc.contains("(((2 + fAux)) as Int)"), "{psc}");
        assert!(!psc.contains("Form B21Arg0"), "{psc}");
        compiles_on_fo4(&psc, &UDF_CLASSES);
    }

    // TNWUnequip: rForm only reaches base-form parameters, so it is a Form; every parameter has a default as xNVSE fills missing ones.
    {
        let source = "scn TNWUnequip\nref rActor\nref rForm\nBegin Function {rActor, rForm}\n\tif rActor == Player\n\t\tif HasKeyword rForm \"TNWH\"\n\t\t\treturn\n\t\tendif\n\t\tif GetEquipType rForm == 4\n\t\t\treturn\n\t\tendif\n\t\tif HasKeyword rForm \"TNWPA\" && ModelHasBlock rForm \"Arms1P:0\"\n\t\t\treturn\n\t\tendif\n\tendif\nEnd\n";
        let psc = script_psc("TNWUnequip", source, &[], &[]);
        assert!(psc.contains("Function Call(ObjectReference rActor = None, Form rForm = None) Global"), "{psc}");
        compiles_on_fo4(&psc, &[]);
    }
}

const PLAYER_QUEST: (&str, &str, &str) = ("000C1E", "TNWQstPlayerScript", "QUST");
const PLAYER_QUEST_CLASS: (&str, &str) = ("B21_S_000C1D", "ScriptName B21_S_000C1D extends Quest\nInt Property iArmor Auto\nFloat Property fAnimSet2HH Auto\n");

fn with_player_quest(mut record: serde_json::Value) -> serde_json::Value {
    let symbol = &mut record["__source_form_symbols"]["tnwqstplayerscript"];
    symbol[QUEST_SCRIPT_FORM_KEY] = json!("000C1D:FalloutNV.esm");
    symbol[QUEST_SCRIPT_MEMBERS_KEY] = json!(["iArmor", "fAnimSet2HH"]);
    symbol[QUEST_SCRIPT_MEMBER_TYPES_KEY] = json!({"iArmor": "Int", "fAnimSet2HH": "Float"});
    record
}

/// The UDF runs as a Global function, so the condition lambda is a Global function too, named to Fusion:kNVSE by class,
/// and the forms both read resolve inside each function (a property of a Global function's script is None).
#[test]
fn udf_condition_lambdas_are_global_functions_that_resolve_their_forms() {
    let source = "scn TNW360Patch\nint iSneak\nBegin Function {}\n\tif TNWQstPlayerScript.iArmor > 1\n\t\tset iSneak to 1\n\tendif\n\
        \tPlayer.SetActorAnimationPath 0 1 \"characters\\_male\\a.kf\" 1 ({} => TNWQstPlayerScript.iArmor > 0 && Player.GetEquipped TNWList != 1)\nEnd\n";
    let record = with_player_quest(fnv_object_script("TNW360Patch", source, &[PLAYER_QUEST, ("000B01", "TNWList", "FLST")], &[]));
    let translated = translate_scpt_record(&record, "B21", "0B2AA7:FalloutNV.esm").unwrap();
    let psc = translated.psc_text;
    assert!(!psc.contains("B21 unconverted") && !psc.contains(" Property "), "{psc}");
    assert!(psc.contains("\"B21_S_0B2AA7\", \"B21Lambda"), "{psc}");
    assert!(psc.contains("Bool Function B21Lambda") && psc.matches("B21_S_000C1D TNWQstPlayerScript = Game.GetFormFromFile(0x000C1E, \"FalloutNV.esm\") as B21_S_000C1D").count() == 2, "{psc}");
    assert!(psc.contains("FormList TNWList = Game.GetFormFromFile(0x000B01"), "{psc}");
    assert!(translated.properties.is_empty(), "{:?}", translated.properties);
    compiles_on_fo4(&psc, &[PLAYER_QUEST_CLASS]);
}

#[test]
fn engine_coercions_jip_form_first_commands_and_showoff_ini_reads_lower() {
    let source = "scn CoerceProbe\nref rForm\nfloat fValue\nbegin gamemode\n\tAuxVarSetFlt \"*x\" (Player.IsInAir) 0\n\
        \tif GetQuestRunning (GetFormFromMod \"Other.esm\" \"63E3\") == 0\n\t\tInsertNode Player 1 \"Bip01 Pelvis|SC Pelvis\"\n\tendif\n\
        \tSetBipedModelPathAlt TNWArmor 0 \"armor\\a.nif\"\n\tif ModelHasBlock rForm \"Arms1P:0\"\n\t\tset fValue to Clamp (GetINIFloatOrDefault_Cached \"General:iAnim\" \"TNW_Titans.ini\" 1) 0 5\n\tendif\n\
        \tSetFormDescription TNWMsg (GetINIString_Cached \"Translations:Msg\" \"TNW_Translations.ini\")\n\tClearFileCacheShowOff \"TNW_Titans.ini\" 0\n\
        \tSetCameraShakeNoHUDShudder 0.3 0.5\n\tset fValue to 48.3 / (Player.GetWalkSpeed) + (Floor fValue)\nend\n";
    let psc = script_psc("CoerceProbe", source, &[("000B03", "TNWArmor", "ARMO"), ("000B04", "TNWMsg", "MESG")], &[]);
    assert!(!psc.contains("B21 unconverted"), "{psc}");
    for expected in [
        "Fusion:JIP.AuxiliaryVariableSetFloat(\"*x\", ((Fusion:FO76.IsInAir(Game.GetPlayer() as Actor)) as Float)",
        "as Quest)",
        "Fusion:JIP.InsertNode(Game.GetPlayer(), 1, \"Bip01 Pelvis|SC Pelvis\")",
        "Fusion:JIP.SetBipedModelPathAlt(TNWArmor, 0, \"armor\\\\a.nif\")",
        "Fusion:JIP.ModelHasBlock(rForm, \"Arms1P:0\")",
        "Fusion:NVSE.GetINIFloatOrDefault_Cached(\"General:iAnim\", \"TNW_Titans.ini\", 1)",
        "Fusion:JIP.SetFormDescription(TNWMsg, Fusion:NVSE.GetINIString_Cached(\"Translations:Msg\", \"TNW_Translations.ini\"))",
        "Fusion:NVSE.ClearFileCacheShowOff(\"TNW_Titans.ini\", 0)",
        "Game.ShakeCamera(None, 0.3, 0.5)",
        "Fusion:Geck.GetWalkSpeed(Game.GetPlayer() as Actor)",
        "Math.Floor(fValue)",
    ] {
        assert!(psc.contains(expected), "{expected} missing:\n{psc}");
    }
    compiles_on_fo4(&psc, &[]);

    {
        let source = "scn HandlerProbe\nbegin gamemode\n\tSetOnAnimActionEventHandler (Begin Function {int iAction}\n\t\tref rArmor = Player.GetEqObj 2\n\t\tif rArmor\n\t\t\tPlayer.ActivateAnim \"TNW3S.kf\" 0\n\t\tendif\n\tEnd) 1 Player\nend\n";
        let psc = script_psc("HandlerProbe", source, &[], &[]);
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        assert!(psc.contains("rArmor = None"), "{psc}");
    }
}

/// Receipts of every Titans script, grouped: `TITANS_SCRIPTS_JSON=<extracted SCPTs> cargo test -p conv_fnv_scripting
/// titans_receipt_census -- --ignored --nocapture`. The JSON is `[{eid, form_id, source, forms: [[local, eid, sig]],
/// owners: [[quest eid, script local, [members]]]}]`, read from the plugin.
#[test]
#[ignore]
fn titans_receipt_census() {
    let path = std::env::var("TITANS_SCRIPTS_JSON").expect("TITANS_SCRIPTS_JSON");
    let scripts: Vec<serde_json::Value> = serde_json::from_str(&source_vfs::read_to_string(path).unwrap()).unwrap();
    let text = |value: &serde_json::Value| value.as_str().unwrap().to_owned();
    let mut groups = std::collections::BTreeMap::<String, usize>::new();
    for script in &scripts {
        let forms: Vec<(String, String, String)> = script["forms"].as_array().unwrap().iter().map(|f| (text(&f[0]), text(&f[1]), text(&f[2]))).collect();
        let forms: Vec<(&str, &str, &str)> = forms.iter().map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str())).collect();
        let owners: Vec<(String, String, Vec<String>)> =
            script["owners"].as_array().unwrap().iter().map(|o| (text(&o[0]), text(&o[1]), o[2].as_object().unwrap().keys().cloned().collect())).collect();
        let members: Vec<Vec<&str>> = owners.iter().map(|o| o.2.iter().map(String::as_str).collect()).collect();
        let typed: Vec<(&str, &str, &[&str])> = owners.iter().zip(&members).map(|(o, m)| (o.0.as_str(), o.1.as_str(), m.as_slice())).collect();
        let mut record = fnv_object_script(script["eid"].as_str().unwrap(), script["source"].as_str().unwrap(), &forms, &typed);
        for form in script["forms"].as_array().unwrap().iter().filter(|form| !form[3].as_array().is_none_or(Vec::is_empty)) {
            record["__source_form_symbols"][text(&form[1]).to_ascii_lowercase()][SCRIPT_LIST_ENTRIES_KEY] = form[3].clone();
        }
        for owner in script["owners"].as_array().unwrap() {
            record["__source_form_symbols"][text(&owner[0]).to_ascii_lowercase()][QUEST_SCRIPT_MEMBER_TYPES_KEY] = owner[2].clone();
        }
        let owner = format!("{}:FalloutNV.esm", script["form_id"].as_str().unwrap());
        let psc = match translate_scpt_record(&record, "B21", &owner) {
            Ok(translated) => translated.psc_text,
            Err(error) => {
                *groups.entry(format!("FAILED {error}")).or_default() += 1;
                continue;
            }
        };
        if let Ok(dir) = std::env::var("TITANS_PSC_OUT") {
            std::fs::write(format!("{dir}/{}.psc", script["eid"].as_str().unwrap()), &psc).unwrap();
        }
        for line in psc.lines().filter(|line| line.contains(fnv_script_native::lower::UNCONVERTED_COMMENT)) {
            let message = line.split_once(fnv_script_native::lower::UNCONVERTED_COMMENT).unwrap().1.trim();
            *groups.entry(message.chars().take(170).collect()).or_default() += 1;
        }
    }
    let total: usize = groups.values().sum();
    let mut sorted: Vec<_> = groups.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1));
    for (message, count) in sorted {
        println!("{count:5} {message}");
    }
    println!("total {total}");
}

#[test]
fn a_call_through_a_ref_walking_a_list_of_scripts_calls_each_class_by_name() {
    let source = "scn AnimProbe\nref rActor\nref rScript\nBegin Function {rActor}\n\tForEach rScript <- TNWAnimList\n\t\tif eval (Call rScript rActor)\n\t\t\tBreak\n\t\tendif\n\tLoop\nEnd\n";
    let mut record = fnv_object_script("AnimProbe", source, &[("000B01", "TNWAnimList", "FLST")], &[]);
    record["__source_form_symbols"]["tnwanimlist"][SCRIPT_LIST_ENTRIES_KEY] = json!(["045554:FalloutNV.esm", "045555:FalloutNV.esm"]);
    let psc = translate_scpt_record(&record, "B21", "800800:FalloutNV.esm").unwrap().psc_text;
    assert!(!psc.contains("B21 unconverted"), "{psc}");
    for expected in ["String rScript", "new String[2]", "= \"B21_S_045554\"", "= \"B21_S_045555\"", "rScript = B21Scripts1[B21Index1]", "Utility.CallGlobalFunction(rScript, \"Call\""] {
        assert!(psc.contains(expected), "{expected} missing:\n{psc}");
    }
    compiles_on_fo4(&psc, &[]);

    {
        let source = "scn WalkProbe\nref rScript\nBegin GameMode\n\tForEach rScript <- TNWAnimList\n\t\tPlayer.PlaceAtMe rScript\n\tLoop\nEnd\n";
        let mut record = fnv_object_script("WalkProbe", source, &[("000B01", "TNWAnimList", "FLST")], &[]);
        record["__source_form_symbols"]["tnwanimlist"][SCRIPT_LIST_ENTRIES_KEY] = json!(["045554:FalloutNV.esm"]);
        let psc = translate_scpt_record(&record, "B21", "800800:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("String Property rScript"), "{psc}");
    }
}

/// FNV's speaker idles (DialogueBulkyArmor*) are skipped records with no FO4 behavior graph: an idle no record backs is
/// never playing, so its test is false and the converted idles still decide.
#[test]
fn is_idle_playing_on_a_skipped_speaker_idle_is_false() {
    let source = "scn IdleProbe\nref rActor\nBegin Function {rActor}\n\tif rActor.IsIdlePlayingEx DialogueBulkyArmorListenA\n\telseif rActor.IsIdlePlayingEx DialogueBulkyArmorTalkSubtle\n\telse\n\t\treturn\n\tendif\n\trActor.ForceStopIdle\nEnd\n";
    let mut record = fnv_object_script("IdleProbe", source, &[("0CC823", "DialogueBulkyArmorListenA", "IDLE"), ("051E6D", "DialogueBulkyArmorTalkSubtle", "IDLE")], &[]);
    record["__mapped_form_keys"].as_object_mut().unwrap().remove("051E6D:FalloutNV.esm");
    let psc = translate_scpt_record(&record, "B21", "800800:FalloutNV.esm").unwrap().psc_text;
    assert!(!psc.contains("B21 unconverted"), "{psc}");
    assert!(psc.contains("Fusion:JIP.IsIdlePlayingEx(rActor as Actor, DialogueBulkyArmorListenA)") && psc.contains("ElseIf False"), "{psc}");
    compiles_on_fo4(&psc, &[]);
}

#[test]
fn fnv_armor_and_weapon_data_commands_lower_to_the_catalog_natives() {
    let source = "scn DataProbe\nref rForm\nint iMask\nfloat fDR\nbegin gamemode\n\
        \tSetESM 262144 TNWAddon\n\tif GetEquipType rForm == 7 || GetEquipType rForm != 8\n\t\tset iMask to GetEquipmentSlotsMask rForm\n\tendif\n\
        \tSet iMask to GetEBM rForm\n\tif iMask == (SetBit iMask, 2)\n\t\tSetEBM (iMask + 4) rForm\n\tendif\n\
        \tAuxVarSetFlt \"*Old\" ((GetArmorArmorRating rForm) * 0.01) 0 rForm\n\tSetArmorArmorRating (fDR * 100) rForm\n\
        \tset iMask to GetWeaponFlags2 rForm\n\tSetWeaponFlags2 iMask, rForm\n\tset iMask to GetWeaponFlags1 rForm\n\
        \tSetWeaponFlag 6 0 rForm\n\tSetWeaponFlag 20 iMask TNWGun\n\tSetUIFloatAlt \"HUDMainMenu\\EFOVScope\\EFOVIcon\\alpha\" iMask\n\
        \tif eval (StewieGetValue \"bScaleExplosionShake:Tweaks\") == 1\n\t\treturn\n\tendif\n\
        \tSetExplosionHitDamage (GetExplosionHitDamage * 0.9)\nend\n";
    let psc = script_psc("DataProbe", source, &[("000B01", "TNWAddon", "ARMA"), ("000B02", "TNWGun", "WEAP")], &[]);
    assert!(!psc.contains("B21 unconverted"), "{psc}");
    for expected in [
        "Fusion:NVSE.SetEquipmentSlotsMask(262144, TNWAddon)",
        "Fusion:NVSE.GetEquipType(rForm)",
        "Fusion:NVSE.GetEquipmentSlotsMask(rForm)",
        "Fusion:NVSE.GetEquipmentBipedMask(rForm)",
        "Fusion:NVSE.SetEquipmentBipedMask(",
        "Fusion:NVSE.GetArmorAR(rForm)",
        "Fusion:NVSE.SetArmorAR(",
        "Fusion:NVSE.GetWeaponFlags2(rForm)",
        "Fusion:NVSE.SetWeaponFlags2(iMask, rForm)",
        "Fusion:NVSE.SetWeaponFlag(6, 0, rForm)",
        "Fusion:NVSE.SetWeaponFlag(20, iMask, TNWGun)",
        "Fusion:NVSE.SetUIFloatAlt(\"HUDMainMenu\\\\EFOVScope\\\\EFOVIcon\\\\alpha\", iMask)",
        "Fusion:NVSE.StewieGetValue(\"bScaleExplosionShake:Tweaks\")",
        "Fusion:NVSE.SetExplosionHitDamage(",
    ] {
        assert!(psc.contains(expected), "{expected} missing:\n{psc}");
    }
    compiles_on_fo4(&psc, &[]);
}

#[test]
fn a_ref_set_from_the_bare_current_package_command_is_a_form() {
    let source = "scn PackProbe\nref rCurrent\nref rStore\nBegin GameMode\n\tref rCurrent = GetCurrentStablePackage\n\tif eval (rCurrent == rStore)\n\t\tprintc \"x\"\n\tendif\nEnd\n";
    let psc = script_psc("PackProbe", source, &[], &[]);
    assert!(psc.contains("Form Property rCurrent"), "{psc}");
    compiles_on_fo4(&psc, &[]);
}

#[test]
fn ref_members_holding_base_forms_compile_in_both_directions() {
    let owner = ("B21_S_000C1D", "ScriptName B21_S_000C1D extends Quest\nForm Property rSnd Auto\nObjectReference Property rWeap Auto\n");
    let mut record = fnv_object_script("MemberProbe", "scn MemberProbe\nref rLocal\nBegin GameMode\n\tset rLocal to TNWQstPlayerScript.rSnd\n\tPlayer.PlaceAtMe rLocal\n\tset TNWQstPlayerScript.rWeap to (GetRefVariable \"rHk\" (GetFormFromMod \"A.esp\" \"1C15\"))\nEnd\n", &[PLAYER_QUEST], &[]);
    let symbol = &mut record["__source_form_symbols"]["tnwqstplayerscript"];
    symbol[QUEST_SCRIPT_FORM_KEY] = json!("000C1D:FalloutNV.esm");
    symbol[QUEST_SCRIPT_MEMBERS_KEY] = json!(["rSnd", "rWeap"]);
    symbol[QUEST_SCRIPT_MEMBER_TYPES_KEY] = json!({"rSnd": "ObjectReference", "rWeap": "ObjectReference"});
    let psc = translate_scpt_record(&record, "B21", "800800:FalloutNV.esm").unwrap().psc_text;
    assert!(psc.contains("Form Property rLocal") && psc.contains("as ObjectReference)"), "{psc}");
    compiles_on_fo4(&psc, &[owner]);
}

/// A pass over the run's scripts makes the owner's `ref` property a Form and types the writer's member as Form, so no
/// cast (and no None at runtime) is needed.
#[test]
fn a_ref_another_script_sets_to_a_base_form_is_a_form_property_in_its_owner() {
    use crate::form_ref_members::{attach, collect};
    let writer_source = "scn WriterProbe\nBegin GameMode\n\tset TNWQstPlayerScript.rWeap to (GetRefVariable \"rHk\" (GetFormFromMod \"A.esp\" \"1C15\"))\nEnd\n";
    let mut writer = fnv_object_script("WriterProbe", writer_source, &[PLAYER_QUEST], &[]);
    let symbol = &mut writer["__source_form_symbols"]["tnwqstplayerscript"];
    symbol[QUEST_SCRIPT_FORM_KEY] = json!("000C1D:FalloutNV.esm");
    symbol[QUEST_SCRIPT_MEMBERS_KEY] = json!(["rWeap"]);
    symbol[QUEST_SCRIPT_MEMBER_TYPES_KEY] = json!({"rWeap": "ObjectReference"});
    let mut owner = fnv_object_script("OwnerProbe", "scn OwnerProbe\nref rWeap\nBegin GameMode\n\tif rWeap\n\t\tprintc \"x\"\n\tendif\nEnd\n", &[], &[]);
    let functions = crate::function_map::load_native_function_map().unwrap();
    let found = collect([&writer, &owner].into_iter(), &functions);
    assert_eq!(found.iter().collect::<Vec<_>>(), ["000C1D:FALLOUTNV.ESM|rweap"]);
    attach(&mut owner, "000C1D:FalloutNV.esm", &found);
    attach(&mut writer, "800801:FalloutNV.esm", &found);
    let owner_psc = translate_scpt_record(&owner, "B21", "000C1D:FalloutNV.esm").unwrap().psc_text;
    assert!(owner_psc.contains("Form Property rWeap"), "{owner_psc}");
    let psc = translate_scpt_record(&writer, "B21", "800801:FalloutNV.esm").unwrap().psc_text;
    assert!(!psc.contains("as ObjectReference)"), "{psc}");
    compiles_on_fo4(&psc, &[("B21_S_000C1D", "ScriptName B21_S_000C1D extends Quest\nForm Property rWeap Auto\n")]);
}

/// Regression (FNV_S_10062D:45 `NQlvl.DayLastSpawned = GameDaysPassed`, FNV_S_17B770:205 `VFactionSquad.fSpawnTime = 0`):
/// a global written into a member is its number, so the run-wide pass must not turn an Int or Float member into a Form.
#[test]
fn numeric_members_written_from_a_global_keep_their_type() {
    use crate::form_ref_members::{attach, collect};
    let source = "scn WriterNumeric\nBegin GameMode\n\tset TNWQstPlayerScript.iDay to GameDaysPassed\n\tset TNWQstPlayerScript.fSpawn to GameDaysPassed\n\tset TNWQstPlayerScript.fSpawn to 0\nEnd\n";
    let mut writer = fnv_object_script("WriterNumeric", source, &[PLAYER_QUEST, ("000B05", "GameDaysPassed", "GLOB")], &[]);
    let symbol = &mut writer["__source_form_symbols"]["tnwqstplayerscript"];
    symbol[QUEST_SCRIPT_FORM_KEY] = json!("000C1D:FalloutNV.esm");
    symbol[QUEST_SCRIPT_MEMBERS_KEY] = json!(["iDay", "fSpawn"]);
    symbol[QUEST_SCRIPT_MEMBER_TYPES_KEY] = json!({"iDay": "Int", "fSpawn": "Float"});
    let functions = crate::function_map::load_native_function_map().unwrap();
    let found = collect([&writer].into_iter(), &functions);
    attach(&mut writer, "800802:FalloutNV.esm", &found);
    assert_eq!(writer["__source_form_symbols"]["tnwqstplayerscript"][QUEST_SCRIPT_MEMBER_TYPES_KEY], json!({"iDay": "Int", "fSpawn": "Float"}));
    let psc = translate_scpt_record(&writer, "B21", "800802:FalloutNV.esm").unwrap().psc_text;
    assert!(!psc.contains(" = None"), "{psc}");
    compiles_on_fo4(&psc, &[("B21_S_000C1D", "ScriptName B21_S_000C1D extends Quest\nInt Property iDay Auto\nFloat Property fSpawn Auto\n")]);

    {
        use crate::form_ref_members::{attach, collect};
        let source = "scn WriterMixed\nBegin GameMode\n\tset TNWQstPlayerScript.iDay to SomeSound\n\tset TNWQstPlayerScript.rSnd to SomeSound\nEnd\n";
        let mut writer = fnv_object_script("WriterMixed", source, &[PLAYER_QUEST, ("000B06", "SomeSound", "SOUN")], &[]);
        let symbol = &mut writer["__source_form_symbols"]["tnwqstplayerscript"];
        symbol[QUEST_SCRIPT_FORM_KEY] = json!("000C1D:FalloutNV.esm");
        symbol[QUEST_SCRIPT_MEMBERS_KEY] = json!(["iDay", "rSnd"]);
        symbol[QUEST_SCRIPT_MEMBER_TYPES_KEY] = json!({"iDay": "Int", "rSnd": "ObjectReference"});
        let functions = crate::function_map::load_native_function_map().unwrap();
        let found = collect([&writer].into_iter(), &functions);
        attach(&mut writer, "800803:FalloutNV.esm", &found);
        assert_eq!(writer["__source_form_symbols"]["tnwqstplayerscript"][QUEST_SCRIPT_MEMBER_TYPES_KEY], json!({"iDay": "Int", "rSnd": "Form"}));
    }
}
