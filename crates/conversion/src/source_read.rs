//! Schema-driven decoder from a plugin handle's raw `ParsedRecord` to a typed `Record`. Unknown codecs become
//! record warnings; only a missing record or an unparseable form key returns `Err(RecordReadError)`.

use conv_legacy_model::errors::{DecodeError, RecordReadError};
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record, RecordFlags};
use conv_legacy_model::schema::AuthoringSchema;
use conv_legacy_model::sym::StringInterner;
use esp_authoring_core::plugin_runtime::{LocalizedStringsState, NativePluginSlot, ParsedRecord, effective_subrecords_for_record, ensure_core_section, ensure_locator_section, plugin_handle_store_ref};
#[cfg(test)]
use esp_authoring_core::plugin_runtime::{ParsedItem};
use smol_str::SmolStr;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

thread_local! {
    static NORMALIZED_INDEX_PLUGIN_NAMES: RefCell<HashMap<String, Arc<str>>> =
        RefCell::new(HashMap::new());
}

fn normalized_index_plugin_name(plugin_name: &str) -> Arc<str> {
    NORMALIZED_INDEX_PLUGIN_NAMES.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(normalized) = cache.get(plugin_name) {
            return normalized.clone();
        }
        let normalized_text = plugin_name.to_ascii_lowercase();
        let normalized = cache
            .get(normalized_text.as_str())
            .cloned()
            .unwrap_or_else(|| Arc::from(normalized_text.as_str()));
        cache
            .entry(normalized_text)
            .or_insert_with(|| normalized.clone());
        cache.insert(plugin_name.to_string(), normalized.clone());
        normalized
    })
}

pub(crate) const TES4_FLAG_LOCALIZED: u32 = 0x0000_0080;

pub(crate) fn placed_target_fields<'a>(
    slot: Option<&NativePluginSlot>,
    record: &'a ParsedRecord,
) -> impl Iterator<Item = ([u8; 4], &'a [u8])> {
    let raw = if record.subrecords.is_empty() { slot.and_then(|s| s.packed_placed_payload(record)) } else { None };
    raw.into_iter().flat_map(conv_core::plugin::Subrecords::from_framed_bytes)
        .chain(record.subrecords.iter().filter_map(|sub| {
            Some((sub.signature.as_bytes().try_into().ok()?, sub.data.as_ref()))
        }))
}

pub(crate) fn uncompressed_record_view(record: &ParsedRecord) -> Cow<'_, ParsedRecord> {
    // File-backed uncompressed records carry a raw payload and no parsed subrecords; expand them for legacy readers.
    if record.flags & esp_authoring_core::plugin_runtime::COMPRESSED_RECORD_FLAG == 0
        && record.subrecords.is_empty()
        && record.raw_payload.is_some()
    {
        let mut decoded = record.clone();
        decoded.subrecords = effective_subrecords_for_record(record).into_owned();
        Cow::Owned(decoded)
    } else {
        Cow::Borrowed(record)
    }
}

/// `form_key_str` is `"PluginName.esm:XXXXXX"`. Returns `NotFound` when no record matches and
/// `UnknownSignature` for an invalid signature. Subrecord decode failures become warnings on the
/// returned `Record`.
pub fn read_record(
    handle_id: u64,
    form_key_str: &str,
    schema: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<Record, RecordReadError> {
    read_record_relayout(handle_id, form_key_str, schema, interner, None)
}

pub fn read_record_relayout_by_form_key(
    handle_id: u64,
    fk: &FormKey,
    schema: &AuthoringSchema,
    interner: &StringInterner,
    relayout: Option<&conv_legacy_model::struct_relayout::StructRelayoutCtx<'_>>,
) -> Result<Record, RecordReadError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| RecordReadError::NotFound(format!("no plugin handle: {handle_id}")))?;
    decode_record_in_slot(slot, fk, schema, interner, relayout)
}

/// Like [`read_record`], with an optional struct byte-relayout context; only the whole-plugin and asset translate path passes `Some`.
pub fn read_record_relayout(
    handle_id: u64,
    form_key_str: &str,
    schema: &AuthoringSchema,
    interner: &StringInterner,
    relayout: Option<&conv_legacy_model::struct_relayout::StructRelayoutCtx<'_>>,
) -> Result<Record, RecordReadError> {
    let fk = parse_form_key_from_render(form_key_str, interner)?;
    read_record_relayout_by_form_key(handle_id, &fk, schema, interner, relayout)
}

pub fn plugin_name_for_handle(handle_id: u64) -> Result<String, RecordReadError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| RecordReadError::NotFound(format!("no plugin handle: {handle_id}")))?;
    Ok(slot.parsed.plugin_name.clone())
}

pub fn plugin_context_for_handle(handle_id: u64) -> Result<(String, Vec<String>), RecordReadError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| RecordReadError::NotFound(format!("no plugin handle: {handle_id}")))?;
    Ok((
        slot.parsed.plugin_name.clone(),
        slot.parsed.header.masters.clone(),
    ))
}

pub(crate) struct SourceRecordSnapshot {
    pub form_key: FormKey,
    pub raw_record: ParsedRecord,
}

pub(crate) struct SourceRecordBatchSnapshot {
    pub masters: Vec<String>,
    pub plugin_name: String,
    pub strings: Option<LocalizedStringsState>,
    pub plugin_is_localized: bool,
    pub records: Vec<SourceRecordSnapshot>,
}

pub(crate) fn snapshot_records_by_form_keys(
    handle_id: u64,
    fks: &[FormKey],
    interner: &StringInterner,
) -> Result<SourceRecordBatchSnapshot, RecordReadError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| RecordReadError::NotFound(format!("no plugin handle: {handle_id}")))?;

    let masters = slot.parsed.header.masters.clone();
    let plugin_name = slot.parsed.plugin_name.clone();
    let plugin_is_localized = (slot.parsed.header.flags & TES4_FLAG_LOCALIZED) != 0;
    let strings = plugin_is_localized.then(|| slot.strings_ref().clone());
    let mut records = Vec::with_capacity(fks.len());

    if slot.is_lazy() {
        let core = ensure_core_section(slot);
        for fk in fks {
            let lookup_fk = lookup_form_key(fk, interner)?;
            let raw_form_id = {
                let entry = core
                    .by_form_key
                    .get(&lookup_fk)
                    .ok_or_else(|| RecordReadError::NotFound(not_found_form_key(fk, interner)))?;
                entry.raw_form_id
            };
            let raw_record = slot
                .lazy_record(raw_form_id)
                .ok_or_else(|| RecordReadError::NotFound(not_found_form_key(fk, interner)))?;
            records.push(SourceRecordSnapshot {
                form_key: *fk,
                raw_record,
            });
        }
    } else if let Some((core, indexed_records)) = slot.ensure_unique_core_records_sections() {
        for fk in fks {
            let lookup_fk = lookup_form_key(fk, interner)?;
            let entry = core
                .by_form_key
                .get(&lookup_fk)
                .ok_or_else(|| RecordReadError::NotFound(not_found_form_key(fk, interner)))?;
            let Some(raw_record) = indexed_records.record(&slot.parsed, entry.raw_form_id) else {
                break;
            };
            records.push(SourceRecordSnapshot {
                form_key: *fk,
                raw_record: raw_record.clone(),
            });
        }
        if records.len() != fks.len() {
            records.clear();
            let locator = ensure_locator_section(slot);
            for fk in fks {
                let lookup_fk = lookup_form_key(fk, interner)?;
                let entry = locator
                    .by_form_key
                    .get(&lookup_fk)
                    .ok_or_else(|| RecordReadError::NotFound(not_found_form_key(fk, interner)))?;
                let raw_record = locator
                    .record(&slot.parsed, entry)
                    .ok_or_else(|| RecordReadError::NotFound(not_found_form_key(fk, interner)))?;
                records.push(SourceRecordSnapshot {
                    form_key: *fk,
                    raw_record: raw_record.clone(),
                });
            }
        }
    } else {
        let locator = ensure_locator_section(slot);
        for fk in fks {
            let lookup_fk = lookup_form_key(fk, interner)?;
            let entry = locator
                .by_form_key
                .get(&lookup_fk)
                .ok_or_else(|| RecordReadError::NotFound(not_found_form_key(fk, interner)))?;
            let raw_record = locator
                .record(&slot.parsed, entry)
                .ok_or_else(|| RecordReadError::NotFound(not_found_form_key(fk, interner)))?;
            records.push(SourceRecordSnapshot {
                form_key: *fk,
                raw_record: raw_record.clone(),
            });
        }
    }

    Ok(SourceRecordBatchSnapshot {
        masters,
        plugin_name,
        strings,
        plugin_is_localized,
        records,
    })
}

fn lookup_form_key(
    fk: &FormKey,
    interner: &StringInterner,
) -> Result<esp_authoring_core::plugin_runtime::FormKey, RecordReadError> {
    let plugin_name = interner
        .resolve(fk.plugin)
        .ok_or_else(|| RecordReadError::InvalidFormKey(format!("{:06X}@<unresolved>", fk.local)))?;
    if plugin_name.is_empty() {
        return Err(RecordReadError::InvalidFormKey(format!(
            "{:06X}@<empty>",
            fk.local
        )));
    }
    Ok(esp_authoring_core::plugin_runtime::FormKey::new(
        normalized_index_plugin_name(plugin_name),
        fk.local,
    ))
}

fn not_found_form_key(fk: &FormKey, interner: &StringInterner) -> String {
    let plugin_name = interner.resolve(fk.plugin).unwrap_or("<unresolved>");
    format!("{}:{:06X}", plugin_name, fk.local)
}

pub(crate) fn decode_record_in_slot(
    slot: &mut NativePluginSlot,
    fk: &FormKey,
    schema: &AuthoringSchema,
    interner: &StringInterner,
    relayout: Option<&conv_legacy_model::struct_relayout::StructRelayoutCtx<'_>>,
) -> Result<Record, RecordReadError> {
    let Some(plugin_name) = interner.resolve(fk.plugin) else {
        return Err(RecordReadError::InvalidFormKey(format!(
            "{:06X}@<unresolved>",
            fk.local
        )));
    };
    if plugin_name.is_empty() {
        return Err(RecordReadError::InvalidFormKey(format!(
            "{:06X}@<empty>",
            fk.local
        )));
    }
    let lookup_fk = esp_authoring_core::plugin_runtime::FormKey::new(
        normalized_index_plugin_name(plugin_name),
        fk.local,
    );
    let not_found = || format!("{}:{:06X}", plugin_name, fk.local);

    // Lazy (index-only) handles have an empty `parsed.root_items`, so re-parse the record from the retained buffer.
    if slot.is_lazy() {
        let raw_form_id = {
            let core = ensure_core_section(slot);
            let entry = core
                .by_form_key
                .get(&lookup_fk)
                .ok_or_else(|| RecordReadError::NotFound(not_found()))?;
            entry.raw_form_id
        };
        let raw_record = slot
            .lazy_record(raw_form_id)
            .ok_or_else(|| RecordReadError::NotFound(not_found()))?;
        let plugin_is_localized = (slot.parsed.header.flags & TES4_FLAG_LOCALIZED) != 0;
        let strings = plugin_is_localized.then(|| slot.strings_ref());
        return decode_record_from_parsed_relayout(
            &raw_record,
            fk,
            schema,
            &slot.parsed.header.masters,
            &slot.parsed.plugin_name,
            strings,
            plugin_is_localized,
            interner,
            relayout,
        );
    }

    if let Some((core, indexed_records)) = slot.ensure_unique_core_records_sections() {
        let entry = core
            .by_form_key
            .get(&lookup_fk)
            .ok_or_else(|| RecordReadError::NotFound(not_found()))?;
        if let Some(raw_record) = indexed_records.record(&slot.parsed, entry.raw_form_id) {
            let plugin_is_localized = (slot.parsed.header.flags & TES4_FLAG_LOCALIZED) != 0;
            let strings = plugin_is_localized.then(|| slot.strings_ref());
            return decode_record_from_parsed_relayout(
                raw_record,
                fk,
                schema,
                &slot.parsed.header.masters,
                &slot.parsed.plugin_name,
                strings,
                plugin_is_localized,
                interner,
                relayout,
            );
        }
    }

    let locator = ensure_locator_section(slot);
    let entry = locator
        .by_form_key
        .get(&lookup_fk)
        .ok_or_else(|| RecordReadError::NotFound(not_found()))?;

    let raw_record = locator
        .record(&slot.parsed, entry)
        .ok_or_else(|| RecordReadError::NotFound(not_found()))?;

    let plugin_is_localized = (slot.parsed.header.flags & TES4_FLAG_LOCALIZED) != 0;
    let strings = plugin_is_localized.then(|| slot.strings_ref());

    decode_record_from_parsed_relayout(
        raw_record,
        fk,
        schema,
        &slot.parsed.header.masters,
        &slot.parsed.plugin_name,
        strings,
        plugin_is_localized,
        interner,
        relayout,
    )
}

pub(crate) fn decode_record_from_parsed(
    raw_record: &ParsedRecord,
    fk: &FormKey,
    schema: &AuthoringSchema,
    masters: &[String],
    plugin_name: &str,
    strings: Option<&LocalizedStringsState>,
    plugin_is_localized: bool,
    interner: &StringInterner,
) -> Result<Record, RecordReadError> {
    decode_record_from_parsed_relayout(
        raw_record,
        fk,
        schema,
        masters,
        plugin_name,
        strings,
        plugin_is_localized,
        interner,
        None,
    )
}

/// Like [`decode_record_from_parsed`], with an optional struct byte-relayout context. With `Some`, divergent
/// `struct:` subrecords are rewritten into the target layout and emitted as `Bytes` (see
/// `conv_legacy_model::struct_relayout`, which decides which structs qualify).
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_record_from_parsed_relayout(
    raw_record: &ParsedRecord,
    fk: &FormKey,
    schema: &AuthoringSchema,
    masters: &[String],
    plugin_name: &str,
    strings: Option<&LocalizedStringsState>,
    plugin_is_localized: bool,
    interner: &StringInterner,
    relayout: Option<&conv_legacy_model::struct_relayout::StructRelayoutCtx<'_>>,
) -> Result<Record, RecordReadError> {
    let sig = SigCode::from_str(raw_record.signature.as_str())
        .map_err(|_| RecordReadError::UnknownSignature(SigCode([0, 0, 0, 0])))?;

    let record_def = schema.record_lookup(raw_record.signature.as_str());

    let subrecords = effective_subrecords_for_record(raw_record);
    let raw_flags = raw_record.flags;
    // Keep all 32 flag bits: `from_bits_truncate` would drop FO76-only bits before the later masking pass against the FO4 schema.
    let flags = RecordFlags::from_bits_retain(raw_flags);
    let mut record = Record {
        sig,
        form_key: *fk,
        eid: None,
        flags,
        fields: smallvec::SmallVec::new(),
        warnings: smallvec::SmallVec::new(),
    };

    let is_pack_record = raw_record.signature.as_str() == "PACK";
    let is_qust_record = raw_record.signature.as_str() == "QUST";
    let is_scen_record = raw_record.signature.as_str() == "SCEN";
    let is_term_record = raw_record.signature.as_str() == "TERM";
    let is_furn_record = raw_record.signature.as_str() == "FURN";
    let is_perk_record = raw_record.signature.as_str() == "PERK";
    let is_legacy_idle = raw_record.signature.as_str() == "IDLE"
        && schema.record_def("CREA").is_some();
    let is_skyrim_schema = schema.record_def("MGEF")
        .and_then(|record| record.subrecord_def("DATA"))
        .is_some_and(|data| data.fields.iter().any(|field| field.id == "magic_skill"));
    let is_skyrim_perk = is_perk_record && is_skyrim_schema;
    // FO3/FNV only. Oblivion has CREA but no TERM, and its 24-byte TES4 rows use a different layout.
    let is_legacy_fallout_schema = schema.record_def("TERM").is_some() && schema.record_def("CREA").is_some();
    let mut perk_entry_type = None;
    let mut perk_parameter_type = None;
    let mut in_pack_package_data = false;
    let mut after_pack_procedure_marker = false;
    let mut after_term_marker_model = false;
    let mut after_furn_marker_model = false;
    // SCEN has two TNAM defs (float32 timer, formid Template Scene) and subrecord_def() returns the
    // float32 one, which would leave the Template Scene FormKey unremapped.
    let mut scen_prev_sig = "";
    let mut in_scen_phase = false;
    let mut in_component_run = false;
    for sr in subrecords.iter() {
        let subrec_sig_str = sr.signature.as_str();

        if subrec_sig_str == "EDID" {
            if let Ok(s) = decode_zstring(&sr.data) {
                record.eid = Some(interner.intern(&s));
            }
        }

        let sub_sig = match SubrecordSig::from_str(subrec_sig_str) {
            Ok(s) => s,
            Err(_) => {
                let w = interner.intern(&format!("bad_subrec_sig:{subrec_sig_str}"));
                record.warnings.push(w);
                continue;
            }
        };

        let subrecord_def = record_def
            .and_then(|rd| rd.subrecord_def_in_component_run(subrec_sig_str, in_component_run));
        let codec = subrecord_def.and_then(|sd| {
            if sd.kind == "raw" {
                None
            } else {
                sd.codec.as_deref()
            }
        });
        let localized_strings =
            if plugin_is_localized && subrecord_def.is_some_and(|sd| sd.localized) {
                strings
            } else {
                None
            };

        // The Template Scene TNAM always follows VNAM; action timer TNAMs follow SNAM/ENAM/ANAM.
        let scen_tnam_override_codec =
            is_scen_record && subrec_sig_str == "TNAM" && scen_prev_sig == "VNAM";
        // SCEN also overloads FNAM: record/action flags are uint32, phase flags (between paired HNAM markers) are uint16.
        let scen_phase_fnam_override_codec =
            is_scen_record && subrec_sig_str == "FNAM" && in_scen_phase;

        // TERM reuses SNAM: a sound FormID before XMRK, a marker struct after it. Starfield FURN/TERM marker rows are 28 bytes:
        // keep them raw for the starfield->FO4 hook to project to FO4's 24-byte layout. Only FO76's ZNAM gets a row-length gate;
        // a %24 gate on SNAM decoded Starfield rows as `Looping Sound` and crashed the loader.
        // QUST overloads SNAM (zstring at record and alias level, uint16 in objectives); keep it raw until the pair hook drops it.
        let force_raw_bytes = (is_pack_record
            && ((in_pack_package_data && subrec_sig_str == "CNAM")
                || (after_pack_procedure_marker && subrec_sig_str == "PNAM")))
            || (is_qust_record && subrec_sig_str == "SNAM")
            // Legacy IDLE admission and lowering resolve ANAM against the source load order.
            || (is_legacy_idle && subrec_sig_str == "ANAM")
            || (is_term_record
                && !sr.data.is_empty()
                && ((subrec_sig_str == "ZNAM" && sr.data.len() % 24 == 0)
                    || (subrec_sig_str == "SNAM" && after_term_marker_model)))
            || (is_furn_record && subrec_sig_str == "SNAM" && after_furn_marker_model)
            || (is_skyrim_perk && subrec_sig_str == "DATA" && perk_entry_type == Some(2));
        let override_codec: Option<&str> = if scen_tnam_override_codec {
            Some("formid")
        } else if scen_phase_fnam_override_codec {
            Some("uint16")
        } else {
            None
        };
        let effective_codec = override_codec.or(codec);

        let perk_reference_data =
            is_perk_record && subrec_sig_str == "DATA" && matches!(perk_entry_type, Some(0 | 1));
        let value = if is_skyrim_schema && raw_record.signature.as_str() == "HAZD"
            && subrec_sig_str == "DATA" && sr.data.len() == 40 {
            let mut fields = vec![
                (interner.intern("limit"), FieldValue::Uint(u32::from_le_bytes(sr.data[..4].try_into().unwrap()).into())),
            ];
            for (index, name) in ["radius", "lifetime", "image_space_radius", "target_interval"].into_iter().enumerate() {
                let offset = (index + 1) * 4;
                fields.push((interner.intern(name), FieldValue::Float(f32::from_le_bytes(sr.data[offset..offset + 4].try_into().unwrap()))));
            }
            fields.push((interner.intern("flags"), FieldValue::Uint(u32::from_le_bytes(sr.data[20..24].try_into().unwrap()).into())));
            for (index, name) in ["spell", "light", "impact_data_set", "sound"].into_iter().enumerate() {
                let offset = 24 + index * 4;
                fields.push((interner.intern(name), decode_nullable_form_id_value(
                    u32::from_le_bytes(sr.data[offset..offset + 4].try_into().unwrap()), masters, plugin_name, interner,
                ).map_err(|error| RecordReadError::InvalidFormKey(error.to_string()))?));
            }
            FieldValue::Struct(fields)
        } else if is_skyrim_schema && raw_record.signature.as_str() == "NPC_"
            && subrec_sig_str == "PRKR" && sr.data.len() == 8 {
            FieldValue::Struct(vec![
                (interner.intern("perk"), decode_nullable_form_id_value(
                    u32::from_le_bytes(sr.data[..4].try_into().unwrap()), masters, plugin_name, interner,
                ).map_err(|error| RecordReadError::InvalidFormKey(error.to_string()))?),
                (interner.intern("rank"), FieldValue::Uint(u64::from(sr.data[4]))),
            ])
        } else if is_skyrim_perk && subrec_sig_str == "EPFD"
            && matches!(perk_parameter_type, Some(4 | 5)) && sr.data.len() == 4 {
            decode_nullable_form_id_value(u32::from_le_bytes(sr.data[..4].try_into().unwrap()),
                masters, plugin_name, interner)
                .map_err(|error| RecordReadError::InvalidFormKey(error.to_string()))?
        } else if perk_reference_data && sr.data.len() >= 4 {
            let reference = decode_nullable_form_id_value(
                u32::from_le_bytes(sr.data[..4].try_into().unwrap()),
                masters,
                plugin_name,
                interner,
            )
            .map_err(|error| RecordReadError::InvalidFormKey(error.to_string()))?;
            if sr.data.len() == 4 {
                reference
            } else {
                FieldValue::List(vec![
                    reference,
                    FieldValue::Bytes(sr.data[4..].iter().copied().collect()),
                ])
            }
        } else if is_skyrim_schema && raw_record.signature.as_str() == "LVSP"
            && subrec_sig_str == "LVLO" && sr.data.len() == 12 {
            FieldValue::Struct(vec![
                (interner.intern("level"), FieldValue::Uint(u16::from_le_bytes(sr.data[..2].try_into().unwrap()).into())),
                (interner.intern("reference"), decode_nullable_form_id_value(
                    u32::from_le_bytes(sr.data[4..8].try_into().unwrap()), masters, plugin_name, interner,
                ).map_err(|error| RecordReadError::InvalidFormKey(error.to_string()))?),
                (interner.intern("count"), FieldValue::Uint(u16::from_le_bytes(sr.data[8..10].try_into().unwrap()).into())),
            ])
        } else if is_skyrim_schema && raw_record.signature.as_str() == "IDLE"
            && subrec_sig_str == "CTDA" && sr.data.len() == 32
            && matches!(u16::from_le_bytes(sr.data[8..10].try_into().unwrap()), 579 | 596) {
            let shout = u16::from_le_bytes(sr.data[8..10].try_into().unwrap()) == 579;
            let offset = if shout { 12 } else { 16 };
            FieldValue::Struct(vec![
                (interner.intern("raw"), FieldValue::Bytes(sr.data.iter().copied().collect())),
                (interner.intern(if shout { "shout" } else { "keyword" }), decode_nullable_form_id_value(
                    u32::from_le_bytes(sr.data[offset..offset + 4].try_into().unwrap()), masters, plugin_name, interner,
                ).map_err(|error| RecordReadError::InvalidFormKey(error.to_string()))?),
            ])
        } else if matches!(raw_record.signature.as_str(), "LVLN" | "LVLC")
            && subrec_sig_str == "LVLO" && sr.data.len() == 12 {
            FieldValue::Struct(vec![
                (interner.intern("level"), FieldValue::Uint(u16::from_le_bytes(sr.data[0..2].try_into().unwrap()).into())),
                (interner.intern("unknown_u8_1"), FieldValue::Uint(sr.data[2].into())),
                (interner.intern("unknown_u8_2"), FieldValue::Uint(sr.data[3].into())),
                (interner.intern(if raw_record.signature.as_str() == "LVLC" { "creature" } else { "npc" }), decode_nullable_form_id_value(
                    u32::from_le_bytes(sr.data[4..8].try_into().unwrap()), masters, plugin_name, interner,
                ).map_err(|error| RecordReadError::InvalidFormKey(error.to_string()))?),
                (interner.intern("count"), FieldValue::Uint(u16::from_le_bytes(sr.data[8..10].try_into().unwrap()).into())),
                (interner.intern(if is_skyrim_schema || is_legacy_fallout_schema || raw_record.signature.as_str() == "LVLC" { "unknown_u8_5" } else { "chance_none" }), FieldValue::Uint(sr.data[10].into())),
                (interner.intern("unknown_u8_6"), FieldValue::Uint(sr.data[11].into())),
            ])
        } else if is_legacy_fallout_schema && subrec_sig_str == "CTDA" && matches!(sr.data.len(), 20 | 24) {
            // Older FO3/FNV rows stop before the run-on (20) or reference (24) slot; zero is Subject / none.
            let mut bytes: smallvec::SmallVec<[u8; 32]> = sr.data.iter().copied().collect();
            bytes.resize(28, 0);
            FieldValue::Bytes(bytes)
        } else if force_raw_bytes {
            let bytes: smallvec::SmallVec<[u8; 32]> = sr.data.iter().copied().collect();
            FieldValue::Bytes(bytes)
        } else {
            match effective_codec {
                None => {
                    let bytes: smallvec::SmallVec<[u8; 32]> = sr.data.iter().copied().collect();
                    FieldValue::Bytes(bytes)
                }
                Some(codec_name) => {
                    // Rewrite eligible divergent struct bytes into the target layout; the generic decode would emit the source layout, which FO4 misreads.
                    let relaid = relayout
                        .filter(|_| codec_name.starts_with("struct:"))
                        .and_then(|ctx| {
                            conv_legacy_model::struct_relayout::relayout_struct_bytes(
                                raw_record.signature.as_str(),
                                subrec_sig_str,
                                &sr.data,
                                schema,
                                raw_record.form_version,
                                ctx,
                            )
                        });
                    if let Some(bytes) = relaid {
                        FieldValue::Bytes(bytes.into_iter().collect())
                    } else {
                        match decode_subrecord(
                            raw_record.signature.as_str(),
                            subrec_sig_str,
                            codec_name,
                            &sr.data,
                            masters,
                            plugin_name,
                            localized_strings,
                            interner,
                        ) {
                            Ok(v) => v,
                            Err(DecodeError::UnknownCodec(name)) => {
                                let w = interner.intern(&format!("unknown_codec:{name}"));
                                record.warnings.push(w);
                                let bytes: smallvec::SmallVec<[u8; 32]> =
                                    sr.data.iter().copied().collect();
                                FieldValue::Bytes(bytes)
                            }
                            Err(e) => {
                                let w = interner.intern(&format!("decode_error:{e}"));
                                record.warnings.push(w);
                                FieldValue::None
                            }
                        }
                    }
                }
            }
        };

        record.fields.push(FieldEntry {
            sig: sub_sig,
            value,
        });

        if is_perk_record {
            match subrec_sig_str {
                // FO76 has a two-byte header; Skyrim and legacy Fallout use three.
                "PRKE" => {
                    perk_entry_type = (sr.data.len() == 2
                        || (is_skyrim_perk && sr.data.len() == 3)).then(|| sr.data[0]);
                    perk_parameter_type = None;
                }
                "EPFT" => perk_parameter_type = sr.data.first().copied(),
                "PRKF" => {
                    perk_entry_type = None;
                    perk_parameter_type = None;
                }
                _ => {}
            }
        }

        if is_scen_record {
            if subrec_sig_str == "HNAM" {
                in_scen_phase = !in_scen_phase;
            }
            scen_prev_sig = subrec_sig_str;
        }

        match subrec_sig_str {
            "BFCB" => in_component_run = true,
            "BFCE" => in_component_run = false,
            _ => {}
        }

        if is_term_record && subrec_sig_str == "XMRK" {
            after_term_marker_model = true;
        }

        if is_furn_record && subrec_sig_str == "XMRK" {
            after_furn_marker_model = true;
        }

        if is_pack_record {
            match subrec_sig_str {
                "PKCU" => in_pack_package_data = true,
                "XNAM" => {
                    in_pack_package_data = false;
                    after_pack_procedure_marker = true;
                }
                _ => {}
            }
        }
    }

    Ok(record)
}

/// Every EID-keyed record in a plugin handle as `(eid_sym, FormKey, SigCode)`, for seeding a `MapperState`.
pub fn collect_eid_index(
    handle_id: u64,
    _schema: &conv_legacy_model::schema::AuthoringSchema,
    interner: &StringInterner,
) -> Result<Vec<(conv_legacy_model::sym::Sym, FormKey, SigCode)>, conv_legacy_model::errors::RecordReadError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| RecordReadError::NotFound(format!("no plugin handle: {handle_id}")))?;

    let core = ensure_core_section(slot);
    drop(store);

    let mut out: Vec<(conv_legacy_model::sym::Sym, FormKey, SigCode)> =
        Vec::with_capacity(core.by_form_key.len());
    for entry in core.by_form_key.values() {
        if entry.eid.is_empty() {
            continue;
        }
        let Ok(sig) = SigCode::from_str(entry.signature.as_str()) else {
            continue;
        };
        let eid_sym = interner.intern(&entry.eid);
        out.push((eid_sym, form_key_from_index_entry(entry, interner), sig));
    }

    Ok(out)
}

/// Every record signature present in `handle_id`, sorted. Errors with `NotFound` when `handle_id` is not loaded.
pub fn source_signatures(
    handle_id: u64,
    interner: &StringInterner,
) -> Result<Vec<SigCode>, RecordReadError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| RecordReadError::NotFound(format!("no plugin handle: {handle_id}")))?;

    let core = ensure_core_section(slot);
    let mut sigs: Vec<SigCode> = core
        .by_signature_form_keys
        .keys()
        .filter_map(|k| SigCode::from_str(k.as_str()).ok())
        .collect();
    // The index is a RandomState HashMap and lstring ids follow signature order, so sort to keep the output ESM byte-reproducible.
    sigs.sort_unstable();
    drop(core);
    drop(store);

    let _ = interner;
    Ok(sigs)
}

/// Every FormKey in `handle_id` with signature `sig`. Errors with `NotFound` only when the handle is missing.
pub fn iter_form_keys_of_sig(
    handle_id: u64,
    sig: SigCode,
    interner: &StringInterner,
) -> Result<Vec<FormKey>, RecordReadError> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get_mut(&handle_id)
        .ok_or_else(|| RecordReadError::NotFound(format!("no plugin handle: {handle_id}")))?;

    let core = ensure_core_section(slot);
    let sig_key = SmolStr::new(sig.as_str());
    let out = if let Some(index_form_keys) = core.by_signature_form_keys.get(&sig_key) {
        let mut out = Vec::with_capacity(index_form_keys.len());
        for index_fk in index_form_keys {
            if let Some(entry) = core.by_form_key.get(index_fk) {
                out.push(form_key_from_index_entry(entry, interner));
            }
        }
        out
    } else {
        Vec::new()
    };

    drop(core);
    drop(store);
    Ok(out)
}

#[cfg(test)]
#[derive(Default, Debug)]
pub(crate) struct InteriorCellChildren {
    pub persistent: Vec<u32>,
    pub temporary: Vec<u32>,
}

#[cfg(test)]
/// Child-to-cell parentage exists only in group nesting, so this walks the whole tree once.
pub(crate) fn collect_interior_cell_children(
    handle_id: u64,
    cell_object_ids: &rustc_hash::FxHashSet<u32>,
) -> Result<rustc_hash::FxHashMap<u32, InteriorCellChildren>, RecordReadError> {
    const CELL_CHILD_GROUP: i32 = 6;
    const PERSISTENT_GROUP: i32 = 8;
    const TEMPORARY_GROUP: i32 = 9;

    let store = plugin_handle_store_ref().lock().unwrap();
    let slot = store
        .get(&handle_id)
        .ok_or_else(|| RecordReadError::NotFound(format!("no plugin handle: {handle_id}")))?;

    fn walk(
        items: &[ParsedItem],
        set: &rustc_hash::FxHashSet<u32>,
        out: &mut rustc_hash::FxHashMap<u32, InteriorCellChildren>,
    ) {
        for item in items {
            let ParsedItem::Group(group) = item else {
                continue;
            };
            if group.group_type == CELL_CHILD_GROUP {
                let cell_obj = u32::from_le_bytes(group.label) & 0x00FF_FFFF;
                if set.contains(&cell_obj) {
                    let entry = out.entry(cell_obj).or_default();
                    for section_item in &group.children {
                        let ParsedItem::Group(section) = section_item else {
                            continue;
                        };
                        let bucket = match section.group_type {
                            PERSISTENT_GROUP => &mut entry.persistent,
                            TEMPORARY_GROUP => &mut entry.temporary,
                            _ => continue,
                        };
                        for child in &section.children {
                            if let ParsedItem::Record(record) = child {
                                bucket.push(record.form_id & 0x00FF_FFFF);
                            }
                        }
                    }
                }
            }
            walk(&group.children, set, out);
        }
    }

    let mut out = rustc_hash::FxHashMap::default();
    walk(&slot.parsed.root_items, cell_object_ids, &mut out);
    Ok(out)
}

pub(crate) fn form_key_from_index_entry(
    entry: &esp_authoring_core::plugin_runtime::RecordIndexEntry,
    interner: &StringInterner,
) -> FormKey {
    FormKey {
        local: entry.object_id,
        plugin: interner.intern(entry.master_plugin.as_ref()),
    }
}

pub(crate) fn decode_subrecord(
    record_sig: &str,
    subrecord_sig: &str,
    codec: &str,
    data: &[u8],
    masters: &[String],
    plugin_name: &str,
    localized_strings: Option<&LocalizedStringsState>,
    interner: &StringInterner,
) -> Result<FieldValue, DecodeError> {
    match codec {
        "zstring" => {
            let s = decode_zstring(data)?;
            Ok(FieldValue::String(interner.intern(&s)))
        }
        "lstring" => {
            // A localized lstring is a u32 string-table id resolved to text (the numeric id if the table is unavailable); otherwise a zstring.
            if data.len() == 4 {
                if let Some(strings) = localized_strings {
                    let id = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                    if id == 0 {
                        return Ok(FieldValue::String(interner.intern("")));
                    }
                    if let Some(text) = resolve_localized_string(strings, id) {
                        return Ok(FieldValue::String(interner.intern(&text)));
                    }
                    return Ok(FieldValue::Uint(id as u64));
                }
            }
            let s = decode_zstring(data)?;
            Ok(FieldValue::String(interner.intern(&s)))
        }
        "bool" => {
            if data.is_empty() {
                return Ok(FieldValue::None);
            }
            Ok(FieldValue::Bool(data[0] != 0))
        }
        "int8" => {
            expect_at_least(data, 1)?;
            Ok(FieldValue::Int(data[0] as i8 as i64))
        }
        "uint8" => {
            expect_at_least(data, 1)?;
            Ok(FieldValue::Uint(data[0] as u64))
        }
        "int16" => {
            expect_at_least(data, 2)?;
            Ok(FieldValue::Int(
                i16::from_le_bytes([data[0], data[1]]) as i64
            ))
        }
        "uint16" => {
            expect_at_least(data, 2)?;
            Ok(FieldValue::Uint(
                u16::from_le_bytes([data[0], data[1]]) as u64
            ))
        }
        "int32" => {
            expect_at_least(data, 4)?;
            Ok(FieldValue::Int(
                i32::from_le_bytes([data[0], data[1], data[2], data[3]]) as i64,
            ))
        }
        "uint32" => {
            expect_at_least(data, 4)?;
            Ok(FieldValue::Uint(
                u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as u64,
            ))
        }
        "int64" => {
            expect_at_least(data, 8)?;
            Ok(FieldValue::Int(i64::from_le_bytes(
                data[..8].try_into().unwrap(),
            )))
        }
        "uint64" => {
            expect_at_least(data, 8)?;
            Ok(FieldValue::Uint(u64::from_le_bytes(
                data[..8].try_into().unwrap(),
            )))
        }
        "float32" => {
            expect_at_least(data, 4)?;
            Ok(FieldValue::Float(f32::from_le_bytes([
                data[0], data[1], data[2], data[3],
            ])))
        }
        "formid" => {
            expect_at_least(data, 4)?;
            let raw = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
            if raw == 0 {
                return Ok(FieldValue::None);
            }
            let fk_str = resolve_form_id(raw, masters, plugin_name);
            if fk_str.is_empty() {
                return Ok(FieldValue::None);
            }
            match parse_form_key_str(&fk_str, interner) {
                Some((_, fk)) => Ok(FieldValue::FormKey(fk)),
                None => Err(DecodeError::UnresolvableFormId(raw)),
            }
        }
        "formid_array" => {
            if data.len() % 4 != 0 {
                let bytes: smallvec::SmallVec<[u8; 32]> = data.iter().copied().collect();
                return Ok(FieldValue::Bytes(bytes));
            }

            let mut items = Vec::with_capacity(data.len() / 4);
            for chunk in data.chunks_exact(4) {
                let raw = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if raw == 0 {
                    items.push(FieldValue::None);
                    continue;
                }
                let fk_str = resolve_form_id(raw, masters, plugin_name);
                if fk_str.is_empty() {
                    continue;
                }
                match parse_form_key_str(&fk_str, interner) {
                    Some((_, fk)) => items.push(FieldValue::FormKey(fk)),
                    None => return Err(DecodeError::UnresolvableFormId(raw)),
                }
            }
            Ok(FieldValue::List(items))
        }
        "struct:I,I" if record_sig == "IDLE" && subrecord_sig == "ANAM" && data.len() == 8 => {
            // FO76 can reuse a FO4 IDLE's numeric ID for a different action; raw bytes lose the ownership that tells those trees apart.
            let mut fields = Vec::with_capacity(2);
            for (name, bytes) in ["Parent", "Previous"].into_iter().zip(data.chunks_exact(4)) {
                let raw = u32::from_le_bytes(bytes.try_into().unwrap());
                fields.push((
                    interner.intern(name),
                    decode_nullable_form_id_value(raw, masters, plugin_name, interner)?,
                ));
            }
            Ok(FieldValue::Struct(fields))
        }
        "array_struct:I,I,I" if record_sig == "REGN" && subrecord_sig == "RDWT" => {
            decode_regn_rdwt(data, masters, plugin_name, interner)
        }
        "array_struct:I,I,I" if record_sig == "COBJ" && subrecord_sig == "FVPA" => {
            decode_cobj_fvpa(data, masters, plugin_name, interner)
        }
        "array_struct:I,I,I" if record_sig == "LCTN" && subrecord_sig == "LCUN" => {
            decode_lctn_lcun(data, masters, plugin_name, interner)
        }
        "array_struct:I,I,B,B,B,B" if record_sig == "LCTN" && subrecord_sig == "LCEP" => {
            decode_lctn_lcep(data, masters, plugin_name, interner)
        }
        "array_struct:I,I,I" if record_sig == "LVLI" && subrecord_sig == "LLKC" => {
            decode_lvli_llkc_fo76(data, masters, plugin_name, interner)
        }
        "array_struct:I,I" if record_sig == "LVLI" && subrecord_sig == "LLKC" => {
            decode_lvli_llkc_fo4(data, masters, plugin_name, interner)
        }
        "struct:I,I,f" if record_sig == "SHOU" && subrecord_sig == "SNAM" && data.len() == 12 => {
            Ok(FieldValue::Struct(vec![
                (interner.intern("word"), decode_nullable_form_id_value(u32::from_le_bytes(data[0..4].try_into().unwrap()), masters, plugin_name, interner)?),
                (interner.intern("spell"), decode_nullable_form_id_value(u32::from_le_bytes(data[4..8].try_into().unwrap()), masters, plugin_name, interner)?),
                (interner.intern("recovery_time"), FieldValue::Float(f32::from_le_bytes(data[8..12].try_into().unwrap()))),
            ]))
        }
        other if other.starts_with("struct:") => {
            if record_sig == "REGN"
                && subrecord_sig == "RDOT"
                && (data.len() % 74 == 0 || data.len() % 76 == 0)
                && let Some(value) =
                    crate::fo76_rdot::decode_fo76_regn_rdot(data, masters, plugin_name, interner)
            {
                return Ok(value);
            }
            let bytes: smallvec::SmallVec<[u8; 32]> = data.iter().copied().collect();
            Ok(FieldValue::Bytes(bytes))
        }
        other => Err(DecodeError::UnknownCodec(other.to_string())),
    }
}

const REGN_RDWT_ROW_LEN: usize = 12;

fn decode_regn_rdwt(
    data: &[u8],
    masters: &[String],
    plugin_name: &str,
    interner: &StringInterner,
) -> Result<FieldValue, DecodeError> {
    if data.len() % REGN_RDWT_ROW_LEN != 0 {
        let bytes: smallvec::SmallVec<[u8; 32]> = data.iter().copied().collect();
        return Ok(FieldValue::Bytes(bytes));
    }

    let weather_sym = interner.intern("WeatherTypesWeather");
    let chance_sym = interner.intern("WeatherTypesChance");
    let global_sym = interner.intern("WeatherTypesGlobal");
    let mut rows = Vec::with_capacity(data.len() / REGN_RDWT_ROW_LEN);
    for row in data.chunks_exact(REGN_RDWT_ROW_LEN) {
        let raw_weather = u32::from_le_bytes(row[0..4].try_into().unwrap());
        let chance = u32::from_le_bytes(row[4..8].try_into().unwrap());
        let raw_global = u32::from_le_bytes(row[8..12].try_into().unwrap());

        rows.push(FieldValue::Struct(vec![
            (
                weather_sym,
                decode_nullable_form_id_value(raw_weather, masters, plugin_name, interner)?,
            ),
            (chance_sym, FieldValue::Uint(chance as u64)),
            (
                global_sym,
                decode_nullable_form_id_value(raw_global, masters, plugin_name, interner)?,
            ),
        ]));
    }

    Ok(FieldValue::List(rows))
}

const COBJ_FVPA_FO76_ROW_LEN: usize = 12;

/// FO76 COBJ `FVPA` rows are `I,I,I` (component, count, curve_table); FO4 rows are `I,I`. Decodes to
/// `{component, count}` structs and drops curve_table; the raw struct-FK remap would mis-stride the rows.
fn decode_cobj_fvpa(
    data: &[u8],
    masters: &[String],
    plugin_name: &str,
    interner: &StringInterner,
) -> Result<FieldValue, DecodeError> {
    if data.is_empty() || data.len() % COBJ_FVPA_FO76_ROW_LEN != 0 {
        let bytes: smallvec::SmallVec<[u8; 32]> = data.iter().copied().collect();
        return Ok(FieldValue::Bytes(bytes));
    }

    let component_sym = interner.intern("components_component");
    let count_sym = interner.intern("components_count");
    let mut rows = Vec::with_capacity(data.len() / COBJ_FVPA_FO76_ROW_LEN);
    for row in data.chunks_exact(COBJ_FVPA_FO76_ROW_LEN) {
        let raw_component = u32::from_le_bytes(row[0..4].try_into().unwrap());
        let count = u32::from_le_bytes(row[4..8].try_into().unwrap());
        rows.push(FieldValue::Struct(vec![
            (
                component_sym,
                decode_nullable_form_id_value(raw_component, masters, plugin_name, interner)?,
            ),
            (count_sym, FieldValue::Uint(count as u64)),
        ]));
    }

    Ok(FieldValue::List(rows))
}

const LCTN_LCEP_ROW_LEN: usize = 12; // I,I,B,B,B,B
const LCTN_LCUN_ROW_LEN: usize = 12; // I,I,I

/// FO76 LCTN `LCEP` rows are `I,I,B,B,B,B` (Ref FK, EnableParent FK, flags + 3 unknown bytes), same as FO4; the generic
/// decoder skips `array_struct:`, so both FormKeys would miss the 00 to 07 remap. Field names must match the FO4 schema
/// ids or `normalize_struct_pairs` drops them, and the 4 trailing bytes stay separate `Uint` fields or 12-byte rows collapse to 8.
fn decode_lctn_lcep(
    data: &[u8],
    masters: &[String],
    plugin_name: &str,
    interner: &StringInterner,
) -> Result<FieldValue, DecodeError> {
    decode_lctn_enable_parent_rows(
        data,
        masters,
        plugin_name,
        interner,
        "master_enable_parent_references_ref",
        "master_enable_parent_references_enable_parent",
        "master_enable_parent_references_flags",
    )
}

/// Shared decoder for LCEP (`master_*`) and ACEP (`added_*`): same layout, different schema field-id prefix.
fn decode_lctn_enable_parent_rows(
    data: &[u8],
    masters: &[String],
    plugin_name: &str,
    interner: &StringInterner,
    ref_id: &str,
    parent_id: &str,
    flags_id: &str,
) -> Result<FieldValue, DecodeError> {
    if data.is_empty() || data.len() % LCTN_LCEP_ROW_LEN != 0 {
        let bytes: smallvec::SmallVec<[u8; 32]> = data.iter().copied().collect();
        return Ok(FieldValue::Bytes(bytes));
    }
    let ref_sym = interner.intern(ref_id);
    let parent_sym = interner.intern(parent_id);
    let flags_sym = interner.intern(flags_id);
    // These trailing-byte field ids are shared across record types; normalize matches them within this subrecord's field list.
    let u8_3_sym = interner.intern("unknown_u8_3");
    let u8_4_sym = interner.intern("unknown_u8_4");
    let u8_5_sym = interner.intern("unknown_u8_5");
    let mut rows = Vec::with_capacity(data.len() / LCTN_LCEP_ROW_LEN);
    for row in data.chunks_exact(LCTN_LCEP_ROW_LEN) {
        let raw_ref = u32::from_le_bytes(row[0..4].try_into().unwrap());
        let raw_parent = u32::from_le_bytes(row[4..8].try_into().unwrap());
        rows.push(FieldValue::Struct(vec![
            (
                ref_sym,
                decode_nullable_form_id_value(raw_ref, masters, plugin_name, interner)?,
            ),
            (
                parent_sym,
                decode_nullable_form_id_value(raw_parent, masters, plugin_name, interner)?,
            ),
            (flags_sym, FieldValue::Uint(u64::from(row[8]))),
            (u8_3_sym, FieldValue::Uint(u64::from(row[9]))),
            (u8_4_sym, FieldValue::Uint(u64::from(row[10]))),
            (u8_5_sym, FieldValue::Uint(u64::from(row[11]))),
        ]));
    }
    Ok(FieldValue::List(rows))
}

/// FO76 LCTN `LCUN` rows are `I,I,I` (NPC FK, ActorRef FK, Location FK), same as FO4; decoded to Structs so the FormKeys are remapped.
fn decode_lctn_lcun(
    data: &[u8],
    masters: &[String],
    plugin_name: &str,
    interner: &StringInterner,
) -> Result<FieldValue, DecodeError> {
    if data.is_empty() || data.len() % LCTN_LCUN_ROW_LEN != 0 {
        let bytes: smallvec::SmallVec<[u8; 32]> = data.iter().copied().collect();
        return Ok(FieldValue::Bytes(bytes));
    }
    let npc_sym = interner.intern("master_unique_npcs_npc");
    let actor_sym = interner.intern("master_unique_npcs_actor_ref");
    let loc_sym = interner.intern("master_unique_npcs_location");
    let mut rows = Vec::with_capacity(data.len() / LCTN_LCUN_ROW_LEN);
    for row in data.chunks_exact(LCTN_LCUN_ROW_LEN) {
        let raw_npc = u32::from_le_bytes(row[0..4].try_into().unwrap());
        let raw_actor = u32::from_le_bytes(row[4..8].try_into().unwrap());
        let raw_loc = u32::from_le_bytes(row[8..12].try_into().unwrap());
        rows.push(FieldValue::Struct(vec![
            (
                npc_sym,
                decode_nullable_form_id_value(raw_npc, masters, plugin_name, interner)?,
            ),
            (
                actor_sym,
                decode_nullable_form_id_value(raw_actor, masters, plugin_name, interner)?,
            ),
            (
                loc_sym,
                decode_nullable_form_id_value(raw_loc, masters, plugin_name, interner)?,
            ),
        ]));
    }
    Ok(FieldValue::List(rows))
}

const LVLI_LLKC_FO76_ROW_LEN: usize = 12; // I,I,I
const LVLI_LLKC_FO4_ROW_LEN: usize = 8; // I,I

/// FO76 LVLI `LLKC` rows are `I,I,I` (keyword FK, chance, curve_table FK); FO4 has no per-keyword curve table.
/// Decodes to `(keyword, chance)` structs and drops curve_table (like `decode_cobj_fvpa`). Field names must match
/// the FO4 LLKC schema ids, or `target_normalize::normalize_struct_pairs` drops them and corrupts the row stride.
fn decode_lvli_llkc_fo76(
    data: &[u8],
    masters: &[String],
    plugin_name: &str,
    interner: &StringInterner,
) -> Result<FieldValue, DecodeError> {
    if data.is_empty() || data.len() % LVLI_LLKC_FO76_ROW_LEN != 0 {
        let bytes: smallvec::SmallVec<[u8; 32]> = data.iter().copied().collect();
        return Ok(FieldValue::Bytes(bytes));
    }
    let keyword_sym = interner.intern("filter_keyword_chances_keyword");
    let chance_sym = interner.intern("filter_keyword_chances_chance");
    let mut rows = Vec::with_capacity(data.len() / LVLI_LLKC_FO76_ROW_LEN);
    for row in data.chunks_exact(LVLI_LLKC_FO76_ROW_LEN) {
        let raw_keyword = u32::from_le_bytes(row[0..4].try_into().unwrap());
        let chance = u32::from_le_bytes(row[4..8].try_into().unwrap());
        rows.push(FieldValue::Struct(vec![
            (
                keyword_sym,
                decode_nullable_form_id_value(raw_keyword, masters, plugin_name, interner)?,
            ),
            (chance_sym, FieldValue::Uint(chance as u64)),
        ]));
    }
    Ok(FieldValue::List(rows))
}

fn decode_lvli_llkc_fo4(
    data: &[u8],
    masters: &[String],
    plugin_name: &str,
    interner: &StringInterner,
) -> Result<FieldValue, DecodeError> {
    if data.is_empty() || data.len() % LVLI_LLKC_FO4_ROW_LEN != 0 {
        let bytes: smallvec::SmallVec<[u8; 32]> = data.iter().copied().collect();
        return Ok(FieldValue::Bytes(bytes));
    }
    let keyword_sym = interner.intern("filter_keyword_chances_keyword");
    let chance_sym = interner.intern("filter_keyword_chances_chance");
    let mut rows = Vec::with_capacity(data.len() / LVLI_LLKC_FO4_ROW_LEN);
    for row in data.chunks_exact(LVLI_LLKC_FO4_ROW_LEN) {
        let raw_keyword = u32::from_le_bytes(row[0..4].try_into().unwrap());
        let chance = u32::from_le_bytes(row[4..8].try_into().unwrap());
        rows.push(FieldValue::Struct(vec![
            (
                keyword_sym,
                decode_nullable_form_id_value(raw_keyword, masters, plugin_name, interner)?,
            ),
            (chance_sym, FieldValue::Uint(chance as u64)),
        ]));
    }
    Ok(FieldValue::List(rows))
}

fn decode_nullable_form_id_value(
    raw: u32,
    masters: &[String],
    plugin_name: &str,
    interner: &StringInterner,
) -> Result<FieldValue, DecodeError> {
    if raw == 0 {
        return Ok(FieldValue::Uint(0));
    }
    let fk_str = resolve_form_id(raw, masters, plugin_name);
    if fk_str.is_empty() {
        return Ok(FieldValue::Uint(0));
    }
    parse_form_key_str(&fk_str, interner)
        .map(|(_, fk)| FieldValue::FormKey(fk))
        .ok_or(DecodeError::UnresolvableFormId(raw))
}

fn resolve_localized_string(strings: &LocalizedStringsState, string_id: u32) -> Option<String> {
    let default_language = strings.default_language.trim();
    if !default_language.is_empty() {
        if let Some(text) = strings.resolve(default_language, string_id) {
            return Some(text);
        }
    }
    if default_language != "en" {
        if let Some(text) = strings.resolve("en", string_id) {
            return Some(text);
        }
    }
    for language in strings.language_codes() {
        if let Some(text) = strings.resolve(&language, string_id) {
            return Some(text);
        }
    }
    None
}

fn decode_zstring(data: &[u8]) -> Result<String, DecodeError> {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    Ok(conv_core::legacy_text::decode(&data[..end]).into_owned())
}

fn expect_at_least(data: &[u8], n: usize) -> Result<(), DecodeError> {
    if data.len() < n {
        Err(DecodeError::Truncated {
            expected: n,
            got: data.len(),
        })
    } else {
        Ok(())
    }
}

fn resolve_form_id(raw: u32, masters: &[String], plugin_name: &str) -> String {
    if raw == 0 {
        return String::new();
    }
    let master_index = ((raw >> 24) & 0xFF) as usize;
    let object_id = raw & 0x00FF_FFFF;
    let own_index = masters.len();
    let plugin = if master_index < masters.len() {
        masters[master_index].as_str()
    } else if master_index == own_index || master_index == 0xFF {
        plugin_name
    } else {
        plugin_name
    };
    format!("{plugin}:{object_id:06X}")
}

/// Accepts "Plugin:XXXXXX" or "XXXXXX@Plugin". The returned string is the trimmed plugin name.
pub(crate) fn parse_form_key_str(s: &str, interner: &StringInterner) -> Option<(String, FormKey)> {
    if let Some((plugin, hex)) = s.rsplit_once(':') {
        if let Ok(local) = u32::from_str_radix(hex.trim(), 16) {
            let plugin = plugin.trim().to_string();
            let sym = interner.intern(&plugin);
            return Some((plugin, FormKey { local, plugin: sym }));
        }
    }
    if let Some((hex, plugin)) = s.split_once('@') {
        if let Ok(local) = u32::from_str_radix(hex.trim(), 16) {
            let plugin = plugin.trim().to_string();
            let sym = interner.intern(&plugin);
            return Some((plugin, FormKey { local, plugin: sym }));
        }
    }
    None
}

fn parse_form_key_from_render(
    render: &str,
    interner: &StringInterner,
) -> Result<FormKey, RecordReadError> {
    parse_form_key_str(render, interner)
        .map(|(_, fk)| fk)
        .ok_or_else(|| RecordReadError::InvalidFormKey(render.to_string()))
}

/// Renders a FormKey as the "Plugin:XXXXXX" string `read_record` accepts; empty when the plugin `Sym` cannot be resolved.
pub fn form_key_to_read_str(fk: &FormKey, interner: &StringInterner) -> String {
    match interner.resolve(fk.plugin) {
        Some(plugin) => format!("{plugin}:{:06X}", fk.local),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use esp_authoring_core::plugin_runtime::ParsedSubrecord;

    fn parsed_subrecord(signature: &str, data: Vec<u8>) -> ParsedSubrecord {
        ParsedSubrecord {
            signature: SmolStr::new(signature),
            data: Bytes::from(data),
            semantic_type: None,
        }
    }

    #[test]
    fn perk_effect_references_decode_with_their_master_and_keep_quest_stage_bytes() {
        let interner = StringInterner::new();
        let schema = AuthoringSchema::for_game("fo76").unwrap();
        let key = FormKey {
            local: 0x800,
            plugin: interner.intern("Cards.esm"),
        };
        let record = ParsedRecord {
            signature: "PERK".into(),
            form_id: 0x01000800,
            flags: 0,
            version_control: 0,
            form_version: Some(209),
            version2: None,
            subrecords: vec![
                parsed_subrecord("DATA", vec![1, 0, 1]),
                parsed_subrecord("PRKE", vec![1, 0]),
                parsed_subrecord("DATA", 0x01000801u32.to_le_bytes().to_vec()),
                parsed_subrecord("PRKF", vec![]),
                parsed_subrecord("PRKE", vec![0, 0]),
                parsed_subrecord("DATA", vec![2, 8, 0, 0, 20, 0, 0, 0]),
                parsed_subrecord("PRKF", vec![]),
                parsed_subrecord("PRKE", vec![2, 0]),
                parsed_subrecord("DATA", vec![14, 9, 2, 0]),
                parsed_subrecord("PRKF", vec![]),
            ],
            raw_payload: None,
            parse_error: None,
        };
        let decoded = decode_record_from_parsed(
            &record,
            &key,
            &schema,
            &["Base.esm".into()],
            "Cards.esm",
            None,
            false,
            &interner,
        )
        .unwrap();
        assert_eq!(
            decoded.fields[2].value,
            FieldValue::FormKey(FormKey {
                local: 0x801,
                plugin: key.plugin
            })
        );
        assert_eq!(
            decoded.fields[5].value,
            FieldValue::List(vec![
                FieldValue::FormKey(FormKey {
                    local: 0x802,
                    plugin: interner.intern("Base.esm")
                }),
                FieldValue::Bytes([20, 0, 0, 0].into_iter().collect()),
            ])
        );
        assert_eq!(
            decoded.fields[8].value,
            FieldValue::Bytes([14, 9, 2, 0].into_iter().collect())
        );
    }

    fn indexed_test_handle(masters: Vec<String>, records: Vec<ParsedRecord>) -> u64 {
        use esp_authoring_core::plugin_runtime::{ensure_records_section, plugin_handle_new_no_py};

        let handle = plugin_handle_new_no_py("Source.esm", Some("fo76"));
        let mut store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get_mut(&handle).expect("test handle");
        slot.parsed.header.masters = masters;
        slot.parsed.root_items = records.into_iter().map(ParsedItem::Record).collect();
        let _ = ensure_core_section(slot);
        let _ = ensure_records_section(slot);
        handle
    }

    fn indexed_test_record(form_id: u32, editor_id: &str) -> ParsedRecord {
        let mut eid = editor_id.as_bytes().to_vec();
        eid.push(0);
        ParsedRecord {
            signature: SmolStr::new_static("MISC"),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: Some(1),
            subrecords: vec![parsed_subrecord("EDID", eid)],
            raw_payload: None,
            parse_error: None,
        }
    }

    #[test]
    fn eager_reads_prime_records_from_core_without_a_second_locator() {
        use esp_authoring_core::plugin_runtime::{
            ensure_form_id_paths_section, plugin_handle_close_native,
            plugin_handle_debug_section_loaded_native, plugin_handle_new_no_py,
        };

        let interner = StringInterner::new();
        let fk = FormKey {
            local: 0x100,
            plugin: interner.intern("Source.esm"),
        };
        let schema = AuthoringSchema::for_game("fo76").unwrap();
        for existing_paths in [false, true] {
            for batch_read in [false, true] {
                let handle = plugin_handle_new_no_py("Source.esm", Some("fo76"));
                let paths = {
                    let mut store = plugin_handle_store_ref().lock().unwrap();
                    let slot = store.get_mut(&handle).unwrap();
                    slot.parsed.root_items =
                        vec![ParsedItem::Record(indexed_test_record(0x100, "First"))];
                    ensure_core_section(slot);
                    existing_paths.then(|| ensure_form_id_paths_section(slot))
                };
                assert!(!plugin_handle_debug_section_loaded_native(handle, "records").unwrap());

                if batch_read {
                    let batch = snapshot_records_by_form_keys(handle, &[fk], &interner).unwrap();
                    assert_eq!(batch.records.len(), 1);
                    assert_eq!(batch.records[0].raw_record.form_id, 0x100);
                } else {
                    let decoded =
                        read_record_relayout_by_form_key(handle, &fk, &schema, &interner, None)
                            .unwrap();
                    assert_eq!(
                        decoded.eid.and_then(|eid| interner.resolve(eid)),
                        Some("First")
                    );
                }
                assert!(plugin_handle_debug_section_loaded_native(handle, "records").unwrap());
                assert!(!plugin_handle_debug_section_loaded_native(handle, "locator").unwrap());
                let missing = FormKey { local: 0x999, ..fk };
                assert!(matches!(
                    read_record_relayout_by_form_key(handle, &missing, &schema, &interner, None),
                    Err(RecordReadError::NotFound(_))
                ));
                assert!(matches!(
                    snapshot_records_by_form_keys(handle, &[fk, missing], &interner),
                    Err(RecordReadError::NotFound(_))
                ));
                assert!(!plugin_handle_debug_section_loaded_native(handle, "locator").unwrap());
                if let Some(paths) = paths {
                    let store = plugin_handle_store_ref().lock().unwrap();
                    let (_, records) = store[&handle]
                        .cached_unique_core_records_sections()
                        .unwrap();
                    assert!(Arc::ptr_eq(&paths.by_form_id, &records.locator));
                }
                assert!(plugin_handle_close_native(handle));
            }
        }
    }

    #[test]
    fn eager_reads_release_an_existing_redundant_locator() {
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_close_native, plugin_handle_debug_section_loaded_native,
        };

        let interner = StringInterner::new();
        let fk = FormKey {
            local: 0x100,
            plugin: interner.intern("Source.esm"),
        };
        let schema = AuthoringSchema::for_game("fo76").unwrap();
        for batch_read in [false, true] {
            let handle = indexed_test_handle(
                Vec::new(),
                vec![
                    indexed_test_record(0x100, "First"),
                    indexed_test_record(0x100, "Duplicate"),
                    indexed_test_record(0x101, "Unique"),
                ],
            );
            let retained_locator = {
                let mut store = plugin_handle_store_ref().lock().unwrap();
                ensure_locator_section(store.get_mut(&handle).unwrap())
            };
            assert!(plugin_handle_debug_section_loaded_native(handle, "locator").unwrap());
            if batch_read {
                let batch = snapshot_records_by_form_keys(handle, &[fk], &interner).unwrap();
                assert_eq!(batch.records[0].raw_record.form_id, 0x100);
            } else {
                let decoded =
                    read_record_relayout_by_form_key(handle, &fk, &schema, &interner, None)
                        .unwrap();
                assert_eq!(
                    decoded.eid.and_then(|eid| interner.resolve(eid)),
                    Some("First")
                );
            }
            assert!(!plugin_handle_debug_section_loaded_native(handle, "locator").unwrap());
            assert_eq!(Arc::strong_count(&retained_locator), 1);
            assert_eq!(retained_locator.by_form_key.len(), 2);
            let unique = FormKey { local: 0x101, ..fk };
            let decoded =
                read_record_relayout_by_form_key(handle, &unique, &schema, &interner, None)
                    .unwrap();
            assert_eq!(
                decoded.eid.and_then(|eid| interner.resolve(eid)),
                Some("Unique")
            );
            assert!(!plugin_handle_debug_section_loaded_native(handle, "locator").unwrap());
            assert!(plugin_handle_close_native(handle));
        }
    }

    #[test]
    fn duplicate_normalized_form_key_falls_back_to_first_locator_record() {
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_close_native, plugin_handle_debug_section_loaded_native,
        };

        let handle = indexed_test_handle(
            vec!["Master.esm".to_string(), "master.ESM".to_string()],
            vec![
                indexed_test_record(0x0000_0100, "First"),
                indexed_test_record(0x0100_0100, "Second"),
            ],
        );
        let interner = StringInterner::new();
        let fk = FormKey {
            local: 0x100,
            plugin: interner.intern("Master.esm"),
        };
        let schema = AuthoringSchema::for_game("fo76").expect("fo76 schema");

        let decoded = read_record_relayout_by_form_key(handle, &fk, &schema, &interner, None)
            .expect("locator fallback read");
        assert_eq!(
            decoded.eid.and_then(|eid| interner.resolve(eid)),
            Some("First")
        );
        assert!(plugin_handle_debug_section_loaded_native(handle, "locator").unwrap());
        let batch = snapshot_records_by_form_keys(handle, &[fk], &interner).unwrap();
        assert_eq!(batch.records.len(), 1);
        assert_eq!(batch.records[0].raw_record.form_id, 0x0000_0100);
        assert!(plugin_handle_close_native(handle));
    }

    #[test]
    fn idle_anchors_distinguish_master_and_self_and_preserve_malformed_bytes() {
        let interner = StringInterner::new();
        let masters = vec!["Fallout4.esm".to_string()];
        let payload = [0x0009_F152_u32.to_le_bytes(), 0x0109_F152_u32.to_le_bytes()].concat();
        let value = decode_subrecord(
            "IDLE",
            "ANAM",
            "struct:I,I",
            &payload,
            &masters,
            "Test.esp",
            None,
            &interner,
        )
        .unwrap();
        let FieldValue::Struct(fields) = value else {
            panic!("IDLE anchors must retain their source ownership");
        };
        assert_eq!(
            field_value(&fields, &interner, "Parent"),
            &FieldValue::FormKey(FormKey::parse("09F152@Fallout4.esm", &interner).unwrap()),
        );
        assert_eq!(
            field_value(&fields, &interner, "Previous"),
            &FieldValue::FormKey(FormKey::parse("09F152@Test.esp", &interner).unwrap()),
        );
        for size in [0, 4, 7, 9, 12] {
            let payload = vec![0x42; size];
            let value = decode_subrecord(
                "IDLE",
                "ANAM",
                "struct:I,I",
                &payload,
                &masters,
                "Test.esp",
                None,
                &interner,
            )
            .unwrap();
            assert_eq!(value, FieldValue::Bytes(payload.into_iter().collect()));
        }
    }

    #[test]
    fn skyrim_shout_action_condition_keeps_override_master_context() {
        let interner = StringInterner::new();
        let schema = AuthoringSchema::for_game("skyrimse").unwrap();
        let masters = vec!["Skyrim.esm".into(), "Other.esm".into()];
        let fk = FormKey::parse("05A305@Skyrim.esm", &interner).unwrap();
        for (raw, plugin) in [(0x0004_DBA5_u32, "Skyrim.esm"), (0x0104_DBA5, "Other.esm"), (0x0204_DBA5, "Patch.esp")] {
            let mut condition = vec![0_u8; 32];
            condition[4..8].copy_from_slice(&1.0_f32.to_le_bytes());
            condition[8..10].copy_from_slice(&579_u16.to_le_bytes());
            condition[12..16].copy_from_slice(&raw.to_le_bytes());
            let raw_record = ParsedRecord {
                signature: SmolStr::new_static("IDLE"), form_id: 0x05A305, flags: 0,
                version_control: 0, form_version: Some(44), version2: Some(0),
                subrecords: vec![parsed_subrecord("CTDA", condition.clone())],
                raw_payload: None, parse_error: None,
            };
            let record = decode_record_from_parsed(&raw_record, &fk, &schema, &masters, "Patch.esp", None, false, &interner).unwrap();
            let FieldValue::Struct(fields) = &record.fields[0].value else { panic!("missing source action condition provenance"); };
            assert_eq!(field_value(fields, &interner, "raw"), &FieldValue::Bytes(condition.into_iter().collect()));
            assert_eq!(field_value(fields, &interner, "shout"), &FieldValue::FormKey(FormKey { local: 0x4DBA5, plugin: interner.intern(plugin) }));
        }
    }

    #[test]
    fn skyrim_leveled_template_entries_keep_override_master_context() {
        let interner = StringInterner::new();
        let schema = AuthoringSchema::for_game("skyrimse").unwrap();
        let masters = vec!["Skyrim.esm".into(), "Dawnguard.esm".into()];
        let key = FormKey::parse("000900@Skyrim.esm", &interner).unwrap();
        for (raw, plugin) in [(0x0000_0800_u32, "Skyrim.esm"), (0x0100_0800, "Dawnguard.esm"), (0x0200_0800, "Patch.esp")] {
            let mut payload = vec![0; 12];
            payload[..2].copy_from_slice(&12_u16.to_le_bytes());
            payload[4..8].copy_from_slice(&raw.to_le_bytes());
            payload[8..10].copy_from_slice(&2_u16.to_le_bytes());
            let parsed = ParsedRecord {
                signature: SmolStr::new_static("LVLN"), form_id: key.local, flags: 0,
                version_control: 0, form_version: Some(44), version2: Some(0),
                subrecords: vec![parsed_subrecord("LVLO", payload)], raw_payload: None, parse_error: None,
            };
            let record = decode_record_from_parsed(&parsed, &key, &schema, &masters, "Patch.esp", None, false, &interner).unwrap();
            let FieldValue::Struct(fields) = &record.fields[0].value else { panic!("untyped leveled template") };
            assert_eq!(field_value(fields, &interner, "npc"), &FieldValue::FormKey(FormKey { local: 0x800, plugin: interner.intern(plugin) }));
            assert_eq!(field_value(fields, &interner, "level"), &FieldValue::Uint(12));
            assert_eq!(field_value(fields, &interner, "count"), &FieldValue::Uint(2));
        }
    }

    #[test]
    fn fo4_term_distinguishes_sound_from_marker_snam_by_position() {
        let mut marker_parameters = Vec::new();
        marker_parameters.extend_from_slice(&1.0_f32.to_le_bytes());
        marker_parameters.extend_from_slice(&(-59.0_f32).to_le_bytes());
        marker_parameters.extend_from_slice(&1.0_f32.to_le_bytes());
        marker_parameters.extend_from_slice(&0.0_f32.to_le_bytes());
        marker_parameters.extend_from_slice(&0_u32.to_le_bytes());
        marker_parameters.extend_from_slice(&[0xFF, 1, 0, 0]);

        // The last case is Starfield's 28-byte stride; a %24 gate sent it down FO4's `Looping Sound` SNAM def.
        for marker in [
            marker_parameters,
            vec![0; 24],
            (0_u8..28).collect::<Vec<_>>(),
        ] {
            let raw_record = ParsedRecord {
                signature: SmolStr::new_static("TERM"),
                form_id: 0x0072_6E6C,
                flags: 0,
                version_control: 0,
                form_version: Some(131),
                version2: Some(1),
                subrecords: vec![
                    parsed_subrecord("EDID", b"TestTerminal\0".to_vec()),
                    parsed_subrecord("SNAM", 0x0009_80FB_u32.to_le_bytes().to_vec()),
                    parsed_subrecord("XMRK", b"Markers\\MarkerDeskTerminal3rdP.nif\0".to_vec()),
                    parsed_subrecord("SNAM", marker.clone()),
                ],
                raw_payload: None,
                parse_error: None,
            };
            let schema = AuthoringSchema::for_game("fo4").expect("fo4 schema");
            let interner = StringInterner::new();
            let fk = FormKey {
                local: 0x0072_6E6C,
                plugin: interner.intern("SeventySix.esm"),
            };

            let record = decode_record_from_parsed(
                &raw_record,
                &fk,
                &schema,
                &[],
                "SeventySix.esm",
                None,
                false,
                &interner,
            )
            .unwrap();
            let snam = record
                .fields
                .iter()
                .filter(|field| field.sig.as_str() == "SNAM")
                .collect::<Vec<_>>();

            assert_eq!(snam.len(), 2);
            assert!(matches!(snam[0].value, FieldValue::FormKey(_)));
            let FieldValue::Bytes(bytes) = &snam[1].value else {
                panic!(
                    "post-XMRK TERM SNAM must stay marker bytes: {:?}",
                    snam[1].value
                );
            };
            assert_eq!(bytes.as_slice(), marker.as_slice());
        }
    }

    fn decode_starfield(signature: &'static str, subrecords: Vec<ParsedSubrecord>) -> Record {
        let raw_record = ParsedRecord {
            signature: SmolStr::new_static(signature),
            form_id: 0x0000_21C9,
            flags: 0,
            version_control: 0,
            form_version: Some(581),
            version2: Some(7),
            subrecords,
            raw_payload: None,
            parse_error: None,
        };
        let schema = AuthoringSchema::for_game("starfield").expect("starfield schema");
        let interner = StringInterner::new();
        let fk = FormKey {
            local: 0x0000_21C9,
            plugin: interner.intern("Starfield.esm"),
        };
        decode_record_from_parsed(
            &raw_record,
            &fk,
            &schema,
            &[],
            "Starfield.esm",
            None,
            false,
            &interner,
        )
        .unwrap()
    }

    fn field<'a>(record: &'a Record, signature: &str) -> Vec<&'a FieldValue> {
        record
            .fields
            .iter()
            .filter(|entry| entry.sig.as_str() == signature)
            .map(|entry| &entry.value)
            .collect()
    }

    #[test]
    fn starfield_record_level_subrecords_ignore_component_scoped_definitions() {
        let impact_row = hex::decode("d2230200c8210000").unwrap();
        let ipds = decode_starfield(
            "IPDS",
            vec![
                parsed_subrecord("EDID", b"PHYBilliardBallImpactSet\0".to_vec()),
                parsed_subrecord("PNAM", impact_row.clone()),
            ],
        );
        assert_eq!(
            field(&ipds, "PNAM"),
            vec![&FieldValue::Bytes(impact_row.into_iter().collect())]
        );

        // FURN.MNAM is a flags word; the component def reads it as a FormID.
        let furn = decode_starfield(
            "FURN",
            vec![
                parsed_subrecord("EDID", b"TestBed\0".to_vec()),
                parsed_subrecord("MNAM", 0x4000_1001_u32.to_le_bytes().to_vec()),
            ],
        );
        assert_eq!(field(&furn, "MNAM"), vec![&FieldValue::Uint(0x4000_1001)]);
    }

    #[test]
    fn starfield_component_block_keeps_component_scoped_definitions() {
        let mut xnam_row = Vec::new();
        xnam_row.extend_from_slice(&0x0002_3C01_u32.to_le_bytes());
        xnam_row.extend_from_slice(&0_i32.to_le_bytes());
        xnam_row.extend_from_slice(&3_u32.to_le_bytes());
        let fact = decode_starfield(
            "FACT",
            vec![
                parsed_subrecord("EDID", b"TestFaction\0".to_vec()),
                parsed_subrecord("BFCB", b"BGSTestComponent\0".to_vec()),
                parsed_subrecord("XNAM", 5_u32.to_le_bytes().to_vec()),
                parsed_subrecord("BFCE", Vec::new()),
                parsed_subrecord("XNAM", xnam_row.clone()),
            ],
        );
        assert_eq!(
            field(&fact, "XNAM"),
            vec![
                &FieldValue::Uint(5),
                &FieldValue::Bytes(xnam_row.into_iter().collect()),
            ]
        );
    }

    #[test]
    fn decode_lcep_yields_list_of_structs_with_formkey_leaves() {
        let mut interner = StringInterner::new();
        let mut data = Vec::new();
        data.extend_from_slice(&0x0018_116Eu32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&[1, 2, 3, 4]);
        let v = decode_subrecord(
            "LCTN",
            "LCEP",
            "array_struct:I,I,B,B,B,B",
            &data,
            &[],
            "SeventySix.esm",
            None,
            &mut interner,
        )
        .unwrap();
        let FieldValue::List(rows) = v else {
            panic!("LCEP must decode to List, got non-List")
        };
        assert_eq!(rows.len(), 1);
        let FieldValue::Struct(fields) = &rows[0] else {
            panic!("row must be Struct")
        };
        // A combined `flag_bytes` blob matches no FO4 schema field, so normalize would drop it and collapse 12-byte rows.
        assert_eq!(
            fields.len(),
            6,
            "Ref FK + EnableParent FK + 4 uint8 tail fields"
        );
        assert!(
            matches!(fields[0].1, FieldValue::FormKey(_)),
            "Ref is a FormKey leaf for #28 remap"
        );
        assert!(matches!(fields[1].1, FieldValue::Uint(0)));
        assert!(matches!(fields[2].1, FieldValue::Uint(1)), "flags = 0x01");
        assert!(
            matches!(fields[3].1, FieldValue::Uint(2)),
            "unknown_u8_3 = 0x02"
        );
        assert!(
            matches!(fields[4].1, FieldValue::Uint(3)),
            "unknown_u8_4 = 0x03"
        );
        assert!(
            matches!(fields[5].1, FieldValue::Uint(4)),
            "unknown_u8_5 = 0x04"
        );
        assert_eq!(
            interner.resolve(fields[2].0),
            Some("master_enable_parent_references_flags")
        );
        assert_eq!(interner.resolve(fields[3].0), Some("unknown_u8_3"));
    }

    #[test]
    fn decode_pack_package_data_cnam_keeps_raw_payloads() {
        let schema = AuthoringSchema::for_game("fo76").expect("fo76 schema");
        let interner = StringInterner::new();
        let fk = FormKey {
            local: 0x001234,
            plugin: interner.intern("SeventySix.esm"),
        };
        let raw_record = ParsedRecord {
            signature: SmolStr::new("PACK"),
            form_id: 0x0000_1234,
            flags: 0,
            version_control: 0,
            form_version: Some(155),
            version2: None,
            subrecords: vec![
                parsed_subrecord("EDID", b"TestPackage\0".to_vec()),
                parsed_subrecord("PKCU", 2_u32.to_le_bytes().repeat(3)),
                parsed_subrecord("ANAM", b"Float\0".to_vec()),
                parsed_subrecord("CNAM", 12.5_f32.to_le_bytes().to_vec()),
                parsed_subrecord("ANAM", b"Bool\0".to_vec()),
                parsed_subrecord("CNAM", vec![1]),
                parsed_subrecord("XNAM", vec![0]),
            ],
            raw_payload: None,
            parse_error: None,
        };

        let record = decode_record_from_parsed(
            &raw_record,
            &fk,
            &schema,
            &[],
            "SeventySix.esm",
            None,
            false,
            &interner,
        )
        .unwrap();

        let cnam_payloads: Vec<Vec<u8>> = record
            .fields
            .iter()
            .filter(|field| field.sig.as_str() == "CNAM")
            .map(|field| match &field.value {
                FieldValue::Bytes(bytes) => bytes.to_vec(),
                other => panic!("PACK package-data CNAM should stay raw, got {other:?}"),
            })
            .collect();
        assert_eq!(
            cnam_payloads,
            vec![12.5_f32.to_le_bytes().to_vec(), vec![1]]
        );
    }

    #[test]
    fn decode_lstring_resolves_localized_ids_inline_text_and_keeps_unresolved_ids() {
        let mut interner = StringInterner::new();
        let mut strings = LocalizedStringsState::default();
        strings.default_language = "en".to_string();
        strings
            .by_language
            .entry("en".to_string())
            .or_default()
            .insert(0x0003_4695, "Resolved Name".to_string());
        let data = 0x0003_4695u32.to_le_bytes();

        let resolved = decode_subrecord(
            "WEAP",
            "FULL",
            "lstring",
            &data,
            &[],
            "test.esm",
            Some(&strings),
            &mut interner,
        )
        .unwrap();
        match resolved {
            FieldValue::String(sym) => {
                assert_eq!(interner.resolve(sym), Some("Resolved Name"));
            }
            other => panic!("expected resolved string, got {other:?}"),
        }

        let inline = decode_subrecord(
            "MISC",
            "FULL",
            "lstring",
            b"Cup\0",
            &[],
            "FalloutNV.esm",
            None,
            &mut interner,
        )
        .unwrap();
        match inline {
            FieldValue::String(sym) => assert_eq!(interner.resolve(sym), Some("Cup")),
            other => panic!("expected inline string, got {other:?}"),
        }

        let unloaded = LocalizedStringsState {
            default_language: "en".to_string(),
            ..LocalizedStringsState::default()
        };
        let unresolved = decode_subrecord(
            "WEAP",
            "FULL",
            "lstring",
            &data,
            &[],
            "test.esm",
            Some(&unloaded),
            &mut interner,
        )
        .unwrap();
        assert_eq!(unresolved, FieldValue::Uint(0x0003_4695));
    }

    #[test]
    fn decode_scalar_codecs_and_reject_unknown_codecs() {
        let mut interner = StringInterner::new();
        for (codec, data, expected) in [
            ("uint32", 42u32.to_le_bytes().to_vec(), FieldValue::Uint(42)),
            ("int32", (-7i32).to_le_bytes().to_vec(), FieldValue::Int(-7)),
            (
                "float32",
                1.5f32.to_le_bytes().to_vec(),
                FieldValue::Float(1.5),
            ),
            ("bool", vec![1], FieldValue::Bool(true)),
            ("bool", vec![0], FieldValue::Bool(false)),
        ] {
            let value = decode_subrecord(
                "WEAP",
                "DATA",
                codec,
                &data,
                &[],
                "test.esm",
                None,
                &mut interner,
            )
            .unwrap();
            assert_eq!(value, expected, "{codec} {data:?}");
        }

        let struct_value = decode_subrecord(
            "WEAP",
            "DATA",
            "struct:I",
            &[1, 2, 3, 4],
            &[],
            "test.esm",
            None,
            &mut interner,
        )
        .unwrap();
        assert!(matches!(struct_value, FieldValue::Bytes(_)));

        let err = decode_subrecord(
            "WEAP",
            "DATA",
            "exotic_codec_xyz",
            &[],
            &[],
            "test.esm",
            None,
            &mut interner,
        );
        assert!(matches!(err, Err(DecodeError::UnknownCodec(_))));
    }

    #[test]
    fn formid_array_decodes_to_formkey_list() {
        let masters = vec!["Fallout4.esm".to_string()];
        let mut data = Vec::new();
        data.extend_from_slice(&0x0012_3456_u32.to_le_bytes());
        data.extend_from_slice(&0_u32.to_le_bytes());
        data.extend_from_slice(&0x0100_0800_u32.to_le_bytes());
        let mut interner = StringInterner::new();

        let value = decode_subrecord(
            "WEAP",
            "KWDA",
            "formid_array",
            &data,
            &masters,
            "MyMod.esp",
            None,
            &mut interner,
        )
        .unwrap();

        let FieldValue::List(items) = value else {
            panic!("formid_array should decode to a list");
        };
        assert_eq!(items.len(), 3);
        let FieldValue::FormKey(master_fk) = &items[0] else {
            panic!("first item should be a FormKey");
        };
        assert_eq!(
            form_key_to_read_str(master_fk, &interner),
            "Fallout4.esm:123456"
        );
        assert_eq!(items[1], FieldValue::None);
        let FieldValue::FormKey(own_fk) = &items[2] else {
            panic!("third item should be a FormKey");
        };
        assert_eq!(form_key_to_read_str(own_fk, &interner), "MyMod.esp:000800");
    }

    #[test]
    fn cobj_fvpa_drops_fo76_curve_table_and_decodes_components() {
        let mut data = Vec::new();
        data.extend_from_slice(&0x0001_FAC2_u32.to_le_bytes());
        data.extend_from_slice(&4_u32.to_le_bytes());
        data.extend_from_slice(&0x0001_FA94_u32.to_le_bytes());
        data.extend_from_slice(&0_u32.to_le_bytes());
        data.extend_from_slice(&2_u32.to_le_bytes());
        data.extend_from_slice(&0x0007_1234_u32.to_le_bytes());
        let mut interner = StringInterner::new();

        let value = decode_subrecord(
            "COBJ",
            "FVPA",
            "array_struct:I,I,I",
            &data,
            &["Fallout4.esm".to_string()],
            "SeventySix.esm",
            None,
            &mut interner,
        )
        .unwrap();

        let FieldValue::List(rows) = value else {
            panic!("FVPA should decode to component rows");
        };
        assert_eq!(rows.len(), 2);
        let FieldValue::Struct(first) = &rows[0] else {
            panic!("FVPA row should decode to a struct");
        };
        assert_eq!(first.len(), 2);
        let FieldValue::FormKey(component_fk) =
            field_value(first, &interner, "components_component")
        else {
            panic!("component should decode to a FormKey");
        };
        assert_eq!(
            form_key_to_read_str(component_fk, &interner),
            "Fallout4.esm:01FAC2"
        );
        assert_eq!(
            field_value(first, &interner, "components_count"),
            &FieldValue::Uint(4)
        );
        let FieldValue::Struct(second) = &rows[1] else {
            panic!("FVPA row should decode to a struct");
        };
        assert_eq!(
            field_value(second, &interner, "components_component"),
            &FieldValue::Uint(0)
        );
        assert_eq!(
            field_value(second, &interner, "components_count"),
            &FieldValue::Uint(2)
        );
    }

    #[test]
    fn scen_phase_fnam_decodes_with_uint16_scope() {
        let raw_record = ParsedRecord {
            signature: SmolStr::new("SCEN"),
            form_id: 0x0040_BD20,
            flags: 0,
            version_control: 0,
            form_version: Some(155),
            version2: None,
            subrecords: vec![
                parsed_subrecord("EDID", b"TestScene\0".to_vec()),
                parsed_subrecord("FNAM", 0x1024_u32.to_le_bytes().to_vec()),
                parsed_subrecord("HNAM", Vec::new()),
                parsed_subrecord("WNAM", 0x015E_u32.to_le_bytes().to_vec()),
                parsed_subrecord("FNAM", 1_u16.to_le_bytes().to_vec()),
                parsed_subrecord("HNAM", Vec::new()),
                parsed_subrecord("ANAM", 3_u16.to_le_bytes().to_vec()),
                parsed_subrecord("FNAM", 0x0020_0000_u32.to_le_bytes().to_vec()),
            ],
            raw_payload: None,
            parse_error: None,
        };
        let schema = AuthoringSchema::for_game("fo76").expect("fo76 schema");
        let interner = StringInterner::new();
        let fk = FormKey {
            local: 0x40BD20,
            plugin: interner.intern("SeventySix.esm"),
        };

        let record = decode_record_from_parsed(
            &raw_record,
            &fk,
            &schema,
            &[],
            "SeventySix.esm",
            None,
            false,
            &interner,
        )
        .unwrap();
        let fnams = record
            .fields
            .iter()
            .filter(|field| field.sig.as_str() == "FNAM")
            .map(|field| &field.value)
            .collect::<Vec<_>>();

        assert_eq!(
            fnams,
            vec![
                &FieldValue::Uint(0x1024),
                &FieldValue::Uint(1),
                &FieldValue::Uint(0x0020_0000),
            ]
        );
    }

    /// A SCEN with an action-block float32 TNAM, then the record-level tail `VNAM TNAM XNAM` (that TNAM is the Template Scene).
    fn scen_with_template_tnam(template_raw_formid: u32) -> ParsedRecord {
        let subrecords = vec![
            parsed_subrecord("EDID", b"TestScene\0".to_vec()),
            parsed_subrecord("ANAM", 1u16.to_le_bytes().to_vec()),
            parsed_subrecord("TNAM", 1.0f32.to_le_bytes().to_vec()),
            parsed_subrecord("VNAM", vec![0u8; 4]),
            parsed_subrecord("TNAM", template_raw_formid.to_le_bytes().to_vec()),
            parsed_subrecord("XNAM", vec![0u8; 4]),
        ];
        ParsedRecord {
            signature: SmolStr::new("SCEN"),
            form_id: 0x0000_1234,
            flags: 0,
            version_control: 0,
            form_version: Some(155),
            version2: None,
            subrecords,
            raw_payload: None,
            parse_error: None,
        }
    }

    #[test]
    fn scen_template_tnam_decodes_as_formkey_not_float() {
        let template_raw = 0x0040_5B40u32;
        let raw_record = scen_with_template_tnam(template_raw);
        let schema = AuthoringSchema::for_game("fo76").expect("fo76 schema");
        let interner = StringInterner::new();
        let fk = FormKey {
            local: 0x001234,
            plugin: interner.intern("SeventySix.esm"),
        };

        let record = decode_record_from_parsed(
            &raw_record,
            &fk,
            &schema,
            &[],
            "SeventySix.esm",
            None,
            false,
            &interner,
        )
        .unwrap();

        let first_tnam = record
            .fields
            .iter()
            .find(|f| f.sig.as_str() == "TNAM")
            .expect("first TNAM must be present");
        assert!(
            !matches!(first_tnam.value, FieldValue::FormKey(_)),
            "actions TNAM must NOT be a FormKey; got {:?}",
            first_tnam.value
        );

        let last_tnam = record
            .fields
            .iter()
            .rev()
            .find(|f| f.sig.as_str() == "TNAM")
            .expect("Template Scene TNAM must be present");
        assert!(
            matches!(last_tnam.value, FieldValue::FormKey(_)),
            "Template Scene TNAM must be a FormKey for FK remapping; got {:?}",
            last_tnam.value
        );
    }

    #[test]
    fn lvli_llkc_rows_decode_keyword_formkey_and_drop_fo76_curve_table() {
        let mut interner = StringInterner::new();
        for (name, words, codec, chance) in [
            (
                "fo76 keyword/chance/curve",
                vec![0x0000_1234u32, 50, 0x0007_AAAA],
                "array_struct:I,I,I",
                50,
            ),
            (
                "fo4 keyword/chance",
                vec![0x0001_ABCD, 75],
                "array_struct:I,I",
                75,
            ),
        ] {
            let data: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            let value = decode_subrecord(
                "LVLI",
                "LLKC",
                codec,
                &data,
                &["Fallout4.esm".to_string()],
                "SeventySix.esm",
                None,
                &mut interner,
            )
            .unwrap();
            let FieldValue::List(rows) = value else {
                panic!("{name}: LLKC must decode to List");
            };
            assert_eq!(rows.len(), 1, "{name}");
            let FieldValue::Struct(fields) = &rows[0] else {
                panic!("{name}: LLKC row must be Struct");
            };
            assert_eq!(fields.len(), 2, "{name}: keyword + chance only");
            assert!(
                matches!(fields[0].1, FieldValue::FormKey(_)),
                "{name}: keyword must be a FormKey; got {:?}",
                fields[0].1
            );
            assert_eq!(fields[1].1, FieldValue::Uint(chance), "{name}");
        }
    }

    #[test]
    fn malformed_array_struct_payloads_fall_back_to_raw_bytes() {
        let mut interner = StringInterner::new();
        for (record, subrecord, codec, data) in [
            ("LCTN", "LCEP", "array_struct:I,I,B,B,B,B", vec![0u8; 7]),
            (
                "COBJ",
                "FVPA",
                "array_struct:I,I,I",
                vec![1, 2, 3, 4, 5, 6, 7, 8],
            ),
            ("REGN", "RDWT", "array_struct:I,I,I", vec![1, 2, 3]),
            ("LVLI", "LLKC", "array_struct:I,I", vec![0u8; 7]),
        ] {
            let value = decode_subrecord(
                record,
                subrecord,
                codec,
                &data,
                &[],
                "SeventySix.esm",
                None,
                &mut interner,
            )
            .unwrap();
            assert!(
                matches!(value, FieldValue::Bytes(_)),
                "{record}.{subrecord}"
            );
        }
    }

    fn field_value<'a>(
        fields: &'a [(conv_legacy_model::sym::Sym, FieldValue)],
        interner: &StringInterner,
        name: &str,
    ) -> &'a FieldValue {
        fields
            .iter()
            .find_map(|(key, value)| (interner.resolve(*key) == Some(name)).then_some(value))
            .unwrap_or_else(|| panic!("missing field {name}"))
    }
}
