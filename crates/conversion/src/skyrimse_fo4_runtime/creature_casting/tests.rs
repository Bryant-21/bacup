use super::*;
use conv_legacy_model::ids::{SigCode, SubrecordSig};
use conv_legacy_model::record::FieldEntry;

fn key(interner: &StringInterner, local: u32) -> FormKey {
    FormKey {
        local,
        plugin: interner.intern("Skyrim.esm"),
    }
}

fn structured(interner: &StringInterner, fields: &[(&str, FieldValue)]) -> FieldValue {
    FieldValue::Struct(
        fields
            .iter()
            .map(|(name, value)| (interner.intern(name), value.clone()))
            .collect(),
    )
}

#[test]
fn shout_words_keep_order_distinct_spells_and_recovery() {
    let interner = StringInterner::new();
    let mut shout = Record::new(SigCode(*b"SHOU"), key(&interner, 0x100));
    for (index, recovery) in [15.0, 20.0, 45.0].into_iter().enumerate() {
        shout.fields.push(FieldEntry {
            sig: SubrecordSig(*b"SNAM"),
            value: structured(
                &interner,
                &[
                    (
                        "word",
                        FieldValue::FormKey(key(&interner, 0x300 + index as u32)),
                    ),
                    (
                        "spell",
                        FieldValue::FormKey(key(&interner, 0x200 + index as u32)),
                    ),
                    ("recovery_time", FieldValue::Float(recovery)),
                ],
            ),
        });
    }
    let words = shout_words(&shout, &interner).unwrap();
    assert_eq!(
        words
            .iter()
            .map(|word| (word.ordinal, word.spell.local, word.recovery))
            .collect::<Vec<_>>(),
        [(0, 0x200, 15.0), (1, 0x201, 20.0), (2, 0x202, 45.0)]
    );
    let FieldValue::Struct(pairs) = &mut shout.fields[1].value else {
        unreachable!()
    };
    pairs[2].1 = FieldValue::Float(f32::NAN);
    assert!(shout_words(&shout, &interner).is_err());
}

#[test]
fn source_shout_timing_uses_winning_setting_value_and_provenance() {
    let interner = StringInterner::new();
    let mut setting = Record::new(SigCode(*b"GMST"), key(&interner, 0x14030));
    setting.fields.push(FieldEntry { sig: SubrecordSig(*b"EDID"), value: FieldValue::String(interner.intern("fShoutTime2")) });
    setting.fields.push(FieldEntry { sig: SubrecordSig(*b"DATA"), value: FieldValue::Bytes(smallvec::SmallVec::from_slice(&1.75_f32.to_le_bytes())) });
    let records = HashMap::from([(setting.form_key, &setting)]);
    let timing = shout_timing_setting(&records, "fShoutTime2", &interner).unwrap();
    assert_eq!(timing.seconds, 1.75);
    assert_eq!(timing.source, "014030@Skyrim.esm");
    let engine = shout_timing_setting(&records, "fShoutTimeout", &interner).unwrap();
    assert_eq!((engine.seconds, engine.source.as_str()), (8.0, "SkyrimSE.exe"));
    assert!(shout_timing_setting(&records, "fShoutMissing", &interner).is_err());
}

#[test]
fn binary_spit_keeps_source_voice_cast_duration_and_delivery() {
    let interner = StringInterner::new();
    let mut spell = Record::new(SigCode(*b"SPEL"), key(&interner, 0x252C2));
    let mut bytes = vec![0_u8; 36];
    bytes[8..12].copy_from_slice(&11_u32.to_le_bytes());
    bytes[16..20].copy_from_slice(&2_u32.to_le_bytes());
    bytes[20..24].copy_from_slice(&2_u32.to_le_bytes());
    bytes[24..28].copy_from_slice(&2.4_f32.to_le_bytes());
    spell.fields.push(FieldEntry { sig: SubrecordSig(*b"SPIT"), value: FieldValue::Bytes(bytes.into_iter().collect()) });
    assert!(is_active_spell(&spell, &interner));
    let data = spell_data(&spell, &interner).unwrap();
    assert_eq!(named(&data, "cast_duration", &interner).and_then(number), Some(2.4));
    let FieldValue::Bytes(bytes) = &mut spell.fields[0].value else { unreachable!() };
    bytes[20..24].copy_from_slice(&1_u32.to_le_bytes());
    assert!(!is_active_spell(&spell, &interner));
}
