use super::*;
use conv_legacy_model::ids::{FormKey, SigCode};
use esp_authoring_core::plugin_runtime::{clone_plugin_handle_state_no_py, plugin_handle_new_native};

fn record(interner: &StringInterner, signature: &str, id: u32) -> Record {
    Record::new(
        SigCode::from_str(signature).unwrap(),
        FormKey {
            local: id,
            plugin: interner.intern("InteriorTest.esm"),
        },
    )
}

#[test]
fn interior_batch_dropped_cell_does_not_encode_children() {
    let interner = StringInterner::new();
    let schema = AuthoringSchema::for_game("fo4").unwrap();
    let handle = plugin_handle_new_native("InteriorTest.esm", Some("fo4")).unwrap();
    plugin_handle_store_ref().lock().unwrap().get_mut(&handle).unwrap().parsed.header.flags |= 0x80;
    let mut child = record(&interner, "CELL", 0x801);
    child.fields.push(FieldEntry {
        sig: conv_legacy_model::ids::SubrecordSig::from_str("FULL").unwrap(),
        value: FieldValue::String(interner.intern("Do not allocate")),
    });
    let encoded = encode_interior_cell_native(
        handle,
        record(&interner, "XXXX", 0x800),
        vec![child],
        vec![],
        &schema,
        &interner,
    )
    .unwrap();
    assert!(encoded.is_none());
    let (_, strings) = clone_plugin_handle_state_no_py(handle).unwrap();
    assert!(strings.by_language.values().all(HashMap::is_empty));
    plugin_handle_store_ref().lock().unwrap().remove(&handle);
}
