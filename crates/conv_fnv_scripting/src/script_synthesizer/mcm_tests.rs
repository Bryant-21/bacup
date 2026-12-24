//! An MCM script: the menu becomes an FO4 MCM config and the change branch an `OnMCMSettingChange` event.
use super::*;
use serde_json::json;

#[test]
fn mcm_script_lowers_to_the_fo4_mcm_event_and_files() {
    let key = "000100:FalloutNV.esm";
    let record = json!({
        "eid": "SynthMcmScript",
        "fields": [{"SCHR": {"type": 1}}, {"SCTX": crate::mcm::tests::FIXTURE}, {"SCRO": key}],
        "__source_form_symbols": {"synthblursetting": {"form_key": key, "signature": "GLOB"}},
        "__mapped_form_keys": {key: key},
    });
    let translated = translate_scpt_record(&record, "B21", "000800:FalloutNV.esm").unwrap();
    let psc = &translated.psc_text;
    assert!(psc.contains("Event OnMCMSettingChange(String asModName, String asId)"), "{psc}");
    assert!(psc.contains("If (asId == \"bOpt2:Main\")") && psc.contains("Utility.CallGlobalFunction(\"MCM\", \"GetModSettingBool\", B21McmArgs)"), "{psc}");
    assert!(psc.contains("RegisterForExternalEvent(\"OnMCMSettingChange|B21_Synth\", \"OnMCMSettingChange\")"), "{psc}");
    assert!(!psc.contains("OnMenuOpenCloseEvent") && !psc.contains("ListAddForm"), "{psc}");
    let dir = std::env::temp_dir().join("b21_mcm_translate_test");
    let _ = std::fs::remove_dir_all(&dir);
    crate::mcm::write_files(&dir, psc).unwrap();
    assert!(dir.join("MCM/Config/B21_Synth/config.json").is_file());
}

fn synth_mcm_record(defaults: serde_json::Value) -> Value {
    let forms = [("SynthBlurSetting", "GLOB"), ("SynthStormSetting", "GLOB"), ("SynthHarborMute", "GLOB"), ("SynthRetiredSetting", "GLOB"), ("SynthCrowds", "QUST"), ("SynthApplyBlurFUNCTION", "SCPT")];
    let mut fields = vec![json!({"SCHR": {"type": 1}}), json!({"SCTX": include_str!("fixtures/SynthMcmScript.geck")})];
    let (mut symbols, mut mapped) = (serde_json::Map::new(), serde_json::Map::new());
    for (index, (name, signature)) in forms.iter().enumerate() {
        let key = format!("{:06X}:Synth.esm", 0x200 + index);
        fields.push(json!({"SCRO": key}));
        let mut symbol = json!({"form_key": key, "signature": signature});
        // SynthApplyBlurFUNCTION is `Begin Function {iState}` with `int iState`.
        if *signature == "SCPT" {
            symbol[UDF_INT_PARAMS_KEY] = json!([true]);
        }
        symbols.insert(name.to_ascii_lowercase(), symbol);
        mapped.insert(key.clone(), json!(key));
    }
    json!({"eid": "SynthMcmScript", "fields": fields, "__source_form_symbols": symbols, "__mapped_form_keys": mapped, MCM_DEFAULTS_KEY: defaults})
}

#[test]
fn the_frontier_mcm_script_converts_and_compiles() {
    let record = synth_mcm_record(json!({"synthblursetting": 1.0, "synthstormsetting": 1.0}));
    let translated = translate_scpt_record(&record, "B21", "0A66D7:Synth.esm").unwrap();
    let psc = &translated.psc_text;
    let dir = std::env::temp_dir().join("b21_frontier_mcm_test");
    let _ = std::fs::remove_dir_all(&dir);
    crate::mcm::write_files(&dir, psc).unwrap();
    let config: Value = serde_json::from_slice(&source_vfs::read(dir.join("MCM/Config/B21_Synth/config.json")).unwrap()).unwrap();
    let content = config["content"].as_array().unwrap();
    let titles: Vec<&str> = content.iter().map(|control| control["text"].as_str().unwrap()).collect();
    assert_eq!(titles, ["Gameplay | Visuals", "Blur", "Storms", "Extra Crowds", "RETIRED OPTION", "Mute Harbor Music", "Debug Settings", "Debug Mode"]);
    assert!(content[3]["help"].as_str().unwrap().starts_with("Adds extra crowds"));
    let ini = source_vfs::read_to_string(dir.join("MCM/Config/B21_Synth/settings.ini")).unwrap();
    assert!(ini.contains("bOpt2=1") && ini.contains("bOpt3=1") && ini.contains("bOpt4=0"), "{ini}");
    assert!(psc.contains("Event Actor.OnPlayerLoadGame(Actor akSender)") && !psc.contains("GetGameLoaded"), "{psc}");
    assert!(psc.contains("RegisterForRemoteEvent(Game.GetPlayer(), \"OnPlayerLoadGame\")"), "{psc}");
    assert!(psc.contains("B21_S_000205.Call(((SynthBlurSetting.GetValue()) as Int))"), "{psc}");

    let stubs = dir.join("stubs");
    std::fs::create_dir_all(&stubs).unwrap();
    std::fs::write(stubs.join("B21_S_000205.psc"), "ScriptName B21_S_000205
Function Call(Int iState) Global
EndFunction
").unwrap();
    let natives = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
    let corpus = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
    // F4SE ships its ScriptObject additions (RegisterForExternalEvent) as loose headers ahead of the vanilla corpus.
    let object = source_vfs::read_to_string(corpus.join("ScriptObject.psc")).unwrap();
    std::fs::write(stubs.join("ScriptObject.psc"), format!("{object}
Function RegisterForExternalEvent(String eventName, String callbackName) native
")).unwrap();
    let compiled = papyrus_core::compiler::compile_source(psc, &[stubs.to_string_lossy().into_owned(), natives.to_string(), corpus.to_string_lossy().into_owned()], papyrus_core::profile::Game::Fo4, None);
    assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);
}
