use super::*;
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use std::collections::BTreeSet;

#[test]
fn converted_trap_bindings_require_only_the_bounded_source_family() {
    let interner = StringInterner::new();
    let mut record = Record::new(
        SigCode(*b"ACTI"),
        FormKey {
            plugin: interner.intern("Converted.esm"),
            local: 1,
        },
    );
    let mut bytes = vec![6, 0, 2, 0, 2, 0];
    for script in ["TrapBear", "TrapHitBase"] {
        bytes.extend_from_slice(&(script.len() as u16).to_le_bytes());
        bytes.extend_from_slice(script.as_bytes());
        bytes.extend_from_slice(&[0, 0, 0]);
    }
    crate::fixups::quest_script_vmad::add_top_level_object_properties(&mut bytes, &mut |script| {
        Some(if script == "TrapBear" {
            vec![
                ("LightFoot".into(), 0x0105820C),
                ("LightFootTriggerPercent".into(), 0x01067194),
            ]
        } else {
            vec![("TrapDiseaseAtaxia".into(), 0x0110A24A)]
        })
    })
    .unwrap();
    let decode = |bytes: &[u8]| {
        esp_authoring_core::plugin_runtime::authoring::authoring_serialize::compact_vmad_payload_json(bytes, &["Fallout4.esm".into()], "Converted.esm", Some("ACTI")).unwrap()
    };
    let original = decode(&bytes);
    record.fields.push(FieldEntry {
        sig: SubrecordSig(*b"VMAD"),
        value: FieldValue::Bytes(bytes.into()),
    });
    assert!(required_target_scripts(&record).is_err());
    super::super::rewrite_attack_script_bindings(&mut record).unwrap();
    assert_eq!(
        required_target_scripts(&record).unwrap(),
        BTreeSet::from(["trapbear".into(), "traphitbase".into()])
    );
    let FieldValue::Bytes(bytes) = &record.fields[0].value else {
        panic!()
    };
    let converted = decode(bytes);
    for index in 0..2 {
        assert_eq!(
            converted["Scripts"][index]["Properties"],
            original["Scripts"][index]["Properties"]
        );
    }
    validate_properties(&original, &converted, &mut |key| Ok(key.to_string())).unwrap();
    let mut broken = converted.clone();
    broken["Scripts"][0]["Properties"][0]["Value"] = serde_json::Value::Null;
    assert!(validate_properties(&original, &broken, &mut |key| Ok(key.to_string())).is_err());
    assert!(validate_properties(&original, &converted, &mut |_| Err(
        "dependency not emitted".into()
    ))
    .is_err());
    assert!(source_parent("dunKarthspirePlatePuzzleSCRIPT").is_none());
}

#[test]
fn magic_callbacks_rearm_in_active_and_inactive_states() {
    let mut ast = papyrus_core::parser::parse_script("Scriptname B21_SkyrimTrapTriggerBase extends ObjectReference\nEvent OnCellAttach()\nBlockActivation(True)\nEndEvent\nState Active\nEvent OnMagicEffectApply(ObjectReference caster, MagicEffect effect)\nActivate(Self)\nGotoState(\"Inactive\")\nEndEvent\nEvent OnBeginState()\nEndEvent\nEndState\nAuto State Inactive\nEndState\n").ast.unwrap();
    adapt(&mut ast).unwrap();
    let event = &ast.states[0].events[0];
    assert_eq!(event.params.len(), 3);
    assert_eq!(event.params[1].name, "caster");
    assert_eq!(event.params[2].name, "effect");
    assert_eq!(ast.states[0].events[1].params[0].ty, "String");
    let output = papyrus_core::emitter::emit_script(&ast);
    assert_eq!(
        output.matches("RegisterForMagicEffectApplyEvent").count(),
        4
    );
    assert!(output.contains("GotoState(\"Inactive\")"));
    assert!(output.contains("BlockActivation(True)"));
}
