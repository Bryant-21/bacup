//! Each fixture is our own script, written to exercise a GECK shape that must convert, keep what lowers, and compile.
use super::*;
use serde_json::json;

/// `schr_type`: 0 object, 256 magic effect. `forms`: the source forms the script names, with their signatures.
fn translate(eid: &str, source: &str, schr_type: i64, forms: &[(&str, &str)], attached_to: &str) -> TranslatedScript {
    let mut fields = vec![json!({"SCHR": {"type": schr_type}}), json!({"SCTX": source})];
    let mut symbols = serde_json::Map::new();
    let mut mapped = serde_json::Map::new();
    for (index, (name, signature)) in forms.iter().enumerate() {
        let source_key = format!("{:06X}:FalloutNV.esm", 0x100 + index);
        fields.push(json!({"SCRO": source_key}));
        symbols.insert(name.to_ascii_lowercase(), json!({"form_key": source_key, "signature": signature}));
        mapped.insert(source_key, json!(format!("{:06X}:FalloutNV.esm", 0x100 + index)));
    }
    let record = json!({"eid": eid, "fields": fields, "__source_form_symbols": symbols, "__mapped_form_keys": mapped});
    let attachments = [ScptAttachmentEvidence { source_target_form_key: "000900:FalloutNV.esm".into(), target_signature: attached_to.into() }];
    let translated = translate_scpt_record_with_attachments(&record, "B21", "000800:FalloutNV.esm", &attachments)
        .unwrap_or_else(|error| panic!("{eid}: {error}"));
    let natives = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
    let corpus = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
    let compiled = papyrus_core::compiler::compile_source(
        &translated.psc_text,
        &[natives.to_string(), corpus.to_string_lossy().into_owned()],
        papyrus_core::profile::Game::Fo4,
        None,
    );
    assert!(compiled.ok, "{eid}: {:?}\n{}", compiled.diagnostics, translated.psc_text);
    translated
}

fn event<'a>(psc: &'a str, name: &str) -> &'a str {
    let start = psc.find(&format!("Event {name}(")).unwrap_or_else(|| panic!("no {name}:\n{psc}"));
    &psc[start..start + psc[start..].find("EndEvent").unwrap()]
}

#[test]
fn guard_else_if_is_a_plain_else_and_unbound_quest_members_are_comments() {
    let bots = ["SynthBot01REF", "SynthBot02REF", "SynthBot03REF", "SynthBot04REF", "SynthBot05REF", "SynthBot06REF"];
    let mut forms = bots.iter().map(|name| (*name, "ACHR")).collect::<Vec<_>>();
    forms.extend([("SynthQuestA", "QUST"), ("SynthQuestB", "QUST"), ("SynthPatrolUpgraded", "GLOB")]);
    let psc = translate("SynthGuardScript", include_str!("fixtures/SynthGuardScript.geck"), 0, &forms, "NPC_").psc_text;
    let hit = event(&psc, "OnHit");
    // `Else if alerted != 1` is the Else of `If alerted == 1`.
    assert!(hit.contains("If (alerted == 1)\n            Return\n        Else\n"), "{psc}");
    assert!(hit.contains("(SynthBot04REF as Actor).StartCombat("), "{psc}");
    assert!(psc.contains("; B21 unconverted:"), "{psc}");
}

#[test]
fn menu_mode_filters_and_calls_name_the_fo4_menu() {
    let vending = translate("SynthVendingScript", include_str!("fixtures/SynthVendingScript.geck"), 0,
        &[("SynthVendMsg", "MESG"), ("SynthTonicA", "ALCH"), ("SynthTonicB", "ALCH"), ("SynthTonicC", "ALCH")], "ACTI").psc_text;
    assert!(event(&vending, "OnMenuOpenCloseEvent").contains("If (asMenuName == \"MessageBoxMenu\")"), "{vending}");
    let crate_psc = translate("SynthCrateScript", include_str!("fixtures/SynthCrateScript.geck"), 0, &[], "CONT").psc_text;
    assert!(crate_psc.contains("B21MenuOpen_ContainerMenu = abOpening") && crate_psc.contains("(bShip == 2) && ((B21MenuOpen_ContainerMenu as Int) == 0)"), "{crate_psc}");
}

fn function<'a>(psc: &'a str, name: &str) -> &'a str {
    let start = psc.find(&format!("Function {name}(")).unwrap_or_else(|| panic!("no {name}:\n{psc}"));
    &psc[start..start + psc[start..].find("EndFunction").unwrap()]
}

/// GECK OnTrigger runs every frame the player stays inside: an escort script's fade counts down over frames before
/// EnablePlayerControls, so a one-shot OnTriggerEnter would leave the player locked.
#[test]
fn on_trigger_blocks_repeat_while_inside_and_sample_the_script_clock() {
    let forms = [("SynthStashChest", "REFR"), ("SynthGuideREF", "ACHR"), ("SynthGuideMarker", "REFR"), ("SynthEntryMarker", "REFR"), ("SynthGate", "QUST"), ("SynthQuestB", "QUST")];
    let psc = translate("SynthEscortTriggerScript", include_str!("fixtures/SynthEscortTriggerScript.geck"), 0, &forms, "ACTI").psc_text;
    let body = function(&psc, "B21OnTrigger");
    assert!(body.contains("(akActionRef == Game.GetPlayer())") && body.contains("Fusion:Geck.EnablePlayerControls("), "{psc}");
    let enter = event(&psc, "OnTriggerEnter");
    assert!(enter.contains("B21TriggerRefs.Add(akActionRef)") && enter.contains("While (B21TriggerRefs.Find(akActionRef) >= 0") && enter.contains("B21OnTrigger(akActionRef)"), "{psc}");
    let leave = event(&psc, "OnTriggerLeave");
    let (seated, removed) = (leave.find("GetSitState() != 0").expect(&psc), leave.find("B21TriggerRefs.Remove(B21TriggerRefs.Find(akActionRef))").expect(&psc));
    assert!(seated < removed, "a seated actor stays inside until it stands: {psc}");

    {
        let psc = translate("SynthRoomTriggerScript", include_str!("fixtures/SynthRoomTriggerScript.geck"), 0, &[("SynthStory", "QUST")], "ACTI").psc_text;
        let trigger = function(&psc, "B21OnTrigger");
        assert!(trigger.contains("B21GameModeLastClock = B21GameModeCurrentClock"), "{psc}");
    }
}

#[test]
fn fatigue_goes_to_the_fusion_fatigue_pool() {
    let gas = translate("SynthSleepGasEffect", include_str!("fixtures/SynthSleepGasEffect.geck"), 256, &[], "MGEF").psc_text;
    assert!(gas.contains("Fusion:Geck.DamageFatigue(victim as Actor, 7500"), "{gas}");
    let gloves = translate("SynthPadHitScript", include_str!("fixtures/SynthPadHitScript.geck"), 0, &[], "WEAP").psc_text;
    assert!(gloves.contains("Fusion:Geck.DamageFatigue(padTarget as Actor, 20"), "{gloves}");
}

#[test]
fn ref_variables_and_names_resolve_to_the_type_their_use_gives() {
    let psc = translate("SynthShoveEffect", include_str!("fixtures/SynthShoveEffect.geck"), 256,
        &[("SynthBossREF", "ACHR"), ("SynthSturdyPerk", "PERK"), ("SynthSturdyMsg", "MESG")], "MGEF").psc_text;
    assert!(psc.contains("SynthBossREF.PushActorAway(SelfVar as Actor, 12"), "{psc}");

    {
        let source = "scn RepellantProbe\nref HitTarget\nref Explode\nBEGIN ScriptEffectStart\nset HitTarget to GetSelf\nSet Explode to 1\nEND\nBEGIN ScriptEffectFinish\nif Explode == 1\nset Explode to 0\nendif\nEND\n";
        let psc = translate("RepellantProbe", source, 256, &[], "MGEF").psc_text;
        assert!(psc.contains("Int Property Explode"), "{psc}");
        assert!(psc.contains("ObjectReference Property HitTarget"), "{psc}");
    }

    {
        let source = "scn TagSkillProbe\nBegin OnActivate\nif (IsPlayerTagSkill Lockpick)\nplayer.additem Lockpick 12\nendif\nEnd\n";
        let psc = translate("TagSkillProbe", source, 0, &[("Lockpick", "MISC")], "ACTI").psc_text;
        assert!(psc.contains("MiscObject Property Lockpick"), "{psc}");
        assert!(!psc.contains("unconverted"), "{psc}");
    }

    {
        let source = "scn SittingProbe\nref myLinkedActor\nBegin OnTriggerEnter player\nset myLinkedActor to GetLinkedRef\nif myLinkedActor.GetSitting == 0\nmyLinkedActor.EVP\nendif\nEnd\n";
        let psc = translate("SittingProbe", source, 0, &[], "ACTI").psc_text;
        assert!(psc.contains("(myLinkedActor as Actor).GetSitState()"), "{psc}");
    }
}

#[test]
fn say_to_done_blocks_become_functions_the_topic_infos_end_fragments_call_on_the_speaker() {
    let script = translate("SynthTourGuideScript", include_str!("fixtures/SynthTourGuideScript.geck"), 0, &[], "NPC_");
    let psc = &script.psc_text;
    assert!(event(psc, "OnCombatStateChanged").contains("SetRestrained(0 != 0)"), "{psc}");
    assert!(!psc.contains("block SayToDone"), "{psc}");
    let handler = psc.split("Function B21_SayToDone_SynthTour00()\n").nth(1).and_then(|rest| rest.split("EndFunction").next()).unwrap_or_else(|| panic!("{psc}"));
    assert!(handler.contains("SetRestrained(0 != 0)"), "{psc}");
    assert_eq!(psc.matches("Function B21_SayToDone_SynthTour02()").count(), 1, "{psc}");

    let source = include_str!("fixtures/SynthTourGuideScript.geck");
    let topics = say_to_done_topics(&json!({"fields": [{"SCHR": {"type": 0}}, {"SCTX": source}]}));
    assert!(topics.iter().any(|topic| topic == "SynthTour00"), "{topics:?}");
    // A quest script has no speaker to be called on.
    assert!(say_to_done_topics(&json!({"fields": [{"SCHR": {"type": 1}}, {"SCTX": source}]})).is_empty());

    let info = json!({
        "eid": "SynthTour00Info",
        "fields": [],
        "__source_form_symbols": {},
        "__mapped_form_keys": {},
        SAY_TO_DONE_KEY: [{"script": "000800:FalloutNV.esm", "function": "B21_SayToDone_SynthTour00"}],
    });
    let info = crate::dialogue::translate_info_record(&info, "B21", "FalloutNV.esm", false, "000A01:FalloutNV.esm").unwrap();
    let fragment = info.fragment_psc_text.unwrap();
    assert_eq!(info.fragment_phases, [crate::dialogue::InfoFragmentPhase::End], "{fragment}");
    assert!(fragment.contains("b21SaidBy0.B21_SayToDone_SynthTour00()"), "{fragment}");
    let imports = tempfile::tempdir().unwrap();
    std::fs::write(imports.path().join(format!("{}.psc", script.script_class_name)), psc).unwrap();
    let natives = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
    let corpus = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
    let compiled = papyrus_core::compiler::compile_source(
        &fragment,
        &[imports.path().to_string_lossy().into_owned(), natives.to_string(), corpus.to_string_lossy().into_owned()],
        papyrus_core::profile::Game::Fo4,
        None,
    );
    assert!(compiled.ok, "{:?}\n{fragment}", compiled.diagnostics);
}

#[test]
fn event_blocks_become_fo4_events() {
    let source = "scn T\nshort released\nbegin OnRelease\nset released to 1\nend\nbegin onMagicEffectHit ProbeMagicEffect\nset released to 2\nend\n";
    let psc = translate("MagicHitProbe", source, 0, &[("ProbeMagicEffect", "MGEF")], "ACTI").psc_text;
    assert!(event(&psc, "OnRelease").contains("released = 1"), "{psc}");
    let hit = event(&psc, "OnMagicEffectApply");
    assert!(hit.contains("RegisterForMagicEffectApplyEvent(Self)") && hit.contains("(akEffect == ProbeMagicEffect)"), "{psc}");
    assert!(event(&psc, "OnLoad").contains("RegisterForMagicEffectApplyEvent(Self)"), "{psc}");

    let source = "scn EquipProbe\nshort worn\nBegin OnActorEquip ProbeCollar\nset worn to 1\nEnd\nBegin OnActorUnequip ProbeCollar\nset worn to 0\nEnd\n";
    let psc = translate("EquipProbe", source, 0, &[("ProbeCollar", "ARMO")], "NPC_").psc_text;
    assert!(event(&psc, "OnItemEquipped").contains("(akBaseObject == ProbeCollar)"), "{psc}");
    assert!(event(&psc, "OnItemUnequipped").contains("worn = 0"), "{psc}");

    {
        let psc = translate("SynthTargetScript", include_str!("fixtures/SynthTargetScript.geck"), 0, &[("SynthRange", "QUST"), ("SynthTutorial", "QUST")], "ACTI").psc_text;
        let hit = event(&psc, "OnHit");
        assert!(hit.contains("SynthTutorial.SetStage(62)"), "{psc}");
        assert!(event(&psc, "OnLoad").contains("RegisterForHitEvent(Self)"), "{psc}");
    }

    {
        let psc = translate("SynthLockboxScript", include_str!("fixtures/SynthLockboxScript.geck"), 0,
            &[("SynthHintMsg", "MESG"), ("SynthKeyMsg", "MESG"), ("SynthLockboxKey", "KEYM"), ("SynthTreasureA", "MISC"), ("SynthTreasureB", "MISC")], "CONT").psc_text;
        assert!(psc.contains("ObjectReference B21LastActionRef"), "{psc}");
        assert!(event(&psc, "OnActivate").contains("B21LastActionRef = akActionRef"), "{psc}");
        assert!(event(&psc, "OnTimer").contains("Self.Activate(B21LastActionRef, true)"), "{psc}");
    }

    {
        let source = "scn FireEventProbe\nint bDoOnce\nbegin OnFire\nif bDoOnce == 0\nset bDoOnce to 1\nendif\nend\n";
        let psc = translate("FireEventProbe", source, 0, &[], "WEAP").psc_text;
        assert!(event(&psc, "OnAnimationEvent").contains("If (asEventName == \"weaponFire\")"), "{psc}");
        assert!(event(&psc, "OnEquipped").contains("RegisterForAnimationEvent(akActor, \"weaponFire\")"), "{psc}");
        assert!(event(&psc, "OnUnequipped").contains("UnregisterForAnimationEvent(akActor, \"weaponFire\")"), "{psc}");
    }

    {
        let psc = translate("SynthBladeScript", include_str!("fixtures/SynthBladeScript.geck"), 0,
            &[("SynthBladeSpell", "SPEL"), ("SynthBladeWeap", "WEAP")], "WEAP").psc_text;
        let sell = event(&psc, "OnContainerChanged");
        assert!(sell.contains("akNewContainer != None && B21MenuOpen_BarterMenu") && sell.contains("akOldContainer == Game.GetPlayer()"), "{psc}");
        assert!(sell.contains("RemoveSpell("), "{psc}");
    }
}

/// A door script's SCDA compiles `SCAOnActor Player` with no parameter; `(GetStage Q 110 != 1)` compares 110.
#[test]
fn arguments_past_a_functions_parameters_are_what_geck_compiled() {
    let source = "scn T\nshort s\nBegin OnActivate\nSCAOnActor Player\nRemoveAllItems Player 0 1\nif (GetStage ProbeQuest 110 != 1)\nset s to 1\nendif\nEnd\n";
    let psc = translate("ArgumentProbe", source, 0, &[("ProbeQuest", "QUST")], "ACTI").psc_text;
    assert!(psc.contains("(Self as Actor).StopCombatAlarm()"), "{psc}");
    assert!(psc.contains("If (110 != 1)"), "{psc}");
    assert!(psc.contains("Self.RemoveAllItems(Game.GetPlayer(), 0 != 0)"), "{psc}");
    assert!(!psc.contains("unconverted"), "{psc}");
}

#[test]
fn the_fusion_geck_header_compiles() {
    let natives = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
    let corpus = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
    let source = source_vfs::read_to_string(format!("{natives}/Fusion/Geck.psc")).unwrap();
    let compiled = papyrus_core::compiler::compile_source(&source, &[natives.to_string(), corpus.to_string_lossy().into_owned()], papyrus_core::profile::Game::Fo4, None);
    assert!(compiled.ok, "{:?}", compiled.diagnostics);
}

#[test]
fn geck_systems_fo4_lacks_lower_to_fusion_geck() {
    let source = "scn T\nBegin SayToDone\nModDisposition Player 25\nSetQuestObject TestItem 1\nDisableNavMesh TestNavMesh\nEnableNavMesh TestNavMesh\nSetSecuritronExpression TestSecuritronREF Infantry Neutral\nSetNoActivationSound TestSound\nClearNoActivationSound\nSendAssaultAlarm\nif GetAV Fatigue <= 0\nRestoreAV Fatigue 50\nendif\nEnd\n";
    let forms = [("TestItem", "MISC"), ("TestNavMesh", "NAVM"), ("TestSecuritronREF", "ACHR"), ("TestSound", "SOUN")];
    let psc = translate("AlarmProbe", source, 0, &forms, "NPC_").psc_text;
    assert!(event(&psc, "OnInit").contains("Fusion:Geck.RegisterForSayToDone(Self, \""), "{psc}");
    // OnInit runs once per save, so a save made before the registration existed needs OnLoad (an FO3 NPC script).
    assert!(event(&psc, "OnLoad").contains("Fusion:Geck.RegisterForSayToDone(Self, \""), "{psc}");
    let said = &psc[psc.find("Function B21_SayToDone()").unwrap_or_else(|| panic!("{psc}"))..];
    for call in [
        "Fusion:Geck.ModDisposition(Self as Actor, Game.GetPlayer() as Actor, 25 as Int)",
        "Fusion:Geck.SetQuestObject(TestItem, 1 != 0)",
        "Fusion:Geck.DisableNavMesh(TestNavMesh)",
        "Fusion:Geck.EnableNavMesh(TestNavMesh)",
        "Fusion:Geck.SetSecuritronExpression(TestSecuritronREF, \"Infantry\", \"Neutral\")",
        "Fusion:Geck.SetNoActivationSound(TestSound)",
        "Fusion:Geck.ClearNoActivationSound()",
        "Fusion:Geck.SendAssaultAlarm(Self)",
        "Fusion:Geck.GetFatigue(Self as Actor)",
        "Fusion:Geck.RestoreFatigue(Self as Actor, 50",
    ] {
        assert!(said.contains(call), "{call}\n{psc}");
    }
    assert!(!psc.contains("unconverted"), "{psc}");
}

/// A birth quest script: MenuMode moves the birth to 61 while the race menu is open, and only GameMode goes on to
/// 62, whose player package would close the menu.
#[test]
fn quest_game_mode_waits_while_a_menu_is_open() {
    let source = "scn MenuGateProbe\nshort runTimer\nbegin menumode\n\tif getstage ProbeBirth == 60\n\t\tsetstage ProbeBirth 61\n\tendif\nend\nbegin gamemode\n\tif getstage ProbeBirth == 61\n\t\tsetstage ProbeBirth 62\n\tendif\nend\n";
    let psc = translate("MenuGateProbe", source, 1, &[("ProbeBirth", "QUST")], "QUST").psc_text;
    let tick = event(&psc, "OnTimer");
    let (guard, stage) = (tick.find("!Fusion:GameMode.CanRunGameMode()").expect(&psc), tick.find("SetStage(62)").expect(&psc));
    assert!(guard < stage, "{psc}");
}
