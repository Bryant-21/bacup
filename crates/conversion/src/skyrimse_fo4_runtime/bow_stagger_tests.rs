use conv_core::error::ConversionError;
use super::*;
use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
use conv_legacy_model::ids::{SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use crate::run::{RunConfig, RunError, RunParams, create_run};
use crate::target_write::{add_record_native, replace_record_native};
use crate::game::Game;
use esp_authoring_core::plugin_runtime::{
    plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_new_no_py,
};

fn entry(sig: [u8; 4], value: FieldValue) -> FieldEntry {
    FieldEntry {
        sig: SubrecordSig(sig),
        value,
    }
}

fn bow(run: &ConversionRun) -> Result<BowStaggerOutput, ConversionError> {
    super::super::raw::read(run, |reader| prepare_bow_stagger_output(run, reader))
}

#[test]
fn source_stagger_readers_preserve_native_units_and_finite_signed_values() {
    let interner = StringInterner::new();
    let files = [interner.intern("Skyrim.esm")];
    let key = FormKey { local: 0x800, plugin: files[0] };
    let record = |sig: &[u8; 4], subs| RawRecord::new(sig, key, subs, &files);
    assert_eq!(armor_rating(&record(b"ARMO", vec![(b"DNAM", 2000i32.to_le_bytes().to_vec())])).unwrap(), 20.0);
    assert_eq!(
        armor_rating(&record(b"ARMO", vec![(b"DNAM", (0x10000 + 2000i32).to_le_bytes().to_vec())])).unwrap(),
        20.0
    );
    let mut data = vec![0; 164];
    data[52..56].copy_from_slice(&3.5f32.to_le_bytes());
    assert_eq!(race_mass(&record(b"RACE", vec![(b"DATA", data)])).unwrap(), 3.5);
    let mut data = vec![0; 100];
    data[0] = 9;
    data[96..100].copy_from_slice(&0.75f32.to_le_bytes());
    let weapon = record(b"WEAP", vec![(b"DNAM", data)]);
    assert_eq!(weapon_stagger(&weapon).unwrap(), (9, 0.75));
    assert_eq!(scalar_float(Some(&(-0.005f32).to_le_bytes()), "shield multiplier").unwrap(), -0.005);
    assert!(scalar_float(Some(&f32::NAN.to_le_bytes()), "shield multiplier").is_err());
    assert!(resolve_weapon_template(weapon.clone(), |_| Ok(weapon.clone())).is_ok());
    let mut cyclic = weapon.clone();
    cyclic.subs.push((*b"CNAM", 0x800u32.to_le_bytes().to_vec().into()));
    assert!(
        resolve_weapon_template(cyclic.clone(), |_| Ok(cyclic.clone()))
            .unwrap_err()
            .to_string().contains("cyclic")
    );
}

#[test]
fn bow_stagger_publication_uses_source_values_and_emitted_target_boundaries() {
    let source_handle = plugin_handle_new_no_py("Skyrim.esm", Some("skyrimse"));
    let target_handle = plugin_handle_new_no_py("Converted.esm", Some("fo4"));
    plugin_handle_add_master_native(target_handle, "Fallout4.esm", None).unwrap();
    let owned = create_run(RunParams {
        source: Game::SkyrimSe,
        target: Game::Fo4,
        source_handle_id: source_handle,
        target_handle_id: target_handle,
        master_handle_ids: vec![],
        config: RunConfig {
            output_plugin_name: "Converted.esm".into(),
            ..Default::default()
        },
    })
    .unwrap();
    owned.with(|run| -> Result<(), RunError> {
        let interner = &run.interner;
        let key = |local, plugin: &str| FormKey { local, plugin: interner.intern(plugin) };
        let source = |local| key(local, "Skyrim.esm");
        let target = |local| key(local, "Converted.esm");
        let mut mapper = MapperState::new([], MapperOptions {
            output_plugin_name: "Converted.esm".into(), source_plugin_name: "Skyrim.esm".into(),
            target_master_names: vec!["Fallout4.esm".into()], ..Default::default()
        });
        let mut weapon = Record::new(SigCode(*b"WEAP"), source(0x800));
        let mut data = vec![0; 100];
        data[0] = 9;
        data[96..100].copy_from_slice(&0.75f32.to_le_bytes());
        weapon.fields.push(entry(*b"DNAM", FieldValue::Bytes(data.into())));
        add_record_native(source_handle, weapon, &run.schema_source, interner).unwrap();
        let mut enchanted = Record::new(SigCode(*b"WEAP"), source(0x801));
        enchanted.fields.push(entry(*b"CNAM", FieldValue::FormKey(source(0x800))));
        add_record_native(source_handle, enchanted, &run.schema_source, interner).unwrap();
        add_record_native(target_handle, Record::new(SigCode(*b"WEAP"), target(0x901)), &run.schema_target, interner).unwrap();
        mapper.source_to_target.insert(source(0x801), target(0x901));
        // Donor replacements never become source-owned native combat catalog entries.
        mapper.source_to_target.insert(source(0x800), key(0x123, "Fallout4.esm"));
        let mut armor = Record::new(SigCode(*b"ARMO"), source(0x802));
        armor.fields.push(entry(*b"DNAM", FieldValue::Int(2000)));
        add_record_native(source_handle, armor, &run.schema_source, interner).unwrap();
        add_record_native(target_handle, Record::new(SigCode(*b"ARMO"), target(0x902)), &run.schema_target, interner).unwrap();
        mapper.source_to_target.insert(source(0x802), target(0x902));
        let mut setting = Record::new(SigCode(*b"GMST"), source(0x803));
        setting.eid = Some(interner.intern("fStaggerBlockAttackShieldMult"));
        setting.fields.push(entry(*b"EDID", FieldValue::String(setting.eid.unwrap())));
        setting.fields.push(entry(*b"DATA", FieldValue::Float(-0.007)));
        add_record_native(source_handle, setting.clone(), &run.schema_source, interner).unwrap();
        run.mapper_state = Some(mapper);
        let output = serde_json::to_value(bow(run).unwrap()).unwrap();
        assert_eq!(output["weapons"], serde_json::json!([{"weapon":"000901:Converted.esm", "source_weapon":"000801:Skyrim.esm", "animation_type":9, "stagger":0.75}]));
        assert_eq!(output["armor"], serde_json::json!([{"armor":"000902:Converted.esm", "source_armor":"000802:Skyrim.esm", "armor_rating":20.0}]));
        assert_eq!(output["races"], serde_json::json!([]));
        assert_eq!(output["settings"]["fStaggerMassOffsetBase"], 3.0);
        assert_eq!(output["settings"]["fStaggerBlockAttackShieldMult"].as_f64().unwrap() as f32, -0.007);
        assert_eq!(output["settings"].as_object().unwrap().len(), 13);
        assert_eq!(output, serde_json::to_value(bow(run).unwrap()).unwrap());
        setting.fields[1].value = FieldValue::Float(f32::NAN);
        replace_record_native(source_handle, setting, &run.schema_source, interner).unwrap();
        assert!(bow(run).err().unwrap().to_string().contains("not finite"));
        Ok(())
    }).unwrap();
    drop(owned);
    assert!(plugin_handle_close_native(source_handle));
    assert!(plugin_handle_close_native(target_handle));
}
