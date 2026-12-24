//! Shared output-plugin reference index and struct-field FK walking helpers.
//! The FK fix and detect passes both read `struct_field_layout` (keyed by `"<SUB>.<field_id>"`), so they agree on offsets.

use rustc_hash::FxHashMap;

use esp_authoring_core::plugin_runtime::ensure_core_section;

use crate::fixups::FixupError;
use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::schema::AuthoringSchema;
use crate::session::PluginSession;
use conv_legacy_model::sym::{StringInterner, Sym};

/// Maps `(local, plugin_sym)` to `SigCode` for every record in the output plugin, from the index (no record decode).
pub fn build_target_fk_sig_map(
    session: &mut PluginSession,
    interner: &StringInterner,
) -> Result<FxHashMap<(u32, Sym), SigCode>, FixupError> {
    let sigs = {
        let core = ensure_core_section(session.target_slot_mut());
        core.by_signature_form_keys
            .keys()
            .filter_map(|sig| SigCode::from_str(sig.as_str()).ok())
            .collect::<Vec<_>>()
    };

    let mut map: FxHashMap<(u32, Sym), SigCode> = FxHashMap::default();
    for sig in sigs {
        let fks = session
            .form_keys_of_sig(sig, interner)
            .map_err(|e| FixupError::HandleError(e.to_string()))?;
        for fk in fks {
            map.insert((fk.local, fk.plugin), sig);
        }
    }
    Ok(map)
}

/// Returns `None` for a null FK or one absent from the index (dangling or external master).
pub fn target_record_sig(map: &FxHashMap<(u32, Sym), SigCode>, fk: &FormKey) -> Option<SigCode> {
    if fk.local == 0 {
        return None;
    }
    map.get(&(fk.local, fk.plugin)).copied()
}

#[derive(Debug, Default, Clone, Copy)]
pub struct StructFkValidateReport {
    pub nulled: u32,
    /// Illegal-type FK slots left in place: NULL is not allowed and removing a struct member would corrupt the row (warned).
    pub left_unfixable: u32,
}

impl StructFkValidateReport {
    pub fn changed(&self) -> bool {
        self.nulled > 0
    }
}

/// Nulls illegal-type struct-internal FKs of `record` where NULL is allowed, checked against the schema's `formlink_targets`, on raw `struct:`
/// bytes via `struct_field_layout`. `encoded_sig_of(raw)` maps an encoded (master-byte<<24 | local) FormID to its record signature; `None`
/// (dangling) is left to the invalid-target / sweep fixups. An illegal FK in a field that is not `null_allowed` is left and counted in `left_unfixable`.
pub fn validate_struct_fk_fields(
    record: &mut Record,
    schema: &AuthoringSchema,
    form_version: Option<u16>,
    encoded_sig_of: &dyn Fn(u32) -> Option<SigCode>,
) -> StructFkValidateReport {
    let mut report = StructFkValidateReport::default();
    let record_sig = record.sig.as_str();
    let Some(definition) = schema.compiled_record_def(record_sig) else {
        return report;
    };

    for entry in record.fields.iter_mut() {
        let FieldValue::Bytes(bytes) = &mut entry.value else {
            continue;
        };
        let sub_sig = entry.sig.as_str();
        if !definition
            .subrecords
            .iter()
            .find(|sub| sub.id == sub_sig)
            .is_some_and(has_struct_formlinks)
        {
            continue;
        }
        let layout = schema.struct_field_layout_versioned(record_sig, sub_sig, form_version);
        if layout.is_empty() {
            continue;
        }
        for field in &layout {
            if field.formlink_targets.is_empty() || field.width != 4 {
                continue;
            }
            let off = field.offset;
            let Some(slot) = bytes.get(off..off + 4) else {
                continue;
            };
            let raw = u32::from_le_bytes([slot[0], slot[1], slot[2], slot[3]]);
            if raw == 0 {
                continue;
            }
            let Some(sig) = encoded_sig_of(raw) else {
                continue; // dangling: the sweep and invalid-target fixups own it
            };
            if field
                .formlink_targets
                .iter()
                .any(|t| t.as_str() == sig.as_str())
            {
                continue;
            }
            if field.null_allowed {
                bytes[off..off + 4].copy_from_slice(&0u32.to_le_bytes());
                report.nulled += 1;
            } else {
                report.left_unfixable += 1;
            }
        }
    }

    report
}

fn has_struct_formlinks(sub: &esp_authoring_core::plugin_runtime::SchemaSubrecordJson) -> bool {
    sub.fields
        .iter()
        .chain(sub.union_variants.iter().flat_map(|variant| &variant.fields))
        .any(|field| !field.formlink_targets.is_empty())
}

#[derive(Debug, Default, Clone, Copy)]
pub struct StructFkRemapReport {
    pub remapped: u32,
}

impl StructFkRemapReport {
    pub fn changed(&self) -> bool {
        self.remapped > 0
    }
}

/// Remaps struct-internal FKs of `record` from source-local ids (master byte 0) to target-encoded ids via `encoded_targets` (`source_object_id →
/// target-encoded`), for FKs the `FormKeyMapper` never reached in raw `struct:`/`array_struct:` bytes. The bytes path is skipped when `source_schema`
/// shows the FO76 layout differs from FO4's (remapping at FO4 offsets would smear bytes into wrong fields). Raw index zero is ambiguous after
/// encoding: a compatible first-master signature proves target ownership; without master evidence it is preserved. Schema-decoded List/Struct
/// values remap `FormKey` leaves via `target_by_source_form_key`.
pub fn remap_struct_fk_fields(
    record: &mut Record,
    interner: &StringInterner,
    schema: &AuthoringSchema,
    source_schema: Option<&AuthoringSchema>,
    form_version: Option<u16>,
    first_target_master_sigs: Option<&FxHashMap<u32, SigCode>>,
    encoded_targets: &FxHashMap<u32, u32>,
    target_by_source_form_key: &FxHashMap<FormKey, FormKey>,
) -> StructFkRemapReport {
    let mut report = StructFkRemapReport::default();
    if encoded_targets.is_empty() && target_by_source_form_key.is_empty() {
        return report;
    }
    let record_sig = record.sig.as_str().to_string();
    let mut package_inputs = false;
    let mut numeric_input = false;

    for entry in record.fields.iter_mut() {
        let sub_sig = entry.sig.as_str().to_string();
        if record_sig == "PACK" {
            match sub_sig.as_str() {
                "PKCU" => {
                    package_inputs = true;
                    numeric_input = false;
                }
                "XNAM" => {
                    package_inputs = false;
                    numeric_input = false;
                }
                "ANAM" if package_inputs => {
                    let kind = match &entry.value {
                        FieldValue::String(sym) => interner.resolve(*sym),
                        FieldValue::Bytes(bytes) => std::str::from_utf8(bytes)
                            .ok()
                            .map(|s| s.trim_end_matches('\0')),
                        _ => None,
                    };
                    numeric_input = matches!(kind, Some("Bool" | "Int" | "Float"));
                }
                // Input CNAM reuses the header's combat-style signature.
                "CNAM" if package_inputs && numeric_input => continue,
                _ => {}
            }
        }
        match &mut entry.value {
            FieldValue::Bytes(bytes) => {
                let layout =
                    schema.struct_field_layout_versioned(&record_sig, &sub_sig, form_version);
                if layout.is_empty() {
                    continue;
                }
                if source_struct_layout_diverges(
                    source_schema,
                    &record_sig,
                    &sub_sig,
                    form_version,
                    &layout,
                ) {
                    continue;
                }
                let row_size = layout.iter().map(|f| f.offset + f.width).max().unwrap_or(0);
                if row_size == 0 || bytes.len() % row_size != 0 {
                    continue; // not a clean row layout; skip rather than corrupt
                }
                let fk_fields = layout
                    .iter()
                    .filter(|f| f.width == 4 && !f.formlink_targets.is_empty())
                    .collect::<Vec<_>>();
                if fk_fields.is_empty() {
                    continue;
                }
                let row_count = bytes.len() / row_size;
                for row in 0..row_count {
                    let base = row * row_size;
                    for field in &fk_fields {
                        let absolute_offset = base + field.offset;
                        let Some(slot) = bytes.get(absolute_offset..absolute_offset + 4) else {
                            continue;
                        };
                        let raw = u32::from_le_bytes(slot.try_into().unwrap());
                        if raw >> 24 == 0 {
                            let preserve = first_target_master_sigs.is_none_or(|signatures| {
                                signatures
                                    .get(&(raw & 0x00FF_FFFF))
                                    .is_some_and(|signature| {
                                        field.formlink_targets.iter().any(|target| {
                                            target.as_str().eq_ignore_ascii_case(signature.as_str())
                                        })
                                    })
                            });
                            if preserve {
                                continue;
                            }
                        }
                        if conv_rules_fo76::raw_formids::rewrite_formid_at(
                            bytes,
                            absolute_offset,
                            encoded_targets,
                        ) {
                            report.remapped += 1;
                        }
                    }
                }
            }
            // List/Struct-decoded subrecord: remap nested FormKey leaves the Bytes path can't reach. Top-level scalar `FormKey` subrecords
            // were already remapped by `mapper.rewrite_record` and are skipped, so a foreign-master leaf is not clobbered when a source record shares its local.
            list_or_struct @ (FieldValue::List(_) | FieldValue::Struct(_)) => {
                if !target_by_source_form_key.is_empty() {
                    remap_formkey_leaves(list_or_struct, target_by_source_form_key, &mut report);
                }
            }
            _ => {}
        }
    }

    report
}

/// Whether the FO76 source struct layout for `(record_sig, sub_sig)` differs from the FO4 `target_layout` enough that a byte-offset FK remap would
/// smear FormIDs. Compares the ordered (offset, width) of the FK fields (width 4, non-empty `formlink_targets`); a deny-list covers known dangerous
/// structs when the source layout is unavailable.
fn source_struct_layout_diverges(
    source_schema: Option<&AuthoringSchema>,
    record_sig: &str,
    sub_sig: &str,
    form_version: Option<u16>,
    target_layout: &[esp_authoring_core::plugin_runtime::StructFieldInfo<'_>],
) -> bool {
    // Fallback when layouts can't be compared; not an unconditional skip, so a corrected source codec lets the remap run.
    const KNOWN_DANGEROUS: &[(&str, &str)] = &[("RACE", "DATA"), ("MGEF", "DATA")];
    let is_known_dangerous = KNOWN_DANGEROUS
        .iter()
        .any(|(r, s)| *r == record_sig && *s == sub_sig);

    let Some(source_schema) = source_schema else {
        return is_known_dangerous;
    };
    // Same form_version as the target layout, so a version-gated struct is measured at the record's actual layout on both sides.
    let source_layout =
        source_schema.struct_field_layout_versioned(record_sig, sub_sig, form_version);
    if source_layout.is_empty() {
        // Source doesn't model this struct, so equivalence can't be proven: guard the known-dangerous cases, treat the rest as non-divergent.
        return is_known_dangerous;
    }
    let fk_sig = |layout: &[esp_authoring_core::plugin_runtime::StructFieldInfo<'_>]| {
        layout
            .iter()
            .filter(|f| f.width == 4 && !f.formlink_targets.is_empty())
            .map(|f| (f.offset, f.width))
            .collect::<Vec<_>>()
    };
    fk_sig(&source_layout) != fk_sig(target_layout)
}

/// Recursively remaps `FormKey` leaves inside a List/Struct value whose exact source identity is in `target_by_source_form_key`.
fn remap_formkey_leaves(
    value: &mut FieldValue,
    target_by_source_form_key: &FxHashMap<FormKey, FormKey>,
    report: &mut StructFkRemapReport,
) {
    match value {
        FieldValue::FormKey(fk) => {
            if fk.local != 0 {
                if let Some(target) = target_by_source_form_key.get(fk) {
                    if *fk != *target {
                        *fk = *target;
                        report.remapped += 1;
                    }
                }
            }
        }
        FieldValue::List(items) => {
            for item in items.iter_mut() {
                remap_formkey_leaves(item, target_by_source_form_key, report);
            }
        }
        FieldValue::Struct(fields) => {
            for (_, v) in fields.iter_mut() {
                remap_formkey_leaves(v, target_by_source_form_key, report);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::form_key_util::test_support::fk;
    use conv_legacy_model::sym::StringInterner;

    #[test]
    fn raw_formlink_filter_covers_all_versioned_schema_layouts() {
        for game in ["fo4", "fo76", "skyrimse", "fnv", "fo3", "starfield", "oblivion"] {
            let schema = AuthoringSchema::for_game(game).unwrap();
            for sig in schema.record_signatures() {
                let Some(record) = schema.compiled_record_def(sig) else { continue };
                for sub in &record.subrecords {
                    let first = record.subrecords.iter().find(|first| first.id == sub.id).unwrap();
                    for version in [None, Some(0), Some(131), Some(152), Some(188)] {
                        let layout = schema.struct_field_layout_versioned(sig, &sub.id, version);
                        if layout.iter().any(|field| !field.formlink_targets.is_empty()) {
                            assert!(has_struct_formlinks(first), "{game} {sig}.{} {version:?}", sub.id);
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn struct_validation_checks_each_raw_occurrence_and_skips_typed_fields() {
        let interner = StringInterner::new();
        let schema = conv_legacy_model::schema::AuthoringSchema::for_game("fo4").unwrap();
        let mut placed = Record::new(
            SigCode(*b"REFR"),
            fk(0x0015_781F, "SeventySix.esm", &interner),
        );
        for _ in 0..2 {
            let mut xlkr = vec![0; 8];
            xlkr[0..4].copy_from_slice(&0x0700_1000_u32.to_le_bytes());
            xlkr[4..8].copy_from_slice(&0x0700_2000_u32.to_le_bytes());
            placed.fields.push(conv_legacy_model::record::FieldEntry {
                sig: conv_legacy_model::ids::SubrecordSig(*b"XLKR"),
                value: FieldValue::Bytes(smallvec::SmallVec::from_vec(xlkr)),
            });
        }
        placed.fields.push(conv_legacy_model::record::FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig(*b"EDID"),
            value: FieldValue::String(interner.intern("Fixture")),
        });
        let resolver = |raw| match raw {
            0x0700_1000 => Some(SigCode(*b"STAT")),
            0x0700_2000 => Some(SigCode(*b"ACHR")),
            _ => None,
        };

        let report = validate_struct_fk_fields(&mut placed, &schema, None, &resolver);

        assert_eq!(report.nulled, 2);
        assert_eq!(report.left_unfixable, 0);
        for entry in &placed.fields[..2] {
            let FieldValue::Bytes(bytes) = &entry.value else {
                panic!("XLKR must remain raw bytes")
            };
            assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 0);
            assert_eq!(
                u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
                0x0700_2000
            );
        }
        assert!(matches!(&placed.fields[2].value, FieldValue::String(_)));

        assert!(source_struct_layout_diverges(
            None,
            "RACE",
            "DATA",
            Some(131),
            &[]
        ));
        assert!(source_struct_layout_diverges(
            None,
            "MGEF",
            "DATA",
            Some(131),
            &[]
        ));
        assert!(!source_struct_layout_diverges(
            None,
            "LCTN",
            "LCSR",
            Some(131),
            &[]
        ));
    }

    #[test]
    fn package_scalar_scope_preserves_values_without_hiding_reference_fields() {
        use conv_legacy_model::ids::SubrecordSig;
        use conv_legacy_model::record::FieldEntry;
        let interner = StringInterner::new();
        let schema = AuthoringSchema::for_game("fo4").unwrap();
        let raw = |sig, value: u32| FieldEntry {
            sig: SubrecordSig(sig),
            value: FieldValue::Bytes(smallvec::SmallVec::from_slice(&value.to_le_bytes())),
        };
        let mut record = Record::new(SigCode(*b"PACK"), fk(0x6C317C, "SeventySix.esm", &interner));
        record.fields.push(raw(*b"CNAM", 1));
        record.fields.push(FieldEntry {
            sig: SubrecordSig(*b"PKCU"),
            value: FieldValue::Bytes(smallvec::smallvec![]),
        });
        for kind in ["Bool", "Int", "Float", "Unknown"] {
            record.fields.push(FieldEntry {
                sig: SubrecordSig(*b"ANAM"),
                value: FieldValue::String(interner.intern(kind)),
            });
            record.fields.push(raw(*b"CNAM", 1));
        }
        record.fields.push(FieldEntry {
            sig: SubrecordSig(*b"ANAM"),
            value: FieldValue::Bytes(smallvec::SmallVec::from_slice(b"Int\0")),
        });
        record.fields.push(raw(*b"CNAM", 1));
        record.fields.push(raw(*b"XNAM", 0));
        record.fields.push(raw(*b"CNAM", 1));
        let encoded = FxHashMap::from_iter([(1, 0x08B04094)]);
        let signatures = FxHashMap::default();
        let mut other_record = record.clone();
        other_record.sig = SigCode(*b"NPC_");
        let report = remap_struct_fk_fields(
            &mut record,
            &interner,
            &schema,
            None,
            Some(131),
            Some(&signatures),
            &encoded,
            &FxHashMap::default(),
        );
        assert_eq!(
            report.remapped, 3,
            "header, unknown type, and post-input CNAM still remap"
        );
        let values: Vec<_> = record
            .fields
            .iter()
            .filter(|f| f.sig.as_str() == "CNAM")
            .map(|f| {
                let FieldValue::Bytes(b) = &f.value else {
                    panic!()
                };
                u32::from_le_bytes(b[..4].try_into().unwrap())
            })
            .collect();
        assert_eq!(values, [0x08B04094, 1, 1, 1, 0x08B04094, 1, 0x08B04094]);
        let report = remap_struct_fk_fields(
            &mut other_record,
            &interner,
            &schema,
            None,
            Some(131),
            Some(&signatures),
            &encoded,
            &FxHashMap::default(),
        );
        assert_eq!(
            report.remapped, 7,
            "PACK scope must not apply to another record's CNAM"
        );
    }

    #[test]
    fn struct_remap_preserves_compatible_first_master_refs_on_local_collision() {
        let interner = StringInterner::new();
        let schema = conv_legacy_model::schema::AuthoringSchema::for_game("fo4").unwrap();
        let mut pack = Record::new(SigCode(*b"PACK"), fk(0x1231B6, "FalloutNV.esm", &interner));
        let mut pkcu = Vec::new();
        pkcu.extend_from_slice(&7_u32.to_le_bytes());
        pkcu.extend_from_slice(&0x0000_2CE0_u32.to_le_bytes());
        pkcu.extend_from_slice(&2_u32.to_le_bytes());
        pack.fields.push(conv_legacy_model::record::FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig(*b"PKCU"),
            value: FieldValue::Bytes(smallvec::SmallVec::from_vec(pkcu)),
        });

        let mut info = Record::new(SigCode(*b"INFO"), fk(0x130161, "FalloutNV.esm", &interner));
        let mut trda = vec![0_u8; 20];
        trda[0..4].copy_from_slice(&0x000F_A847_u32.to_le_bytes());
        info.fields.push(conv_legacy_model::record::FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig(*b"TRDA"),
            value: FieldValue::Bytes(smallvec::SmallVec::from_vec(trda)),
        });

        let encoded_targets =
            FxHashMap::from_iter([(0x0000_2CE0, 0x0700_2CE0), (0x000F_A847, 0x070F_A847)]);
        let first_master_sigs = FxHashMap::from_iter([
            (0x0000_2CE0, SigCode(*b"PACK")),
            (0x000F_A847, SigCode(*b"KYWD")),
        ]);
        let source_to_target = FxHashMap::default();

        for record in [&mut pack, &mut info] {
            let report = remap_struct_fk_fields(
                record,
                &interner,
                &schema,
                Some(&schema),
                Some(131),
                Some(&first_master_sigs),
                &encoded_targets,
                &source_to_target,
            );
            assert_eq!(report.remapped, 0);
        }
        let FieldValue::Bytes(pkcu) = &pack.fields[0].value else {
            panic!("PKCU must remain raw bytes")
        };
        assert_eq!(
            u32::from_le_bytes(pkcu[4..8].try_into().unwrap()),
            0x0000_2CE0
        );
        let FieldValue::Bytes(trda) = &info.fields[0].value else {
            panic!("TRDA must remain raw bytes")
        };
        assert_eq!(
            u32::from_le_bytes(trda[0..4].try_into().unwrap()),
            0x000F_A847
        );

        let mut record = Record::new(SigCode(*b"INFO"), fk(0x130161, "FalloutNV.esm", &interner));
        let mut trda = vec![0_u8; 20];
        trda[0..4].copy_from_slice(&0x000F_A847_u32.to_le_bytes());
        record.fields.push(conv_legacy_model::record::FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig(*b"TRDA"),
            value: FieldValue::Bytes(smallvec::SmallVec::from_vec(trda)),
        });
        let report = remap_struct_fk_fields(
            &mut record,
            &interner,
            &schema,
            Some(&schema),
            Some(131),
            Some(&FxHashMap::from_iter([(0x000F_A847, SigCode(*b"REFR"))])),
            &FxHashMap::from_iter([(0x000F_A847, 0x070F_A847)]),
            &FxHashMap::default(),
        );

        assert_eq!(report.remapped, 1);
        let FieldValue::Bytes(bytes) = &record.fields[0].value else {
            panic!("TRDA must remain raw bytes")
        };
        assert_eq!(
            u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            0x070F_A847
        );

        let FieldValue::Bytes(bytes) = &mut record.fields[0].value else {
            unreachable!()
        };
        bytes[0..4].copy_from_slice(&0x000F_A847_u32.to_le_bytes());
        let report = remap_struct_fk_fields(
            &mut record,
            &interner,
            &schema,
            Some(&schema),
            Some(131),
            None,
            &FxHashMap::from_iter([(0x000F_A847, 0x070F_A847)]),
            &FxHashMap::default(),
        );
        assert_eq!(report.remapped, 0);
        let FieldValue::Bytes(bytes) = &record.fields[0].value else {
            unreachable!()
        };
        assert_eq!(
            u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            0x000F_A847
        );

        // A top-level scalar `formid` subrecord already remapped to a foreign DLC master must not be re-walked by the source-keyed map,
        // even when a source record shares its object-id.
        let interner = StringInterner::new();
        let schema = conv_legacy_model::schema::AuthoringSchema::for_game("fo4").expect("fo4 schema");

        let correct = fk(0x0247C1, "DLCCoast.esm", &interner);
        let wrong = fk(0x0247C1, "Fallout4.esm", &interner);

        let mut record = Record::new(
            conv_legacy_model::ids::SigCode::from_str("NPC_").unwrap(),
            fk(0x000800, "Output.esm", &interner),
        );
        record.fields = smallvec::smallvec![conv_legacy_model::record::FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig::from_str("RNAM").unwrap(),
            value: FieldValue::FormKey(correct),
        }];

        let mut target_by_source_form_key = FxHashMap::default();
        target_by_source_form_key.insert(fk(0x0247C1, "Source.esm", &interner), wrong);
        let encoded: FxHashMap<u32, u32> = FxHashMap::default();

        let report = remap_struct_fk_fields(
            &mut record,
            &interner,
            &schema,
            None,
            Some(131),
            None,
            &encoded,
            &target_by_source_form_key,
        );

        assert_eq!(
            report.remapped, 0,
            "top-level scalar RNAM must be left alone"
        );
        assert_eq!(
            record.fields[0].value,
            FieldValue::FormKey(correct),
            "RNAM must keep DLCCoast.esm:0247C1, not be clobbered to Fallout4.esm:0247C1",
        );
    }
}
