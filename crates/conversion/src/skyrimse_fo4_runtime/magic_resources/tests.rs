use super::*;
use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
use conv_legacy_model::schema::AuthoringSchema;
use esp_authoring_core::plugin_runtime::{
    plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_load_no_py,
    plugin_handle_new_no_py, plugin_handle_save_no_py, plugin_handle_store_ref,
};

#[test]
fn magic_resources_keep_magicka_separate_and_roundtrip_without_virtual_master() {
    let interner = StringInterner::new();
    let options = MapperOptions {
        output_plugin_name: "Converted.esm".into(),
        source_plugin_name: "Skyrim.esm".into(),
        target_master_names: vec!["Fallout4.esm".into()],
        ..Default::default()
    };
    let mut state = MapperState::new([], options.clone());
    state.reserved_generated_object_ids.extend(0x800..0x810);
    let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
    let (keys, records) = allocate_magic_resource_records(&mut mapper, None, &interner);
    assert!(keys.iter().all(|key| key.local >= 0x810));
    for value in [24, 26, 29, 157] {
        assert_eq!(
            magic_resource_source_key(&FieldValue::Uint(value), &interner),
            None
        );
    }
    for (index, (number, name, ..)) in RESOURCES
        .iter()
        .enumerate()
        .filter(|(_, (number, ..))| *number != u32::MAX)
    {
        assert_eq!(
            magic_resource_source_key(&FieldValue::Uint((*number).into()), &interner),
            Some(source_key(index, &interner))
        );
        assert_eq!(
            magic_resource_source_key(&FieldValue::String(interner.intern(name)), &interner),
            Some(source_key(index, &interner))
        );
    }
    let mut reset = MapperState::new([], options);
    let mut reset_mapper = FormKeyMapper::from_state(&mut reset, &interner);
    let (restored, duplicates) =
        allocate_magic_resource_records(&mut reset_mapper, Some(keys), &interner);
    assert_eq!(keys, restored);
    assert!(duplicates.is_empty());
    for _ in 0..32 {
        assert!(!keys.contains(&reset_mapper.allocate_generated()));
    }

    let schema = AuthoringSchema::for_game("fo4").unwrap();
    let handle = plugin_handle_new_no_py("Converted.esm", Some("fo4"));
    plugin_handle_add_master_native(handle, "Fallout4.esm", None).unwrap();
    for record in records {
        crate::target_write::add_record_native(handle, record, &schema, &interner).unwrap();
    }
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("Converted.esm");
    plugin_handle_save_no_py(handle, path.to_str().unwrap()).unwrap();
    assert!(plugin_handle_close_native(handle));
    let reopened =
        plugin_handle_load_no_py(path.to_str().unwrap(), Some("fo4"), None, None, true).unwrap();
    {
        let store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get(&reopened).unwrap();
        assert_eq!(slot.parsed.header.masters.as_slice(), ["Fallout4.esm"]);
    }
    for (index, key) in keys.into_iter().enumerate() {
        let record = crate::source_read::read_record_relayout_by_form_key(
            reopened, &key, &schema, &interner, None,
        )
        .unwrap();
        let flags = record
            .fields
            .iter()
            .find(|field| field.sig.0 == *b"AVFL")
            .unwrap();
        assert_eq!(flags.value, FieldValue::Uint(RESOURCES[index].3.into()));
        let default = record
            .fields
            .iter()
            .find(|field| field.sig.0 == *b"NAM0")
            .unwrap();
        assert_eq!(default.value, FieldValue::Float(RESOURCES[index].2));
    }
    assert!(plugin_handle_close_native(reopened));
}
