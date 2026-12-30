mod unified_common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use unified_common::RecordingSink;
use bacup_driver::api::PapyrusCompiler;
use bacup_driver::model::models::ConversionContext;
use bacup_driver::unified::error::{UnifiedError, UnifiedResult};
use bacup_driver::unified::record::script_compile::{ScriptCompileEnv, ScriptCompiler};
use bacup_driver::unified::record::skyrim_quests::{
    QuestCompileOptions, SkyrimQuestNative, compile_and_attach_skyrim_minimal_quests,
    copy_skyrim_quest_runtime_assets, find_skyrim_quest_runtime_asset, prepare_skyrim_minimal_quest_actions,
    skyrim_quest_runtime_converted_roots,
};
use conversion_native::skyrimse_fo4_runtime::papyrus::SkyrimPscCompilerEvidence;
use conversion_native::skyrimse_fo4_runtime::planner::SkyrimMinimalQuestActionRequest;
use serde_json::{Value, json};

#[derive(Default)]
struct FakeNative {
    candidates: String,
    manifest: String,
    requirements: String,
    calls: Mutex<Vec<String>>,
    evidence: Mutex<Vec<SkyrimPscCompilerEvidence>>,
    asset_manifest: Mutex<Option<Value>>,
}

impl FakeNative {
    fn called(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn note(&self, call: &str) {
        self.calls.lock().unwrap().push(call.to_owned());
    }
}

impl SkyrimQuestNative for FakeNative {
    fn candidates_json(&self) -> UnifiedResult<String> {
        self.note("candidates");
        Ok(if self.candidates.is_empty() { "[]".into() } else { self.candidates.clone() })
    }

    fn install_actions(&self, _: &str, _: Vec<SkyrimMinimalQuestActionRequest>) -> UnifiedResult<()> {
        self.note("install_actions");
        Ok(())
    }

    fn emit_psc_manifest_json(&self, _: &Path) -> UnifiedResult<String> {
        self.note("manifest");
        Ok(if self.manifest.is_empty() { "[]".into() } else { self.manifest.clone() })
    }

    fn reconcile_compiler_evidence(&self, evidence: Vec<SkyrimPscCompilerEvidence>) -> UnifiedResult<u32> {
        self.note("reconcile_evidence");
        let count = evidence.len() as u32;
        *self.evidence.lock().unwrap() = evidence;
        Ok(count)
    }

    fn asset_requirements_json(&self) -> UnifiedResult<String> {
        self.note("requirements");
        Ok(if self.requirements.is_empty() {
            r#"{"output_plugin":"","requirements":[]}"#.into()
        } else {
            self.requirements.clone()
        })
    }

    fn install_asset_manifest_json(&self, manifest_json: &str) -> UnifiedResult<String> {
        self.note("install_asset_manifest");
        *self.asset_manifest.lock().unwrap() = Some(serde_json::from_str(manifest_json).unwrap());
        Err(UnifiedError::Native("stop after manifest".into()))
    }

    fn reconcile_copy_receipt_json(&self, _: &str) -> UnifiedResult<u32> {
        self.note("reconcile_receipt");
        Ok(0)
    }
}

fn ctx(mod_path: &Path, source: &str) -> ConversionContext {
    ConversionContext {
        source_game: source.into(),
        target_game: "fo4".into(),
        mod_path: mod_path.to_path_buf(),
        ..Default::default()
    }
}

fn compiler<'a>(mod_path: &'a Path, sink: &'a RecordingSink) -> ScriptCompiler<'a> {
    ScriptCompiler::new(
        ScriptCompileEnv {
            mod_path,
            source_game: "skyrimse",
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

const OPTIONS: QuestCompileOptions<'static> = QuestCompileOptions {
    convert_scripts: true,
    conversion_workers: 1,
    selector: PapyrusCompiler::Native,
    target_data_dir: None,
};

fn manifest_row(class: &str) -> Value {
    json!({
        "manifest_id": format!("m-{class}"),
        "class_name": class,
        "relative_source_path": format!("{class}.psc"),
        "source_blake3": "0".repeat(64),
        "kind": "quest-fragment",
        "required": true,
    })
}

fn write_psc(mod_path: &Path, class: &str, body: &str) {
    let path = mod_path.join("Scripts/Source/User").join(format!("{class}.psc"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn canonical(path: &Path) -> PathBuf {
    let c = fs::canonicalize(path).unwrap();
    PathBuf::from(c.to_string_lossy().trim_start_matches(r"\\?\"))
}

#[test]
fn other_pairs_never_touch_the_native_run() {
    let temp = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    let native = FakeNative { manifest: json!([manifest_row("X")]).to_string(), ..Default::default() };
    let compiler = compiler(temp.path(), &sink);
    for source in ["fo76", "fnv"] {
        let ctx = ctx(temp.path(), source);
        assert_eq!(prepare_skyrim_minimal_quest_actions(&native, &ctx, &compiler, &sink).unwrap(), 0);
        assert_eq!(compile_and_attach_skyrim_minimal_quests(&native, &ctx, &compiler, OPTIONS, &sink).unwrap(), 0);
        assert_eq!(copy_skyrim_quest_runtime_assets(&native, &ctx, &sink).unwrap(), 0);
    }
    assert!(native.called().is_empty());
}

#[test]
fn converted_roots_exclude_output_staging() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("port/data");
    fs::create_dir_all(output.join("converted")).unwrap();
    fs::write(output.join("stale.xwm"), b"stale prior regeneration").unwrap();
    let mut ctx = ctx(&temp.path().join("port"), "skyrimse");

    assert!(skyrim_quest_runtime_converted_roots(&ctx).is_empty());
    for unsafe_root in [output.clone(), output.join("converted"), output.parent().unwrap().to_path_buf()] {
        ctx.skyrim_quest_runtime_converted_asset_roots = vec![unsafe_root];
        assert!(skyrim_quest_runtime_converted_roots(&ctx).is_empty());
    }

    let declared = temp.path().join("fresh-converted");
    fs::create_dir_all(&declared).unwrap();
    ctx.skyrim_quest_runtime_converted_asset_roots = vec![declared.clone(), declared.clone(), temp.path().join("absent")];
    assert_eq!(skyrim_quest_runtime_converted_roots(&ctx), [canonical(&declared)]);
}

#[test]
fn asset_lookup_is_case_insensitive_and_names_the_missing_candidates() {
    let temp = tempfile::tempdir().unwrap();
    let voice = temp.path().join("Sound/Voice");
    fs::create_dir_all(&voice).unwrap();
    fs::write(voice.join("ABC_1.FUZ"), b"x").unwrap();
    let roots = [temp.path().to_path_buf()];

    let (path, relative) =
        find_skyrim_quest_runtime_asset(&roots, &["Sound\\Voice//abc_1.fuz".to_owned()], "label").unwrap();
    assert!(path.file_name().unwrap().eq_ignore_ascii_case("ABC_1.FUZ"));
    assert_eq!(relative, "Sound/Voice/abc_1.fuz");

    let error = find_skyrim_quest_runtime_asset(&roots, &["a/b.lip".to_owned(), "c/d.lip".to_owned()], "Source LIP")
        .unwrap_err()
        .message();
    assert_eq!(error, "Source LIP is missing from declared roots: a/b.lip, c/d.lip");
}

fn requirement() -> Value {
    json!({
        "source_info": "000A@Skyrim.esm",
        "target_info": "0801@Out.esp",
        "source_speaker": "S",
        "target_speaker": "T",
        "response_number": 1,
        "transcript": "hello",
        "voice_type": "MaleEvenToned",
        "source_voice_directory": "Sound/Voice/Skyrim.esm/MaleEvenToned",
        "source_stems": ["000a_1", "000A_1"],
        "target_voice_path": "Sound/Voice/Out.esp/Voice",
    })
}

#[test]
fn runtime_asset_copy_builds_hashed_evidence_for_the_native_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    let source = temp.path().join("source");
    let converted = temp.path().join("converted");
    let voice = source.join("Sound/Voice/Skyrim.esm/MaleEvenToned");
    let target = converted.join("Sound/Voice/Out.esp/Voice");
    fs::create_dir_all(&voice).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::write(voice.join("000A_1.FUZ"), b"fuz-bytes").unwrap();
    fs::write(voice.join("000a_1.lip"), b"lip-bytes").unwrap();
    fs::write(target.join("000801_01.wav"), b"wav-bytes").unwrap();
    fs::write(target.join("000801_01.lip"), b"target-lip").unwrap();

    let native = FakeNative {
        requirements: json!({"output_plugin": "Out.esp", "requirements": [requirement()]}).to_string(),
        ..Default::default()
    };
    let mut ctx = ctx(&temp.path().join("port"), "skyrimse");
    ctx.source_data_dir = Some(source);
    ctx.skyrim_quest_runtime_converted_asset_roots = vec![converted];

    let error = copy_skyrim_quest_runtime_assets(&native, &ctx, &sink).unwrap_err();
    assert_eq!(error.message(), "stop after manifest");
    assert_eq!(native.called(), ["requirements", "install_asset_manifest"]);

    let manifest = native.asset_manifest.lock().unwrap().clone().unwrap();
    assert_eq!(manifest["output_plugin"], "Out.esp");
    let intent = &manifest["intents"][0];
    let hash = |bytes: &[u8]| blake3::hash(bytes).to_hex().to_string();
    assert_eq!(intent["source_fuz"]["blake3"], hash(b"fuz-bytes"));
    assert_eq!(intent["source_fuz"]["relative_path"], "Sound/Voice/Skyrim.esm/MaleEvenToned/000a_1.fuz");
    assert_eq!(intent["source_fuz"]["byte_len"], 9);
    assert_eq!(intent["source_fuz"]["provenance"], json!({"kind": "loose_file"}));
    assert_eq!(intent["target_audio"]["format"], "wav");
    assert_eq!(intent["target_audio"]["evidence"]["blake3"], hash(b"wav-bytes"));
    assert_eq!(intent["target_audio"]["evidence"]["relative_path"], "Sound/Voice/Out.esp/Voice/000801_01.wav");
    assert_eq!(
        intent["target_audio"]["evidence"]["provenance"],
        json!({
            "kind": "converted",
            "source_blake3": hash(b"fuz-bytes"),
            "converter": "declared-converted-artifact-root",
        })
    );
    assert_eq!(intent["target_lip"]["provenance"]["source_blake3"], hash(b"lip-bytes"));
    assert_eq!(intent["sequence"], Value::Null);
    assert_eq!(intent["response_number"], 1);
}

#[test]
fn invalid_manifest_aborts_before_compiling() {
    let temp = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    write_psc(temp.path(), "Wrong", "Scriptname Other extends Quest\n");
    let native = FakeNative {
        manifest: json!([manifest_row("Wrong"), manifest_row("Absent")]).to_string(),
        ..Default::default()
    };
    let error = compile_and_attach_skyrim_minimal_quests(
        &native,
        &ctx(temp.path(), "skyrimse"),
        &compiler(temp.path(), &sink),
        OPTIONS,
        &sink,
    )
    .unwrap_err()
    .message();
    assert!(error.starts_with("invalid required Skyrim minimal quest PSC manifest: Absent: missing current-run source"), "{error}");
    assert!(error.contains("Wrong: ScriptName 'Other' does not match manifest class_name 'Wrong'"), "{error}");
    assert!(sink.events().iter().any(|e| e["level"] == "ERROR"
        && e["message"].as_str().is_some_and(|m| m.starts_with("[Skyrim Quest Runtime Scripts] invalid PSC manifest:"))));
    assert_eq!(native.called(), ["manifest"]);
}

#[test]
fn disabled_script_conversion_fails_required_classes_and_writes_the_report() {
    let temp = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    let stale = temp.path().join("data/Scripts/Quest1.pex");
    fs::create_dir_all(stale.parent().unwrap()).unwrap();
    fs::write(&stale, b"stale").unwrap();
    write_psc(temp.path(), "Quest1", "Scriptname Quest1 extends Quest\n");
    let native = FakeNative { manifest: json!([manifest_row("Quest1")]).to_string(), ..Default::default() };
    let options = QuestCompileOptions { convert_scripts: false, ..OPTIONS };

    let error = compile_and_attach_skyrim_minimal_quests(
        &native,
        &ctx(temp.path(), "skyrimse"),
        &compiler(temp.path(), &sink),
        options,
        &sink,
    )
    .unwrap_err()
    .message();
    assert_eq!(error, "required Skyrim minimal quest PSC compilation failed: Quest1: compile_disabled");
    assert!(!stale.exists(), "stale PEX is removed before compiling");

    let report: Value = serde_json::from_str(
        &fs::read_to_string(temp.path().join("skyrim_quest_script_compile_manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(report["source"], "skyrim_minimal_quest_runtime");
    assert_eq!(report["strict_quest_slice"], true);
    assert_eq!(report["psc_files_written"], 1);
    assert_eq!(report["results"][0]["status"], "compile_disabled");
    assert_eq!(report["results"][0]["pex_path"], Value::Null);
    assert!(sink.events().iter().any(|e| e["level"] == "WARN"
        && e["message"].as_str().is_some_and(|m| m.contains("classes=1 compiled=0 failed=1"))));
    assert!(!native.called().contains(&"reconcile_evidence".to_owned()));
}

#[test]
fn compiled_quest_scripts_attach_with_hashed_evidence() {
    let Ok(Some(_)) = papyrus_core::corpus::bundled_corpus_root("fo4") else {
        eprintln!("skipped: the bundled fo4 Papyrus corpus (native Papyrus toolchain) is unavailable");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    write_psc(temp.path(), "QuestOk", "Scriptname QuestOk extends Form\n");
    let native = FakeNative { manifest: json!([manifest_row("QuestOk")]).to_string(), ..Default::default() };

    let attached = compile_and_attach_skyrim_minimal_quests(
        &native,
        &ctx(temp.path(), "skyrimse"),
        &compiler(temp.path(), &sink),
        OPTIONS,
        &sink,
    )
    .unwrap();
    assert_eq!(attached, 1);
    let pex = temp.path().join("data/Scripts/QuestOk.pex");
    let evidence = native.evidence.lock().unwrap().clone();
    assert_eq!(evidence.len(), 1);
    assert_eq!(evidence[0].manifest_id, "m-QuestOk");
    assert_eq!(evidence[0].relative_pex_path, "data/Scripts/QuestOk.pex");
    assert_eq!(evidence[0].pex_blake3, blake3::hash(&fs::read(&pex).unwrap()).to_hex().to_string());
    assert_eq!(canonical(&evidence[0].pex_artifact_path), canonical(&pex));
    assert!(evidence[0].compile_run_id.starts_with("skyrim-quest-") && evidence[0].compiled_success);
    assert!(sink.events().iter().any(|e| e["message"]
        == "[Skyrim Quest Runtime] compiled and attached 1 evidence-gated quest VMAD payload(s)"));
}

#[test]
fn exe_batch_stages_only_the_manifest_sources_and_cleans_up() {
    let temp = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    let data = temp.path().join("Fallout 4/Data");
    fs::create_dir_all(&data).unwrap();
    write_psc(temp.path(), "Quest1", "Scriptname Quest1 extends Quest\n");
    write_psc(temp.path(), "Sibling", "Scriptname Sibling extends Quest\n");
    let native = FakeNative { manifest: json!([manifest_row("Quest1")]).to_string(), ..Default::default() };
    let options = QuestCompileOptions { selector: PapyrusCompiler::ExeBatch, target_data_dir: Some(&data), ..OPTIONS };

    let error = compile_and_attach_skyrim_minimal_quests(
        &native,
        &ctx(temp.path(), "skyrimse"),
        &compiler(temp.path(), &sink),
        options,
        &sink,
    )
    .unwrap_err()
    .message();
    assert!(error.starts_with("required Skyrim minimal quest PSC compilation failed: Quest1: compiler_unavailable"), "{error}");
    assert!(sink.events().iter().any(|e| e["message"] == "[Scripts] batch-compiling 1 script(s) in one process"));
    let leftovers: Vec<_> = fs::read_dir(temp.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("fnv-psc-manifest-"))
        .collect();
    assert!(leftovers.is_empty(), "staging dir must be removed");
    assert!(!temp.path().join("data/Scripts/Sibling.pex").exists());
}

const SKYRIM_QUEST_SCRIPT: &str = r#"Scriptname MQ101QuestScript extends Quest Conditional
Actor Property Player Auto
Event OnUpdate()
    Game.DisablePlayerControls()
    Player.SetAV("Health", 50)
    if Player.GetActorValue("Health") > 10
        Player.AddShout(None)
    endif
    Game.IncrementSkill("OneHanded")
    Game.IncrementSkillBy("Sneak", 3)
    Game.AddPerkPoints(1)
    Player.ModAV("Enchanting", 1.0)
    UnregisterForUpdate()
EndEvent
Function Begin()
    RegisterForSingleUpdate(2.0)
    Self.RegisterForUpdate(5.0)
    RegisterForUpdateGameTime(1.0)
    Debug.SendAnimationEvent(Player, "IdleStop")
EndFunction
State Busy
    Event OnBeginState()
    EndEvent
EndState
"#;

const SKYRIM_FRAGMENT: &str = r#"Scriptname QF_MQ101_0003372B extends Quest Hidden
MQ101QuestScript Property kmyQuest Auto
Function Fragment_0()
    kmyQuest.Begin()
    ((Self as Quest) as MQ101QuestScript).Begin()
EndFunction
"#;

const SKYRIM_TRAP: &str = r#"Scriptname TrapHitTest extends ObjectReference
Event OnHit(ObjectReference akAggressor, Form akSource, Projectile akProjectile, bool abPowerAttack, bool abSneakAttack, bool abBashAttack, bool abHitBlocked)
    akAggressor.Disable()
EndEvent
Event OnGainLOS(Actor akViewer, ObjectReference akTarget)
    akViewer.EvaluatePackage()
    RegisterForLOS(akViewer, Self)
EndEvent
Event OnItemAdded(Form akBaseItem, int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
    RegisterForUpdate(3.0)
EndEvent
Auto State Armed
    Event OnHit(ObjectReference akAggressor, Form akSource, Projectile akProjectile, bool abPowerAttack, bool abSneakAttack, bool abBashAttack, bool abHitBlocked)
        GoToState("Done")
    EndEvent
EndState
State Done
EndState
"#;

const SKYRIM_TRAP_CHILD: &str = r#"Scriptname TrapHitTestChild extends TrapHitTest
Event OnInit()
    RegisterForUpdate(1.0)
    RegisterForSleep()
EndEvent
Event OnUpdate()
    UnregisterForUpdate()
EndEvent
Event OnSleepStop(bool abInterrupted)
EndEvent
"#;

const SKYRIM_EFFECT: &str = r#"Scriptname B21TestShieldEffect extends ActiveMagicEffect
Event OnHit(ObjectReference akAggressor, Form akSource, Projectile akProjectile, bool abPowerAttack, bool abSneakAttack, bool abBashAttack, bool abHitBlocked)
    Dispel()
EndEvent
Event OnMagicEffectApply(ObjectReference akCaster, MagicEffect akEffect)
EndEvent
"#;

#[test]
fn skyrim_scripts_port_to_fo4_papyrus_that_the_native_compiler_accepts() {
    use bacup_driver::assets::skyrim_script_port::{COMPAT_SCRIPT, Lineage, compat_source, port_source};
    use std::collections::HashMap;
    let sources = [SKYRIM_QUEST_SCRIPT, SKYRIM_FRAGMENT, SKYRIM_TRAP, SKYRIM_TRAP_CHILD, SKYRIM_EFFECT];
    let parents = Lineage::from_sources(sources);
    assert!(port_source("Scriptname Apparatus extends Form Hidden\n", &parents).unwrap().is_none());
    assert!(port_source("Scriptname Static Extends Form", &parents).unwrap().is_none());
    let dir = tempfile::tempdir().unwrap();
    let mut names = vec![COMPAT_SCRIPT.to_owned()];
    let mut texts = HashMap::new();
    fs::write(dir.path().join(format!("{COMPAT_SCRIPT}.psc")), compat_source()).unwrap();
    // The Northern Fables progression global, as its mod declares it.
    fs::write(dir.path().join("B21_NF_Progression.psc"), "Scriptname B21_NF_Progression Native Hidden
Function AddPerkPoints(int aiCount) native global
").unwrap();
    let compat = compat_source();
    assert!(compat.contains("asName == \"OneHanded\"
		Return Game.GetFormFromFile(0x000376, \"Fallout4.esm\")"), "{compat}");
    assert!(compat.contains("asName == \"Enchanting\"
		Return Game.GetFormFromFile(0x000387, \"Fallout4.esm\")"), "{compat}");
    assert!(!compat.contains("IncrementSkill"), "{compat}");
    for source in sources {
        let (name, text) = port_source(source, &parents).unwrap().unwrap();
        fs::write(dir.path().join(format!("{name}.psc")), &text).unwrap();
        texts.insert(name.clone(), text);
        names.push(name);
    }
    assert_eq!(names[1..], ["B21_SkyrimSE_MQ101QuestScript", "QF_MQ101_0003372B", "TrapHitTest", "TrapHitTestChild", "B21TestShieldEffect"]);
    let count = |name: &str, needle: &str| texts[name].matches(needle).count();
    // Update and LOS registrations are Fusion:Skyrim's (per form, like Skyrim's); every converted update or
    // LOS event re-arms a repeating one, and hit registrations are re-armed after each event.
    let quest = &texts["B21_SkyrimSE_MQ101QuestScript"];
    for call in [
        "Fusion:Skyrim.RegisterForSingleUpdate(Self, 2.0)",
        "Fusion:Skyrim.RegisterForUpdate(Self, 5.0)",
        "Fusion:Skyrim.RegisterForUpdateGameTime(Self, 1.0)",
        "Fusion:Skyrim.UnregisterForUpdate(Self)",
    ] {
        assert!(quest.contains(call), "missing {call}:\n{quest}");
    }
    assert!(!quest.contains("StartTimer"), "{quest}");
    assert_eq!(count("B21_SkyrimSE_MQ101QuestScript", "Fusion:Skyrim.RearmUpdate(Self, aiTimerID)"), 1, "{quest}");
    assert_eq!(count("B21_SkyrimSE_MQ101QuestScript", "Fusion:Skyrim.IncrementSkill("), 2, "{quest}");
    assert_eq!(count("B21_SkyrimSE_MQ101QuestScript", "B21_NF_Progression.AddPerkPoints("), 1);
    assert_eq!(count("TrapHitTest", "RegisterForHitEvent("), 3, "{}", texts["TrapHitTest"]);
    assert_eq!(count("TrapHitTest", "AddInventoryEventFilter(None)"), 1);
    assert_eq!(count("TrapHitTest", "Fusion:Skyrim.RegisterForLOS(Self, akViewer, Self)"), 1, "{}", texts["TrapHitTest"]);
    assert_eq!(count("TrapHitTest", "Fusion:Skyrim.RearmLOS(Self, akB21Viewer, akTarget, True)"), 1, "{}", texts["TrapHitTest"]);
    assert_eq!(count("TrapHitTestChild", "Fusion:Skyrim.RearmUpdate(Self, aiTimerID)"), 1, "{}", texts["TrapHitTestChild"]);
    assert_eq!(count("TrapHitTestChild", "RegisterForPlayerSleep()"), 1);
    // The child's OnInit override still runs its parent's registrations.
    assert_eq!(texts["TrapHitTestChild"].to_ascii_lowercase().matches("b21_registerevents_traphittest()").count(), 1, "{}", texts["TrapHitTestChild"]);
    assert_eq!(count("B21TestShieldEffect", "GetTargetActor()"), 2, "{}", texts["B21TestShieldEffect"]);
    let cache = tempfile::tempdir().unwrap();
    let fo4 = papyrus_core::corpus::bundled_corpus_root_in("fo4", cache.path()).unwrap().unwrap();
    let imports = [dir.path().display().to_string(), fusion_papyrus_fixtures(), fo4.display().to_string()];
    for name in &names {
        let path = dir.path().join(format!("{name}.psc"));
        let text = fs::read_to_string(&path).unwrap();
        let result = papyrus_core::compiler::compile_source_with_path(&text, &imports, papyrus_core::profile::Game::Fo4, None, Some(&path.to_string_lossy()));
        assert!(result.ok, "{name}: {:?}\n{text}", result.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>());
    }
}

/// `Fusion/Skyrim.psc` and `Fusion/Geck.psc` as FusionPapyrus ships them.
fn fusion_papyrus_fixtures() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fusion_papyrus").to_owned()
}

/// Vanilla Skyrim calls FO4 lacks or changed, as Skyrim SE's scripts write them (named arguments included).
const SKYRIM_FUNCTIONS: &str = r#"Scriptname B21TestSkyrimFunctions extends Quest
Actor Property PlayerRef Auto
ObjectReference Property Chest Auto
ObjectReference Property Horse Auto
Faction Property Bandits Auto
Faction Property Guards Auto
WordOfPower Property Word1 Auto
Shout Property Shout1 Auto
Topic Property Line Auto
Location Property Town Auto
Keyword Property StoryKeyword Auto

Function Run()
    Game.DisablePlayerControls(abMovement = True, abFighting = True, abCamSwitch = True)
    Game.EnablePlayerControls()
    Game.EnableFastTravel(False)
    Game.TeachWord(Word1)
    Game.UnlockWord(Word1)
    If Game.IsWordUnlocked(Word1)
        PlayerRef.AddShout(Shout1)
        PlayerRef.EquipShout(Shout1)
        PlayerRef.SetVoiceRecoveryTime(0.0)
    EndIf
    Game.IncrementSkill("OneHanded")
    Game.ShakeCamera(afStrength = 0.5)
    Game.ShowLimitedRaceMenu()
    Float sunZ = Game.GetSunPositionZ()
    PlayerRef.SetAV("Variable06", 1.0)
    Float max = PlayerRef.GetAVMax("Health")
    Chest.TetherToHorse(Horse)
    Chest.SetMotionType(Chest.Motion_Keyframed)
    PlayerRef.SetVehicle(Horse)
    Weapon left = PlayerRef.GetEquippedWeapon(True)
    Chest.RemoveAllItems(PlayerRef, abRemoveQuestItems = True)
    Chest.RemoveItem(Line, abSilent = True)
    Bandits.SetReaction(Guards, 1)
    StoryKeyword.SendStoryEvent(akRef1 = PlayerRef)
    PlayerRef.SetDontMove()
    Debug.ToggleCollisions()
    RegisterForSingleLOSLost(PlayerRef, Chest)
EndFunction
"#;

#[test]
fn skyrim_functions_fo4_lacks_port_to_fusion_skyrim_and_compile() {
    use bacup_driver::assets::skyrim_script_port::{COMPAT_SCRIPT, FUSION_SCRIPT, Lineage, compat_source, port_source};
    let lineage = Lineage::from_sources([SKYRIM_FUNCTIONS]);
    let (name, text) = port_source(SKYRIM_FUNCTIONS, &lineage).unwrap().unwrap();
    for call in [
        "Fusion:Skyrim.DisablePlayerControls(abMovement = True",
        "Fusion:Skyrim.TeachWord(Word1)",
        "Fusion:Skyrim.IsWordUnlocked(Word1)",
        "Fusion:Skyrim.AddShout(PlayerRef, Shout1)",
        "Fusion:Skyrim.SetVoiceRecoveryTime(PlayerRef, 0.0)",
        "Fusion:Skyrim.GetSunPositionZ()",
        "Fusion:Skyrim.GetValueMax(PlayerRef, B21_SkyrimCompat.AV(\"Health\"))",
        "Chest.TetherToHorse(Horse)",
        "Fusion:Skyrim.SetMotionType(Chest, Chest.Motion_Keyframed)",
        "Fusion:Skyrim.SetVehicle(PlayerRef, Horse)",
        "Fusion:Skyrim.GetEquippedWeapon(PlayerRef, True)",
        "Fusion:Skyrim.RemoveAllItems(Chest, PlayerRef, abRemoveQuestItems = True)",
        "Fusion:Skyrim.SetReaction(Bandits, Guards, 1)",
        "Fusion:Skyrim.SetDontMove(PlayerRef)",
        "Fusion:Skyrim.ToggleCollisions()",
        "Fusion:Skyrim.IncrementSkill(\"OneHanded\", 1)",
        "Game.ShakeCamera(afStrength = 0.5)",
        "Chest.RemoveItem(Line, abSilent = True)",
        "SendStoryEvent(akRef1 = PlayerRef)",
        "Fusion:Skyrim.RegisterForSingleLOSLost(Self, PlayerRef, Chest)",
    ] {
        assert!(text.contains(call), "missing {call}:\n{text}");
    }
    assert!(!text.contains(&format!("{COMPAT_SCRIPT}.AddShout")), "{text}");
    let compat = compat_source();
    assert!(compat.contains(&format!("Return {FUSION_SCRIPT}.ActorValueByName(asName)")), "{compat}");

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(format!("{COMPAT_SCRIPT}.psc")), &compat).unwrap();
    fs::write(dir.path().join(format!("{name}.psc")), &text).unwrap();
    let cache = tempfile::tempdir().unwrap();
    let fo4 = papyrus_core::corpus::bundled_corpus_root_in("fo4", cache.path()).unwrap().unwrap();
    let imports = [dir.path().display().to_string(), fusion_papyrus_fixtures(), fo4.display().to_string()];
    for script in [name.as_str(), COMPAT_SCRIPT] {
        let path = dir.path().join(format!("{script}.psc"));
        let source = fs::read_to_string(&path).unwrap();
        let result = papyrus_core::compiler::compile_source_with_path(&source, &imports, papyrus_core::profile::Game::Fo4, None, Some(&path.to_string_lossy()));
        assert!(result.ok, "{script}: {:?}\n{source}", result.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>());
    }
    let path = std::path::Path::new(&fusion_papyrus_fixtures()).join("Fusion/Skyrim.psc");
    let library = fs::read_to_string(&path).unwrap();
    let result = papyrus_core::compiler::compile_source_with_path(&library, &imports, papyrus_core::profile::Game::Fo4, None, Some(&path.to_string_lossy()));
    assert!(result.ok, "Fusion:Skyrim: {:?}", result.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>());
}

const SKYRIM_LOST_CONSTRUCTS: &str = r#"Scriptname B21TestLostConstructs extends Actor
Import Game
Actor Property PlayerRef Auto
Quest Property OtherQuest Auto
WordOfPower Property Word1 Auto
Int var

Event OnInit()
    DisablePlayerControls(abMenu = False)
    Float sun = GetSunPositionX()
    AddAchievement(9)
    Game.AddAchievement(62)
    IncrementSkill("Sneak")
    TeachWord(Word1)
    OnUpdate()
    Self.OnUpdateGameTime()
    0; a stray number Skyrim's compiler accepted
    DamageObject(10000000000)
    RegisterForTrackedStatsEvent()
    OtherQuest.RegisterForUpdate(5.0)
    PlayerRef.ForceAV("Health", 50.0)
    Bool guard = PlayerRef.IsInFaction(None)
    Float weight = PlayerRef.GetAV("InventoryWeight")
    Float max = PlayerRef.GetAVMax("Magicka")
    Shout equipped = PlayerRef.GetEquippedShout()
    var = Count(3)
    GoToState("Default")
    StartTimer()
    Travel(1, PlayerRef)
    GlobalVariable debugOn = Game.GetForm(0x0003F7D2) as GlobalVariable
    Form marker = GetForm(0x3B)
EndEvent

Function StartTimer()
EndFunction

Function Travel(Int iDestination = -1, Actor pDriver)
EndFunction

Int Function Count(Int aiLimit)
    Int outer = 0
    While outer < aiLimit
        outer = inner
        Int inner = outer + 1
    EndWhile
    Return outer
EndFunction

Event OnUpdate()
EndEvent

Event OnUpdateGameTime()
EndEvent

Event OnTrackedStatsEvent(String asStatFilter, Int aiStatValue)
EndEvent

Event OnObjectEquipped(Form akBaseObject, ObjectReference akReference)
EndEvent

Auto State Default
EndState
"#;

#[test]
fn constructs_that_lost_skyrim_scripts_port_and_compile() {
    use bacup_driver::assets::skyrim_script_port::{COMPAT_SCRIPT, Lineage, compat_source, fusion_gaps, port_source, write_ported_sources};
    let lineage = Lineage::from_sources([SKYRIM_LOST_CONSTRUCTS]).for_output_plugin("Skyrim.esm");
    let (name, text) = port_source(SKYRIM_LOST_CONSTRUCTS, &lineage).unwrap().unwrap();
    for needle in [
        "Fusion:Skyrim.DisablePlayerControls(abMenu = False)",
        "Fusion:Skyrim.GetSunPositionX()",
        "Fusion:Skyrim.AddAchievement(9)",
        "Fusion:Skyrim.AddAchievement(62)",
        "Fusion:Skyrim.IncrementSkill(\"Sneak\", 1)",
        "Fusion:Skyrim.TeachWord(Word1)",
        "OnTimer(0)",
        "Self.OnTimerGameTime(0)",
        "DamageObject(2147483647)",
        "Fusion:Skyrim.RegisterForTrackedStats(Self)",
        "Fusion:Skyrim.RegisterForUpdate(OtherQuest, 5.0)",
        "B21_SkyrimCompat.ForceAV(PlayerRef, B21_SkyrimCompat.AV(\"Health\"), 50.0)",
        "B21_SkyrimCompat.IsInFaction(PlayerRef, None)",
        "Fusion:Skyrim.GetInventoryWeight(PlayerRef)",
        "Fusion:Skyrim.GetValueMax(PlayerRef, B21_SkyrimCompat.AV(\"Magicka\"))",
        "Fusion:Skyrim.GetEquippedShout(PlayerRef)",
        "B21_var = Count(3)",
        "GoToState(\"B21_Default\")",
        "State B21_Default",
        // FO4's ScriptObject owns StartTimer(Float, Int); a parameter after a defaulted one needs a default.
        "Function B21_StartTimer()",
        "Actor pDriver = None",
        // A Skyrim.esm id is the output plugin's; a hard-coded engine form (XMarker) is FO4's own.
        "Game.GetFormFromFile(260050, \"Skyrim.esm\")",
        "GetForm(59)",
        // An event FO4 sends under another name.
        "Event OnItemEquipped(Form akBaseObject, ObjectReference akReference)",
    ] {
        assert!(text.contains(needle), "missing {needle}:\n{text}");
    }
    assert_eq!(text.matches("B21_StartTimer()").count(), 2, "{text}");
    // The local read above its declaration is declared first; its declaration became an assignment.
    let body = &text[text.find("Function Count").unwrap()..];
    assert!(body.find("Int inner").unwrap() < body.find("outer = inner").unwrap(), "{text}");
    assert!(body.contains("inner = outer + 1") && !body.contains("Int inner = "), "{text}");

    // Runtime actor values are the run's generated AVIFs, found by editor ID; Mass is FO4's own.
    let compat = compat_source();
    for needle in [
        "asName == \"Magicka\"\n\t\tReturn Fusion:Skyrim.ActorValueByName(\"B21_SkyrimMagicka\")",
        "asName == \"SmithingMod\"\n\t\tReturn Fusion:Skyrim.ActorValueByName(\"B21_SkyrimSmithingMod\")",
        "asName == \"SpeechcraftPowerMod\"\n\t\tReturn Fusion:Skyrim.ActorValueByName(\"B21_SkyrimSpeechcraftPowerMod\")",
        "asName == \"VampirePerks\"\n\t\tReturn Fusion:Skyrim.ActorValueByName(\"B21_SkyrimVampirePerks\")",
        "asName == \"Mass\"\n\t\tReturn Game.GetFormFromFile(0x0002E0, \"Fallout4.esm\") as ActorValue",
        "Function ForceAV(ObjectReference akRef, ActorValue akValue, Float afValue) Global",
        "Return akFaction && akActor.IsInFaction(akFaction)",
    ] {
        assert!(compat.contains(needle), "missing {needle}:\n{compat}");
    }
    assert!(!compat.contains("Runtime.esm"), "{compat}");

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(format!("{COMPAT_SCRIPT}.psc")), &compat).unwrap();
    fs::write(dir.path().join(format!("{name}.psc")), &text).unwrap();
    let cache = tempfile::tempdir().unwrap();
    let fo4 = papyrus_core::corpus::bundled_corpus_root_in("fo4", cache.path()).unwrap().unwrap();
    let imports = [dir.path().display().to_string(), fusion_papyrus_fixtures(), fo4.display().to_string()];
    for script in [name.as_str(), COMPAT_SCRIPT] {
        let path = dir.path().join(format!("{script}.psc"));
        let source = fs::read_to_string(&path).unwrap();
        let result = papyrus_core::compiler::compile_source_with_path(&source, &imports, papyrus_core::profile::Game::Fo4, None, Some(&path.to_string_lossy()));
        assert!(result.ok, "{script}: {:?}\n{source}", result.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>());
    }

    // The run's gap count: calls to Fusion:Skyrim stubs (no body, or a constant return) and shortcuts.
    let library = fs::read_to_string(std::path::Path::new(&fusion_papyrus_fixtures()).join("Fusion/Skyrim.psc")).unwrap();
    let gaps = fusion_gaps(&library);
    assert_eq!(gaps.get("setbeastform"), Some(&"stub"), "{gaps:?}");
    assert!(!gaps.contains_key("disableplayercontrols") && !gaps.contains_key("registerforsleep"), "{gaps:?}");
    let sources = tempfile::tempdir().unwrap();
    fs::create_dir_all(sources.path().join("Source/Scripts")).unwrap();
    fs::write(sources.path().join("Source/Scripts/B21TestLostConstructs.psc"), SKYRIM_LOST_CONSTRUCTS).unwrap();
    let out = tempfile::tempdir().unwrap();
    let report = write_ported_sources(&[sources.path().to_path_buf()], out.path(), "Skyrim.esm", &[]).unwrap();
    assert_eq!(report.fusion_calls.get("addachievement"), Some(&(2, 1)), "{:?}", report.fusion_calls);
    assert!(report.unparsed.is_empty(), "{:?}", report.unparsed);
}

#[test]
fn scripts_port_from_pex_when_the_install_has_no_sources() {
    use bacup_driver::assets::skyrim_script_port::write_ported_sources;
    let cache = tempfile::tempdir().unwrap();
    let skyrim = papyrus_core::corpus::bundled_corpus_root_in("skyrimse", cache.path()).unwrap().unwrap();
    let source = "Scriptname B21TestPexOnly extends ObjectReference\nInt Property Count Auto\nEvent OnUpdate()\nCount += 1\nGoToState(\"Done\")\nEndEvent\nState Done\nEndState\n";
    let compiled = papyrus_core::compiler::compile_source(source, &[skyrim.display().to_string()], papyrus_core::profile::Game::SkyrimSe, None);
    assert!(compiled.ok, "{:?}", compiled.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>());
    let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::create_dir_all(root.path().join("Scripts/Source")).unwrap();
    fs::write(root.path().join("Scripts/b21testpexonly.pex"), compiled.pex_bytes.unwrap()).unwrap();
    let port = || {
        let report = write_ported_sources(&[root.path().to_path_buf()], out.path(), "Skyrim.esm", &[]).unwrap();
        assert!(report.unparsed.is_empty() && report.ported.iter().any(|n| n.eq_ignore_ascii_case("B21TestPexOnly")), "{report:?}");
        fs::read_to_string(out.path().join("B21TestPexOnly.psc")).unwrap()
    };
    let text = port();
    assert!(text.contains("Event OnTimer(Int aiTimerID)") && !text.contains("Function GotoState") && !text.contains("Function GetState"), "{text}");
    // A source wins over its compiled script.
    fs::write(root.path().join("Scripts/Source/B21TestPexOnly.psc"), source.replace("Count += 1", "Count += 77")).unwrap();
    assert!(port().contains("77"));
}

#[test]
fn empty_fragment_scripts_port_and_empty_form_types_stay_fo4s() {
    use bacup_driver::assets::skyrim_script_port::{Lineage, port_source};
    let port = |source: &str| port_source(source, &Lineage::default()).unwrap();
    for (name, parent) in [("SF_MQ101KeepScene4A_000B9670", "Scene"), ("PF_MQ101Prisoner01TravelMarke_000D7655", "Package"), ("TIF__00012345", "TopicInfo"), ("QF_Test_00012345", "Quest")] {
        let source = format!(";BEGIN FRAGMENT CODE\n;NEXT FRAGMENT INDEX 1\nScriptname {name} Extends {parent} Hidden\n\n;END FRAGMENT CODE\n");
        let (ported, text) = port(&source).unwrap_or_else(|| panic!("{name} dropped as an engine script"));
        assert!(ported == name && text.to_lowercase().contains(&format!("extends {}", parent.to_lowercase())), "{text}");
    }
    for engine in ["Door Extends Form Hidden", "Static Extends Form", "Flora Extends Activator Hidden", "Key Extends MiscObject Hidden", "LocationRefType Extends Keyword Hidden"] {
        assert!(port(&format!("Scriptname {engine}\n")).is_none(), "{engine}");
    }
}

#[test]
fn a_used_lever_moves() {
    use bacup_driver::assets::skyrim_script_port::{Lineage, port_source};
    let (_, text) = port_source("Scriptname TrapLever extends TrapTriggerBase\n", &Lineage::default()).unwrap().unwrap();
    let at = |code: &str| text.to_lowercase().find(code).unwrap_or_else(|| panic!("{code}: {text}"));
    assert!(at("event onactivate(") < at("playanimation(\"pull\")") && at("playanimation(\"leverpushstart\")") < at("parent.onactivate("), "{text}");
}

const SKYRIM_RACE_TESTS: &str = r#"Scriptname B21TestRaceTests extends Quest
Race Property NordRace Auto
Race Property Altmer Auto
Race Property FalmerRace Auto
Race Property WerewolfBeastRace Auto
Int Property Result Auto

Function AddRaceSpells()
    Actor player = Game.GetPlayer()
    Race playerRace = player.GetActorBase().GetRace()
    If playerRace == NordRace
        Result = 1
    ElseIf playerRace == FalmerRace
        Result = 2
    EndIf
EndFunction

Function Harvest(Actor elf, ActorBase kind, B21TestRaceTests other)
    If (elf.GetRace() == other.Altmer) || other.NordRace != elf.GetRace()
        Result = 3
    ElseIf kind.GetRace() == NordRace
        Result = 4
    ElseIf elf.GetRace() == WerewolfBeastRace
        Result = 5
    EndIf
    ActorBase leveled = elf.GetLeveledActorBase()
    If leveled.GetRace() == Altmer
        Result = 7
    EndIf
    Race twice = elf.GetRace()
    twice = kind.GetRace()
    If twice == NordRace
        Result = 6
    EndIf
EndFunction
"#;

const SKYRIM_RACE_CHANGER: &str = r#"Scriptname B21TestRaceChanger extends Actor
Race Property NordRace Auto
Event OnInit()
    If GetRace() == NordRace
        SetRace(NordRace)
    EndIf
EndEvent
"#;

#[test]
fn skyrim_race_tests_in_scripts_ask_for_the_races_marker() {
    use bacup_driver::assets::skyrim_script_port::{COMPAT_SCRIPT, Lineage, compat_source, port_source};
    let lineage = Lineage::from_sources([SKYRIM_RACE_TESTS, SKYRIM_RACE_CHANGER]).for_output_plugin("Skyrim.esm");
    let (_, unmarked) = port_source(SKYRIM_RACE_TESTS, &lineage).unwrap().unwrap();
    assert!(!unmarked.contains("IsRace"), "{unmarked}");
    let lineage = lineage.with_race_markers(&[("NordRace".into(), 0xFFFF01), ("HighElfRace".into(), 0xFFFF02)]);
    let (name, text) = port_source(SKYRIM_RACE_TESTS, &lineage).unwrap().unwrap();
    for needle in [
        "B21_SkyrimCompat.IsRace(player, NordRace, 16776961, \"Skyrim.esm\")",
        "B21_SkyrimCompat.IsRace(elf, other.Altmer, 16776962, \"Skyrim.esm\")",
        "!B21_SkyrimCompat.IsRace(elf, other.NordRace, 16776961, \"Skyrim.esm\")",
        "B21_SkyrimCompat.IsRace(elf, Altmer, 16776962, \"Skyrim.esm\")",
        "playerRace == FalmerRace",
        "kind.GetRace() == NordRace",
        "elf.GetRace() == WerewolfBeastRace",
        "twice == NordRace",
    ] {
        assert!(text.contains(needle), "missing {needle}:\n{text}");
    }
    let (_, changer) = port_source(SKYRIM_RACE_CHANGER, &lineage).unwrap().unwrap();
    assert!(!changer.contains("IsRace"), "{changer}");

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(format!("{COMPAT_SCRIPT}.psc")), compat_source()).unwrap();
    fs::write(dir.path().join(format!("{name}.psc")), &text).unwrap();
    let cache = tempfile::tempdir().unwrap();
    let fo4 = papyrus_core::corpus::bundled_corpus_root_in("fo4", cache.path()).unwrap().unwrap();
    let imports = [dir.path().display().to_string(), fusion_papyrus_fixtures(), fo4.display().to_string()];
    for script in [name.as_str(), COMPAT_SCRIPT] {
        let path = dir.path().join(format!("{script}.psc"));
        let source = fs::read_to_string(&path).unwrap();
        let result = papyrus_core::compiler::compile_source_with_path(&source, &imports, papyrus_core::profile::Game::Fo4, None, Some(&path.to_string_lossy()));
        assert!(result.ok, "{script}: {:?}\n{source}", result.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>());
    }
}

const SKSE_SCRIPT_SOURCE: &str = r#"Scriptname B21TestSkseCalls extends Quest
Import StringUtil
LeveledItem Property Loot Auto
Actor Property PlayerRef Auto

Event OnInit()
    RegisterForModEvent("B21_Ready", "OnB21Ready")
    String[] parts = StringUtil.Split("a,b;c", ",;")
    Int at = Find("haystack", "st")
    Int size = GetLength(parts[0])
    Int handle = ModEvent.Create("B21_Ready")
    ModEvent.PushInt(handle, Game.GetModCount())
    ModEvent.PushString(handle, Game.GetModName(0))
    ModEvent.Send(handle)
    Int red = ColorComponent.GetRed(0xFF8000)
    Int entries = Loot.GetNumForms()
    String who = PlayerRef.GetName()
    Alias first = GetAliasByName("Hero")
    SendModEvent("B21_Done", who, entries as Float)
EndEvent

Event OnB21Ready(String eventName, String strArg, Float numArg, Form sender)
    Debug.Trace(eventName + strArg)
EndEvent
"#;

/// SKSE calls Fusion:SKSE writes over F4SE (UI, menu events): ported, checked by text (the test corpus has no F4SE).
const SKSE_F4SE_SOURCE: &str = r#"Scriptname B21TestSkseMenus extends Quest

Event OnInit()
    RegisterForMenu("HUDMenu")
    UI.InvokeString("HUDMenu", "_root.Show", "hello")
EndEvent

State Waiting
    Event OnMenuOpen(String menuName)
        Debug.Trace(menuName)
    EndEvent
EndState

Event OnMenuClose(String menuName)
EndEvent
"#;

#[test]
fn skse_calls_port_to_fusion_skse_and_compile() {
    use bacup_driver::assets::skyrim_script_port::{Lineage, port_source};
    let lineage = Lineage::from_sources([SKSE_SCRIPT_SOURCE, SKSE_F4SE_SOURCE]);
    let (name, text) = port_source(SKSE_SCRIPT_SOURCE, &lineage).unwrap().unwrap();
    for call in [
        "Fusion:SKSE.RegisterForModEvent(Self, \"B21_Ready\", \"OnB21Ready\")",
        "Fusion:SKSE.Split(\"a,b;c\", \",;\")",
        "Fusion:SKSE.Find(\"haystack\", \"st\")",
        "Fusion:SKSE.GetLength(parts[0])",
        "Fusion:SKSE.Create(\"B21_Ready\")",
        "Fusion:SKSE.PushInt(handle, Fusion:SKSE.GetModCount())",
        "Fusion:SKSE.PushString(handle, Fusion:SKSE.GetModName(0))",
        "Fusion:SKSE.Send(handle)",
        "Fusion:SKSE.GetRed(",
        "Fusion:SKSE.GetNumForms(Loot)",
        "Fusion:SKSE.GetName(PlayerRef)",
        "Fusion:SKSE.GetAliasByName(Self, \"Hero\")",
        "Fusion:SKSE.SendModEvent(Self, \"B21_Done\", who, entries as Float)",
        "Function OnB21Ready(String eventName, String strArg, Float numArg, Form sender)",
    ] {
        assert!(text.contains(call), "missing {call}:\n{text}");
    }
    assert!(!text.contains("Event OnB21Ready"), "{text}");

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(format!("{name}.psc")), &text).unwrap();
    let cache = tempfile::tempdir().unwrap();
    let fo4 = papyrus_core::corpus::bundled_corpus_root_in("fo4", cache.path()).unwrap().unwrap();
    let imports = [dir.path().display().to_string(), fusion_papyrus_fixtures(), fo4.display().to_string()];
    let path = dir.path().join(format!("{name}.psc"));
    let result = papyrus_core::compiler::compile_source_with_path(&text, &imports, papyrus_core::profile::Game::Fo4, None, Some(&path.to_string_lossy()));
    assert!(result.ok, "{name}: {:?}\n{text}", result.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>());

    // F4SE-based functions are glue in the script itself; menu events run from F4SE's OnMenuOpenCloseEvent.
    let (_, menus) = port_source(SKSE_F4SE_SOURCE, &lineage).unwrap().unwrap();
    for needle in [
        "SKSE_RegisterForMenu(Self, \"HUDMenu\")",
        "Function SKSE_RegisterForMenu(ScriptObject akSelf, String menuName) Global",
        "akSelf.RegisterForMenuOpenCloseEvent(menuName)",
        "SKSE_InvokeString(\"HUDMenu\", \"_root.Show\", \"hello\")",
        "Function SKSE_InvokeString(String menuName, String target, String arg) Global",
        "Event OnMenuOpenCloseEvent(String asMenuName, Bool abOpening)",
        "OnMenuOpen(asMenuName)",
        "OnMenuClose(asMenuName)",
        "Function OnMenuClose(String menuName)",
    ] {
        assert!(menus.contains(needle), "missing {needle}:\n{menus}");
    }
    assert_eq!(menus.matches("Function OnMenuOpen(String menuName)").count(), 2, "{menus}");
    assert!(!menus.contains("Event OnMenuOpen(") && !menus.contains("Event OnMenuClose("), "{menus}");
}

/// SKSE member names several types declare, called on objects whose type the script states.
const SKSE_TYPED_SOURCE: &str = r#"Scriptname B21TestSkseTyped extends Quest
Weapon Property Sword Auto
Book Property Tome Auto
ActorBase Property Base Auto
ObjectReference Property Marker Auto
Alias[] Property Heroes Auto

Event OnInit()
    String weaponSkill = Sword.GetSkill()
    Int bookSkill = Tome.GetSkill()
    Float baseHeight = Base.GetHeight()
    Float refHeight = Marker.GetHeight()
    Int heroId = Heroes[0].GetID()
    Form item = Sword
    String icon = (item as Armor).GetIconPath(True)
    String path = item.GetIconPath()
    String questId = GetID()
EndEvent
"#;

#[test]
fn skse_members_resolve_by_object_type() {
    use bacup_driver::assets::skyrim_script_port::{Lineage, port_source};
    let lineage = Lineage::from_sources([SKSE_TYPED_SOURCE]);
    let (name, text) = port_source(SKSE_TYPED_SOURCE, &lineage).unwrap().unwrap();
    for needle in [
        // GetSkill: Weapon's and Book's; GetHeight: ActorBase's, ObjectReference's stays Fallout 4's.
        "Fusion:SKSEMissing.GetSkill(Sword)",
        "Fusion:SKSEMissing.Book_GetSkill(Tome)",
        "Fusion:SKSEMissing.GetHeight(Base)",
        "Marker.GetHeight()",
        // GetID: Alias's on an alias, Quest's (glue over F4SE) on Self, a Quest.
        "Fusion:SKSE.GetID(Heroes[0])",
        "SKSE_Quest_GetID(Self)",
        "String Function SKSE_Quest_GetID(Quest akSelf) Global",
        // GetIconPath: Armor's; on a Form it is F4SE's.
        "Fusion:SKSEMissing.GetIconPath(item as Armor, True)",
        "item.GetIconPath()",
    ] {
        assert!(text.contains(needle), "missing {needle}:\n{text}");
    }
    assert!(!text.contains("b21_receiver"), "{text}");

    // Without the calls that need F4SE (the test corpus has none), the rest compiles against Fusion:SKSE.
    let source = SKSE_TYPED_SOURCE.replace("    String path = item.GetIconPath()\n", "").replace("    String questId = GetID()\n", "");
    let (_, compiled) = port_source(&source, &lineage).unwrap().unwrap();
    let compiled = compiled.as_str();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(format!("{name}.psc"));
    fs::write(&path, compiled).unwrap();
    let cache = tempfile::tempdir().unwrap();
    let fo4 = papyrus_core::corpus::bundled_corpus_root_in("fo4", cache.path()).unwrap().unwrap();
    let imports = [dir.path().display().to_string(), fusion_papyrus_fixtures(), fo4.display().to_string()];
    let result = papyrus_core::compiler::compile_source_with_path(compiled, &imports, papyrus_core::profile::Game::Fo4, None, Some(&path.to_string_lossy()));
    assert!(result.ok, "{name}: {:?}\n{compiled}", result.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>());
}

#[test]
fn events_fo4_never_sends_do_not_stop_a_trap_script_from_loading() {
    use bacup_driver::assets::skyrim_script_port::{Lineage, port_source};
    let hit = "ObjectReference akTarget, Float afXVel, Float afYVel, Float afZVel, Float afXPos, Float afYPos, Float afZPos, Int aeMaterial, Bool abInitialHit, Int aeMotionType";
    let source = format!(
        "Scriptname B21TestTrap extends ObjectReference
Int Count
State DoNothing
    Event OnTriggerEnter(ObjectReference akRef)
        Count = 1
    EndEvent
    Event OnTrigger(ObjectReference akRef)
    EndEvent
EndState
State Gas
    Event OnTrigger(ObjectReference akRef)
        Count = 2
    EndEvent
EndState
State CanHit
    Event OnTrapHit({hit})
        Count = 3
    EndEvent
    Event OnTrapHitStart({hit})
        Count = 4
    EndEvent
EndState
State CannotHit
    Event OnTrapHit({hit})
    EndEvent
EndState
State Waiting
    Function OnUpdate()
        Count = 5
    EndFunction
EndState
"
    );
    let (_, text) = port_source(&source, &Lineage::default()).unwrap().unwrap();
    let lower = text.to_lowercase();
    let events = |name: &str| lower.matches(&format!("event {name}(")).count();
    assert_eq!((events("ontrigger"), events("ontraphit")), (0, 0), "{text}");
    assert_eq!((events("ontriggerenter"), events("ontraphitstart")), (2, 1), "{text}");
    assert_eq!((events("ontimer"), lower.matches("onupdate").count()), (2, 0), "{text}");
    assert!(lower.contains("count = 5") && lower.contains("count = 2") && lower.contains("count = 4") && !lower.contains("count = 3"), "{text}");
    let blade = format!("Scriptname B21TestBlade extends ObjectReference\nState CanHit\n    Event OnTrapHit({hit})\n        Delete()\n    EndEvent\nEndState\n");
    let (_, text) = port_source(&blade, &Lineage::default()).unwrap().unwrap();
    let lower = text.to_lowercase();
    assert!(lower.find("event ontriggerenter(").unwrap() < lower.find("ontraphitstart(akactionref").unwrap(), "{text}");
}
