use super::*;
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_legacy_model::record::FieldEntry;
use conv_legacy_model::sym::StringInterner;
use papyrus_core::pex::{PexFilePayload, PexFunctionPayload};

#[test]
fn hit_registration_survives_state_handlers_and_fo4_state_entry_arguments() {
    let parsed = papyrus_core::parser::parse_script(
        "Scriptname B21_SkyrimEffectShaderOnHit extends ActiveMagicEffect\nEvent OnEffectStart(Actor target, Actor caster)\nEndEvent\nAuto State Waiting\nEvent OnHit(ObjectReference aggressor, Form source, Projectile projectile, Bool power, Bool sneak, Bool bash, Bool blocked)\nGotoState(\"Done\")\nEndEvent\nEndState\nState Done\nEvent OnBeginState()\nEndEvent\nEndState\n",
    );
    assert!(parsed.errors.is_empty());
    let mut ast = parsed.ast.unwrap();
    ports::adapt(&mut ast, &|_| None).unwrap();
    let hit = &ast.states[0].events[0];
    assert_eq!(hit.params.len(), 9);
    assert_eq!(hit.params[1].name, "aggressor");
    assert_eq!(hit.params[7].name, "blocked");
    assert_eq!(ast.states[1].events[0].params[0].ty, "String");
    let source = papyrus_core::emitter::emit_script(&ast);
    assert_eq!(source.matches("RegisterForHitEvent").count(), 3);
    assert!(source.contains("GotoState(\"Done\")"));
    assert!(ast.events.iter().any(|event| event.name == "OnHit"));
}

#[test]
fn script_actor_values_use_target_master_indexes_and_allocated_magicka() {
    use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions};
    let interner = StringInterner::new();
    let mut mapper = FormKeyMapper::new(
        std::iter::empty(),
        MapperOptions {
            source_plugin_name: "Skyrim.esm".into(),
            output_plugin_name: "Converted.esm".into(),
            target_master_names: vec!["DLCRobot.esm".into(), "Fallout4.esm".into()],
            ..Default::default()
        },
        &interner,
    );
    let magicka = super::super::magic_resources::magic_resource_source_key(
        &FieldValue::String(interner.intern("Magicka")),
        &interner,
    )
    .unwrap();
    mapper.add_mapping(
        magicka,
        FormKey {
            plugin: interner.intern("Converted.esm"),
            local: 0x8000,
        },
    );
    let mut record = Record::new(
        SigCode(*b"MGEF"),
        FormKey {
            plugin: interner.intern("Converted.esm"),
            local: 1,
        },
    );
    let script = "B21_SkyrimWispActor";
    let mut vmad = vec![6, 0, 2, 0, 1, 0];
    vmad.extend_from_slice(&(script.len() as u16).to_le_bytes());
    vmad.extend_from_slice(script.as_bytes());
    vmad.extend_from_slice(&[0, 0, 0]);
    record.fields.push(FieldEntry {
        sig: SubrecordSig(*b"VMAD"),
        value: FieldValue::Bytes(vmad.into()),
    });
    bind_attack_script_actor_values(&mut record, &mapper, &interner).unwrap();
    let FieldValue::Bytes(bytes) = &record.fields[0].value else {
        panic!()
    };
    let decoded = esp_authoring_core::plugin_runtime::authoring::authoring_serialize::compact_vmad_payload_json(bytes, &["DLCRobot.esm".into(), "Fallout4.esm".into()], "Converted.esm", Some("MGEF")).unwrap();
    let properties = decoded["Scripts"][0]["Properties"].as_array().unwrap();
    assert_eq!(properties.len(), 4);
    for (index, plugin, local) in [
        (0, "Fallout4.esm", "0002D4"),
        (1, "Converted.esm", "008000"),
        (2, "Fallout4.esm", "000306"),
        (3, "Fallout4.esm", "000307"),
    ] {
        assert_eq!(
            properties[index]["Value"]["FormID"]["reference"]["plugin"],
            plugin
        );
        assert_eq!(
            properties[index]["Value"]["FormID"]["reference"]["object_id"],
            local
        );
        assert_eq!(properties[index]["Value"]["Alias"], -1);
    }
}

fn headers(root: &Path) -> Vec<String> {
    for (name, source) in [
        ("ScriptObject", "Scriptname ScriptObject Native Hidden"),
        ("Form", "Scriptname Form extends ScriptObject Native Hidden"),
        (
            "ObjectReference",
            "Scriptname ObjectReference extends Form Native Hidden\nFunction PushActorAway(Actor target, Float force) Native\nFloat Function GetDistance(ObjectReference target) Native\nFloat Function GetValue(ActorValue value) Native",
        ),
        (
            "Actor",
            "Scriptname Actor extends ObjectReference Native Hidden\nFloat Function GetAV(String value) Native",
        ),
        (
            "ActiveMagicEffect",
            "Scriptname ActiveMagicEffect extends ScriptObject Native Hidden\nEvent OnEffectStart(Actor target, Actor caster)\nEndEvent\nEvent OnEffectFinish(Actor target, Actor caster)\nEndEvent",
        ),
        (
            "Game",
            "Scriptname Game Native Hidden\nActor Function GetPlayer() Global Native\nForm Function GetFormFromFile(Int id, String file) Global Native",
        ),
        ("ActorValue", "Scriptname ActorValue extends Form Native Hidden"),
        (
            "VisualEffect",
            "Scriptname VisualEffect extends Form Native Hidden\nFunction Play(ObjectReference target, Float time = -1.0, ObjectReference facing = None) Native\nFunction Stop(ObjectReference target) Native",
        ),
        (
            "ImageSpaceModifier",
            "Scriptname ImageSpaceModifier extends Form Native Hidden\nFunction Apply(Float strength = 1.0) Native",
        ),
    ] {
        std::fs::write(root.join(format!("{name}.psc")), source).unwrap();
    }
    vec![root.to_string_lossy().into_owned()]
}

fn skyrim_pex(source: &str, imports: &[String]) -> Vec<u8> {
    let compiled = papyrus_core::compiler::compile_source(source, imports, papyrus_core::profile::Game::SkyrimSe, None);
    assert!(compiled.ok, "{:?}", compiled.diagnostics);
    compiled.pex_bytes.unwrap()
}

fn stage_fixture(source_name: &str, source: &str) -> (tempfile::TempDir, PexFilePayload) {
    let root = tempfile::tempdir().unwrap();
    let imports = headers(root.path());
    let source_dir = root.path().join("source/Scripts");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::write(
        source_dir.join(format!("{source_name}.pex")),
        skyrim_pex(source, &imports),
    )
    .unwrap();
    let (artifacts, failures) = stage_attack_scripts(
        &BTreeSet::from([source_name.to_string()]),
        &root.path().join("source"),
        &root.path().join("staged"),
        &imports,
        None,
        &|name| (name == "DiseaseResist").then(|| (0xFFFFF0, "Skyrim.esm".to_string())),
    )
    .unwrap();
    assert!(failures.is_empty(), "{failures:?}");
    let artifact = &artifacts[source_name];
    assert_eq!(
        artifact.runtime_path,
        format!("Scripts/{}.pex", target_script_name(source_name).unwrap())
    );
    let bytes = source_vfs::read(&artifact.source_path).unwrap();
    let pex = papyrus_core::pex::parse_pex_bytes(&bytes).unwrap();
    assert_eq!(pex.game_id, 2);
    assert_eq!(
        pex.objects[0].parent.to_ascii_lowercase(),
        "activemagiceffect"
    );
    let receipt: serde_json::Value = serde_json::from_slice(
        &source_vfs::read(root.path().join(format!(
            "staged/{}.json",
            target_script_name(source_name).unwrap()
        )))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        receipt["pex_blake3"],
        blake3::hash(&bytes).to_hex().to_string()
    );
    (root, pex)
}

fn event<'a>(pex: &'a PexFilePayload, name: &str) -> &'a PexFunctionPayload {
    pex.objects[0]
        .states
        .iter()
        .flat_map(|state| &state.functions)
        .find(|function| function.name.eq_ignore_ascii_case(name))
        .unwrap()
}

fn calls(function: &PexFunctionPayload, method: &str) -> usize {
    function
        .instructions
        .iter()
        .filter(|instruction| {
            matches!(instruction.opcode, 23 | 24 | 25)
                && instruction.args.iter().any(|argument| {
                    argument
                        .data
                        .as_str()
                        .is_some_and(|value| value.eq_ignore_ascii_case(method))
                })
        })
        .count()
}

#[test]
fn absorb_fx_preserves_distance_fade_facing_effects_and_finish_cleanup() {
    let (_root, pex) = stage_fixture(
        "magicabsorbfxscript",
        include_str!("magicAbsorbFXScript.psc"),
    );
    let start = event(&pex, "OnEffectStart");
    let finish = event(&pex, "OnEffectFinish");
    assert_eq!(calls(start, "Apply"), 3);
    assert_eq!(calls(start, "Play"), 4);
    assert_eq!(calls(start, "GetDistance"), 1);
    assert_eq!(calls(finish, "Stop"), 2);
    for (name, expected) in [("fEffectDurationMax", 40.0), ("fImodFadeDistance", 2048.0)] {
        let property = pex.objects[0]
            .properties
            .iter()
            .find(|property| property.name.eq_ignore_ascii_case(name))
            .unwrap();
        let variable = pex.objects[0]
            .variables
            .iter()
            .find(|variable| variable.name.eq_ignore_ascii_case(&property.auto_var))
            .unwrap();
        assert_eq!(variable.data.data.as_f64(), Some(expected));
    }
    assert!(
        start
            .instructions
            .iter()
            .flat_map(|instruction| &instruction.args)
            .any(|argument| argument.data.as_f64() == Some(0.25))
    );
    assert!(
        start
            .instructions
            .iter()
            .flat_map(|instruction| &instruction.args)
            .any(|argument| argument.data.as_f64() == Some(2.0))
    );
}

#[test]
fn version_4_vmad_bindings_are_read() {
    let interner = StringInterner::new();
    let mut record = Record::new(SigCode(*b"QUST"), FormKey { plugin: interner.intern("Skyrim.esm"), local: 1 });
    let name = "voicepusheffectscript";
    let mut payload = vec![4, 0, 1, 0, 1, 0];
    payload.extend_from_slice(&(name.len() as u16).to_le_bytes());
    payload.extend_from_slice(name.as_bytes());
    payload.extend_from_slice(&[0, 0, 0]);
    record.fields.push(FieldEntry { sig: SubrecordSig(*b"VMAD"), value: FieldValue::Bytes(payload.into()) });
    assert_eq!(required_attack_scripts(&record).unwrap(), BTreeSet::from([name.into()]));
}

#[test]
fn a_modded_script_reads_an_actor_value_its_record_does_not_bind() {
    let (_root, pex) = stage_fixture(
        "voicepusheffectscript",
        "Scriptname VoicePushEffectScript extends ActiveMagicEffect\nEvent OnEffectStart(Actor Target, Actor Caster)\nIf Target.GetAV(\"DiseaseResist\") < 100.0\nCaster.PushActorAway(Target, 1.0)\nEndIf\nEndEvent\n",
    );
    let start = event(&pex, "OnEffectStart");
    assert_eq!((calls(start, "GetFormFromFile"), calls(start, "GetValue"), calls(start, "GetAV")), (1, 1, 0));
    let arguments = || start.instructions.iter().flat_map(|instruction| &instruction.args);
    assert!(arguments().any(|argument| argument.data.as_i64() == Some(0xFFFFF0)));
    assert!(arguments().any(|argument| argument.data.as_str() == Some("Skyrim.esm")));
}

/// A player's compiled script spelled a function without a result `NONE` or `none`, and a mod's own copy may not port at all:
/// the first converts like any other, the second is reported and left out.
#[test]
fn another_spelling_of_none_converts_and_a_script_that_cannot_is_left_out() {
    let root = tempfile::tempdir().unwrap();
    let imports = headers(root.path());
    let scripts = root.path().join("source/Scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let blood = skyrim_pex(
        "Scriptname FXDragonBloodDamageScript extends ActiveMagicEffect\nFunction Init()\nEndFunction\nEvent OnEffectStart(Actor Target, Actor Caster)\nInit()\nEndEvent\n",
        &imports,
    );
    let at = blood.windows(6).position(|bytes| bytes == b"\x04\0None").unwrap() + 2;
    let voice = skyrim_pex(
        "Scriptname VoicePushEffectScript extends ActiveMagicEffect\nEvent OnEffectStart(Actor Target, Actor Caster)\nTarget.GetAV(\"ModdedValue\")\nEndEvent\n",
        &imports,
    );
    std::fs::write(scripts.join("voicepusheffectscript.pex"), voice).unwrap();
    let names = ["fxdragonblooddamagescript", "voicepusheffectscript", "wispactorscript"].map(String::from);
    let staging = root.path().join("staged");
    let mut outputs = BTreeSet::new();
    for spelling in ["None", "NONE", "none"] {
        let mut bytes = blood.clone();
        bytes[at..at + 4].copy_from_slice(spelling.as_bytes());
        std::fs::write(scripts.join("fxdragonblooddamagescript.pex"), bytes).unwrap();
        let (artifacts, failures) =
            stage_attack_scripts(&BTreeSet::from(names.clone()), &root.path().join("source"), &staging, &imports, None, &|_| None).unwrap();
        assert_eq!(artifacts.keys().collect::<Vec<_>>(), [&names[0]], "{spelling}: {failures:?}");
        assert!(failures.len() == 2 && failures[0].contains("ModdedValue") && failures[1].contains("wispactorscript.pex"), "{failures:?}");
        outputs.insert(std::fs::read_to_string(staging.join("Scripts/Source/User/B21_SkyrimDragonBloodDamageFX.psc")).unwrap());
    }
    assert_eq!(outputs.len(), 1);
    publish_attack_scripts(&staging, &root.path().join("mod")).unwrap();
}

#[test]
fn publication_requires_matching_source_and_pex_artifacts() {
    let (root, _) = stage_fixture(
        "voicepusheffectscript",
        "Scriptname VoicePushEffectScript extends ActiveMagicEffect\nInt Property PushForce Auto\nEvent OnEffectStart(Actor Target, Actor Caster)\nCaster.PushActorAway(Target, PushForce as Float)\nEndEvent\n",
    );
    let staging = root.path().join("staged");
    let destination = root.path().join("mod");
    publish_attack_scripts(&staging, &destination).unwrap();
    validate_attack_script_publication(&staging, &destination).unwrap();
    let pex = destination.join("data/Scripts/B21_SkyrimVoicePushEffect.pex");
    std::fs::remove_file(&pex).unwrap();
    assert!(
        validate_attack_script_publication(&staging, &destination)
            .unwrap_err()
            .to_string().contains("required creature attack script")
    );
    std::fs::write(&pex, "stale").unwrap();
    assert!(
        validate_attack_script_publication(&staging, &destination)
            .unwrap_err()
            .to_string().contains("changed")
    );
}

#[test]
fn vmad_source_masters_and_output_mapper_preserve_same_local_identity() {
    use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions};
    use serde_json::json;
    let interner = StringInterner::new();
    let masters = vec!["Skyrim.esm".to_string()];
    let bytes = esp_authoring_core::plugin_runtime::build_vmad_bytes_from_payload(&json!({
        "Version": 5, "Object Format": 2,
        "Scripts": [{"ScriptName": "magicAbsorbFXScript", "Flags": 0, "Properties": [
            {"propertyName": "TargetVFX", "Type": "Object", "Flags": 1, "Value": {"Alias": -1, "FormID": {"reference": {"plugin": "Skyrim.esm", "object_id": "001234"}}}},
            {"propertyName": "CasterVFX", "Type": "Object", "Flags": 1, "Value": {"Alias": -1, "FormID": {"reference": {"plugin": "Dawnguard.esm", "object_id": "001234"}}}}
        ]}]
    }), &masters, "Dawnguard.esm").unwrap();
    let mut record = Record::new(
        SigCode(*b"MGEF"),
        FormKey {
            plugin: interner.intern("Dawnguard.esm"),
            local: 0x2000,
        },
    );
    record.fields.push(FieldEntry {
        sig: SubrecordSig(*b"VMAD"),
        value: FieldValue::Bytes(bytes.into()),
    });
    let refs =
        attack_script_form_references(&record, "Dawnguard.esm", &masters, &interner).unwrap();
    let skyrim = FormKey {
        plugin: interner.intern("Skyrim.esm"),
        local: 0x1234,
    };
    let dawnguard = FormKey {
        plugin: interner.intern("Dawnguard.esm"),
        local: 0x1234,
    };
    assert_eq!(refs.len(), 2);
    assert!(refs.iter().any(|(_, target)| *target == skyrim));
    assert!(refs.iter().any(|(_, target)| *target == dawnguard));
    let mut mapper = FormKeyMapper::new(
        [],
        MapperOptions {
            source_plugin_name: "Dawnguard.esm".to_string(),
            source_master_names: masters,
            output_plugin_name: "Converted.esm".to_string(),
            target_master_names: vec!["Fallout4.esm".to_string()],
            ..Default::default()
        },
        &interner,
    );
    mapper.add_mapping(
        skyrim,
        FormKey {
            plugin: interner.intern("Converted.esm"),
            local: 0x5000,
        },
    );
    mapper.add_mapping(
        dawnguard,
        FormKey {
            plugin: interner.intern("Converted.esm"),
            local: 0x6000,
        },
    );
    rewrite_attack_script_bindings(&mut record).unwrap();
    mapper.rewrite_record(&mut record).unwrap();
    let FieldValue::Bytes(bytes) = &record.fields[0].value else {
        panic!()
    };
    let decoded = esp_authoring_core::plugin_runtime::authoring::authoring_serialize::compact_vmad_payload_json(bytes, &["Fallout4.esm".to_string()], "Converted.esm", Some("MGEF")).unwrap();
    let script = &decoded["Scripts"][0];
    assert_eq!(script["ScriptName"], "B21_SkyrimAbsorbFXEffect");
    for (index, expected) in [(0, "005000"), (1, "006000")] {
        let value = &script["Properties"][index]["Value"];
        assert_eq!(value["Alias"], -1);
        assert_eq!(value["FormID"]["reference"]["plugin"], "Converted.esm");
        assert_eq!(value["FormID"]["reference"]["object_id"], expected);
    }
}
