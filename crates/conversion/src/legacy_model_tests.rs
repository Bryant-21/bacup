//! `target_normalize` and `struct_relayout` tests that need the translator or a target plugin slot, so they live in
//! conversion_native (the normalizer itself is in `conv_legacy_model`).

use smallvec::SmallVec;

use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record, RecordFlags};
use conv_legacy_model::schema::AuthoringSchema;
use conv_legacy_model::sym::StringInterner;
use conv_legacy_model::struct_relayout::{StructRelayoutCtx, relayout_struct_bytes};
use conv_legacy_model::target_normalize::*;

fn normalize_from_source_game(
    record: Record,
    source_game: &str,
    interner: &StringInterner,
) -> Record {
    let target_schema = AuthoringSchema::for_game("fo4").expect("fo4 schema");
    let source_schema = AuthoringSchema::for_game(source_game).expect("source schema");
    let source_record_def = source_schema.record_def(record.sig.as_str());
    let TargetRecordNormalization::Keep(record) = (TargetRecordNormalizer {
        target_schema: &target_schema,
        source_record_def,
        interner: Some(interner),
    })
    .normalize(record) else {
        panic!("record should be supported");
    };
    record
}






fn parsed_record_by_sig<'a>(
    items: &'a [esp_authoring_core::plugin_runtime::ParsedItem],
    sig: &str,
) -> Option<&'a esp_authoring_core::plugin_runtime::ParsedRecord> {
    for item in items {
        match item {
            esp_authoring_core::plugin_runtime::ParsedItem::Record(record)
                if record.signature.as_str() == sig =>
            {
                return Some(record);
            }
            esp_authoring_core::plugin_runtime::ParsedItem::Group(group) => {
                if let Some(record) = parsed_record_by_sig(&group.children, sig) {
                    return Some(record);
                }
            }
            _ => {}
        }
    }
    None
}


#[test]
fn legacy_widths_validate_after_fo4_save_and_reload() {
    let interner = StringInterner::new();
    let target_schema = AuthoringSchema::for_game("fo4").expect("fo4 schema");
    let plugin_name = "LegacyWidths.esp";
    let source_plugin = interner.intern("FalloutNV.esm");
    let output_plugin = interner.intern(plugin_name);
    let source_refs =
        [0x0010_01, 0x0010_02, 0x0010_03, 0x0010_04, 0x0010_05].map(|local| FormKey {
            plugin: source_plugin,
            local,
        });
    let target_refs =
        [0x0011_11, 0x0022_22, 0x0033_33, 0x0044_44, 0x0055_55].map(|local| FormKey {
            plugin: output_plugin,
            local,
        });
    let mut mapper = conv_legacy_model::formkey_mapper::FormKeyMapper::new(
        [],
        conv_legacy_model::formkey_mapper::MapperOptions {
            output_plugin_name: plugin_name.to_string(),
            ..Default::default()
        },
        &interner,
    );
    for (source, target) in source_refs.into_iter().zip(target_refs) {
        mapper.add_mapping(source, target);
    }

    let source_records = [
        (
            "fnv",
            record(
                "REFR",
                vec![
                    formkey_field("XLKR", source_refs[0]),
                    formkey_field("XOWN", source_refs[1]),
                ],
                &interner,
            ),
        ),
        (
            "fo3",
            record(
                "ACHR",
                vec![formkey_field("XLKR", source_refs[2])],
                &interner,
            ),
        ),
        (
            "fnv",
            record(
                "PGRE",
                vec![formkey_field("XOWN", source_refs[3])],
                &interner,
            ),
        ),
        (
            "fo3",
            record(
                "CELL",
                vec![formkey_field("XOWN", source_refs[4])],
                &interner,
            ),
        ),
        (
            "fnv",
            record("NOTE", vec![uint_field("DATA", 0xCCBB_AA03)], &interner),
        ),
    ];
    let mut normalized_records = Vec::new();
    for (index, (source_game, mut source_record)) in source_records.into_iter().enumerate() {
        mapper
            .rewrite_record(&mut source_record)
            .expect("map source references");
        let mut normalized = normalize_from_source_game(source_record, source_game, &interner);
        normalized.form_key.plugin = interner.intern(plugin_name);
        normalized.form_key.local = 0x0008_00 + index as u32;
        normalized_records.push(normalized);
    }

    let handle =
        esp_authoring_core::plugin_runtime::plugin_handle_new_native(plugin_name, Some("fo4"))
            .expect("new plugin handle");
    {
        let mut store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref()
            .lock()
            .unwrap();
        let slot = store.get_mut(&handle).expect("plugin slot");
        for record in normalized_records {
            crate::target_write::add_record_in_slot(slot, record, &target_schema, &interner)
                .expect("encode normalized record");
        }
    }

    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "target_normalize_legacy_widths_{}_{}.esp",
        std::process::id(),
        unique
    ));
    esp_authoring_core::plugin_runtime::plugin_handle_save_no_py(
        handle,
        path.to_str().unwrap(),
    )
    .expect("save plugin");
    assert!(esp_authoring_core::plugin_runtime::plugin_handle_close_native(handle));

    let reloaded = esp_authoring_core::plugin_runtime::plugin_handle_load_no_py(
        path.to_str().unwrap(),
        Some("fo4"),
        None,
        None,
        true,
    )
    .expect("reload plugin");
    {
        let store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref()
            .lock()
            .unwrap();
        let slot = store.get(&reloaded).expect("reloaded slot");
        let mut xlkr_refr = vec![0_u8; 4];
        xlkr_refr.extend_from_slice(&target_refs[0].local.to_le_bytes());
        let mut xlkr_achr = vec![0_u8; 4];
        xlkr_achr.extend_from_slice(&target_refs[2].local.to_le_bytes());
        let mut xown_refr = target_refs[1].local.to_le_bytes().to_vec();
        xown_refr.extend_from_slice(&[0; 8]);
        let mut xown_pgre = target_refs[3].local.to_le_bytes().to_vec();
        xown_pgre.extend_from_slice(&[0; 8]);
        let mut xown_cell = target_refs[4].local.to_le_bytes().to_vec();
        xown_cell.extend_from_slice(&[0; 8]);
        let expected = [
            ("REFR", "XLKR", xlkr_refr),
            ("REFR", "XOWN", xown_refr),
            ("ACHR", "XLKR", xlkr_achr),
            ("PGRE", "XOWN", xown_pgre),
            ("CELL", "XOWN", xown_cell),
            ("NOTE", "DATA", vec![0; 8]),
        ];
        for (record_sig, field_sig, expected_bytes) in expected {
            let record = parsed_record_by_sig(&slot.parsed.root_items, record_sig)
                .expect("reloaded record");
            assert!(record.parse_error.is_none());
            let subrecord = record
                .subrecords
                .iter()
                .find(|subrecord| subrecord.signature.as_str() == field_sig)
                .expect("reloaded subrecord");
            assert_eq!(subrecord.data.as_ref(), expected_bytes);

            let target_def = target_schema
                .record_def(record_sig)
                .and_then(|record_def| record_def.subrecord_def(field_sig))
                .expect("target subrecord schema");
            assert_eq!(
                target_def.codec.as_deref().and_then(fixed_size_for_codec),
                Some(expected_bytes.len())
            );
        }
    }
    assert!(esp_authoring_core::plugin_runtime::plugin_handle_close_native(reloaded));
    std::fs::remove_file(path).expect("remove test plugin");
}

#[test]
fn preserves_fo76_attack_type_keyword_without_treating_it_as_stagger() {
    let source = fo76();
    let target = fo4();
    let ctx = StructRelayoutCtx {
        target_schema: &target,
        target_form_version: 131,
        legacy_bptd_only: false,
    };
    for signature in ["RACE", "NPC_"] {
        let mut payload = vec![0_u8; 48];
        payload[8..12].copy_from_slice(&0x0100_0123_u32.to_le_bytes());
        payload[24..28].copy_from_slice(&0x0100_0456_u32.to_le_bytes());
        payload[40..44].copy_from_slice(&(-3_i32).to_le_bytes());
        assert!(relayout_struct_bytes(signature, "ATKD", &payload, &source, Some(208), &ctx).is_none());
        let entry = conv_legacy_model::record::FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig::from_str("ATKD").unwrap(),
            value: conv_legacy_model::record::FieldValue::Bytes(smallvec::SmallVec::from_slice(&payload)),
        };
        let interner = conv_legacy_model::sym::StringInterner::new();
        let output = crate::target_write::encode_field_pub(
            &entry,
            target.record_def(signature),
            &interner,
        )
        .unwrap();
        assert_eq!(output.len(), 44);
        assert_eq!(&output[8..12], &payload[8..12]);
        assert_eq!(&output[24..28], &payload[24..28]);
        assert_eq!(&output[40..44], &payload[40..44]);
    }
}

fn fo4() -> std::sync::Arc<AuthoringSchema> {
    AuthoringSchema::for_game("fo4").expect("fo4 schema")
}

fn fo76() -> std::sync::Arc<AuthoringSchema> {
    AuthoringSchema::for_game("fo76").expect("fo76 schema")
}

fn record(sig: &str, fields: Vec<FieldEntry>, interner: &StringInterner) -> Record {
    Record {
        sig: SigCode::from_str(sig).unwrap(),
        form_key: FormKey::parse("000800@Test.esm", interner).unwrap(),
        eid: None,
        flags: RecordFlags::empty(),
        fields: SmallVec::from_vec(fields),
        warnings: SmallVec::new(),
    }
}

fn uint_field(sig: &str, value: u64) -> FieldEntry {
    FieldEntry {
        sig: SubrecordSig::from_str(sig).unwrap(),
        value: FieldValue::Uint(value),
    }
}

fn formkey_field(sig: &str, value: FormKey) -> FieldEntry {
    FieldEntry {
        sig: SubrecordSig::from_str(sig).unwrap(),
        value: FieldValue::FormKey(value),
    }
}
