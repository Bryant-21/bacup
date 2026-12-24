//! Patches the inline Wwise event refs on records `wwise_audio` already translated (existing `MUST`/`ASPC`/`DOOR`/`SOUN`/`ACTI` only, never a new `WWED`) and adds the
//! Starfield-only audio defaults the translation map can't emit. Manifest rows key on the FO4 source record (`MUST`, or `ASPC` for ambience); keys resolve through
//! `FormKeyMapper`, never paths or EditorIDs. Targets: `MUST.MTSH`, `ASPC.ASLS`, `DOOR.DOSH`/`DCSH`, `SOUN.SMLS`, `ACTI.ACSH`/`ALSH`; `ASPC.WED0`/`WED1` stay zero (no FO4 field tells interior from exterior).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::Value as JsonValue;
use smallvec::SmallVec;

use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::schema::AuthoringSchema;
use crate::source_read::{iter_form_keys_of_sig, read_record_relayout_by_form_key};
use conv_legacy_model::sym::StringInterner;
use crate::target_write::replace_records_native;
use crate::wwise::encode::guid_string_to_bytes;

/// `false` leaves the `FormOnlyStartForm` slot zero, as vanilla does.
const WRITE_WWED_SECONDARY: bool = true;

const SOUND_EVENT_SET_LEN: usize = 40;

/// `ASDF` bit value 16 = `ExteriorWeatherAttenuation`.
const ASDF_EXTERIOR_WEATHER_ATTENUATION: u64 = 16;

fn sub(s: &str) -> SubrecordSig {
    SubrecordSig::from_str(s).expect("literal subrecord signature is always 4 ASCII bytes")
}

/// Adds the Starfield-mandatory defaults to a translated `MUSC`/`MUST`/`ASPC` record; other signatures pass through. True when the record changed.
pub fn materialize_audio_defaults(mut record: Record) -> (Record, bool) {
    let changed = match record.sig.as_str() {
        "MUSC" => apply_musc_defaults(&mut record),
        "MUST" => apply_must_defaults(&mut record),
        "ASPC" => apply_aspc_defaults(&mut record),
        "SOUN" => ensure_devt_default(&mut record),
        _ => false,
    };
    (record, changed)
}

fn ensure_uint_default(record: &mut Record, sig: SubrecordSig, default: u64) -> bool {
    if record.fields.iter().any(|f| f.sig == sig) {
        return false;
    }
    record.fields.push(FieldEntry {
        sig,
        value: FieldValue::Uint(default),
    });
    true
}

fn ensure_float_default(record: &mut Record, sig: SubrecordSig, default: f32) -> bool {
    if record.fields.iter().any(|f| f.sig == sig) {
        return false;
    }
    record.fields.push(FieldEntry {
        sig,
        value: FieldValue::Float(default),
    });
    true
}

fn ensure_bool_default(record: &mut Record, sig: SubrecordSig, default: bool) -> bool {
    if record.fields.iter().any(|f| f.sig == sig) {
        return false;
    }
    record.fields.push(FieldEntry {
        sig,
        value: FieldValue::Bool(default),
    });
    true
}

/// `MUSC.VNAM` (ReEvaluateInterval) and `UNAM` (StabilityInterval) are `uint64` ms and absent from FO4.
fn apply_musc_defaults(record: &mut Record) -> bool {
    let mut changed = ensure_uint_default(record, sub("VNAM"), 0);
    changed |= ensure_uint_default(record, sub("UNAM"), 0);
    changed
}

/// `MUST.MSTF` (ConditionsCantFailAfterSuccess), `uint8` bool, Starfield-only.
fn apply_must_defaults(record: &mut Record) -> bool {
    ensure_bool_default(record, sub("MSTF"), false)
}

/// `ODTY`/`FLTV`/`BOLV`/`DEVT`/`ASDF` exist on every vanilla `ASPC`. `AEAR` defaults to `1.0` and the `ASDF` `ExteriorWeatherAttenuation` bit is
/// forced on because the map drops FO4's `WNAM` (a u16 dB value with no equivalent).
fn apply_aspc_defaults(record: &mut Record) -> bool {
    let mut changed = ensure_float_default(record, sub("ODTY"), 0.0);
    changed |= ensure_float_default(record, sub("FLTV"), 1.0);
    changed |= ensure_bool_default(record, sub("BOLV"), false);
    changed |= ensure_uint_default(record, sub("DEVT"), 0);
    changed |= ensure_float_default(record, sub("AEAR"), 1.0);

    let asdf = sub("ASDF");
    if let Some(entry) = record.fields.iter_mut().find(|f| f.sig == asdf) {
        if let FieldValue::Uint(v) = &mut entry.value {
            if *v & ASDF_EXTERIOR_WEATHER_ATTENUATION == 0 {
                *v |= ASDF_EXTERIOR_WEATHER_ATTENUATION;
                changed = true;
            }
        }
    } else {
        record.fields.push(FieldEntry {
            sig: asdf,
            value: FieldValue::Uint(ASDF_EXTERIOR_WEATHER_ATTENUATION),
        });
        changed = true;
    }
    changed
}

/// `SOUN.DEVT` (detection level and radius): zero on half the vanilla records, as on every FO4 marker.
fn ensure_devt_default(record: &mut Record) -> bool {
    let devt = sub("DEVT");
    if record.fields.iter().any(|f| f.sig == devt) {
        return false;
    }
    record.fields.push(FieldEntry { sig: devt, value: FieldValue::Bytes(SmallVec::from_slice(&[0; 8])) });
    true
}

/// Overwrites `field_sig` with a fresh 40-byte Sound Event Set without reading the old bytes.
/// Layout: `[0..16)` start GUID, `[16..32)` stop GUID (zero if `None`), `[32..36)` condition
/// FormID (always 0), `[36..40)` `WWED` FormID secondary (zero unless `wwed_raw_formid` is
/// `Some`). Returns whether the value changed.
fn write_sound_event_set(
    record: &mut Record,
    field_sig: SubrecordSig,
    start_guid: [u8; 16],
    stop_guid: Option<[u8; 16]>,
    wwed_raw_formid: Option<u32>,
) -> bool {
    let mut buf = [0u8; SOUND_EVENT_SET_LEN];
    buf[0..16].copy_from_slice(&start_guid);
    if let Some(stop) = stop_guid {
        buf[16..32].copy_from_slice(&stop);
    }
    if let Some(raw) = wwed_raw_formid {
        buf[36..40].copy_from_slice(&raw.to_le_bytes());
    }
    let new_value = FieldValue::Bytes(SmallVec::from_slice(&buf));

    if let Some(entry) = record.fields.iter_mut().find(|f| f.sig == field_sig) {
        if entry.value == new_value {
            return false;
        }
        entry.value = new_value;
    } else {
        record.fields.push(FieldEntry {
            sig: field_sig,
            value: new_value,
        });
    }
    true
}

fn form_key_field(record: &Record, sig: &str) -> Option<FormKey> {
    record
        .fields
        .iter()
        .find(|f| f.sig.as_str() == sig)
        .and_then(|f| match &f.value {
            FieldValue::FormKey(fk) => Some(*fk),
            _ => None,
        })
}

fn form_key_list_field(record: &Record, sig: &str) -> Vec<FormKey> {
    record
        .fields
        .iter()
        .find(|f| f.sig.as_str() == sig)
        .map(|f| match &f.value {
            FieldValue::List(items) => items
                .iter()
                .filter_map(|v| match v {
                    FieldValue::FormKey(fk) => Some(*fk),
                    _ => None,
                })
                .collect(),
            FieldValue::FormKey(fk) => vec![*fk],
            _ => Vec::new(),
        })
        .unwrap_or_default()
}

fn set_form_key_field(record: &mut Record, sig: SubrecordSig, target: FormKey) {
    if let Some(entry) = record.fields.iter_mut().find(|f| f.sig == sig) {
        entry.value = FieldValue::FormKey(target);
    } else {
        record.fields.push(FieldEntry {
            sig,
            value: FieldValue::FormKey(target),
        });
    }
}

struct ManifestRow {
    fo4_form_key: String,
    fo4_editor_id: String,
    role: String,
    source_rel: String,
    event_guid: String,
    wwed_local_formid: String,
}

fn load_manifest(mod_path: &Path) -> Result<JsonValue, PhaseError> {
    let path = mod_path
        .join("debug")
        .join("wwise")
        .join("events_manifest.json");
    let text = source_vfs::read_to_string(&path).map_err(|e| {
        PhaseError::Internal(format!(
            "audio_rewire: cannot read manifest at {} ({e}); audio_rewire must run after wwise_audio",
            path.display()
        ))
    })?;
    serde_json::from_str(&text).map_err(|e| {
        PhaseError::Internal(format!(
            "audio_rewire: manifest at {} is not valid JSON: {e}",
            path.display()
        ))
    })
}

fn json_str_field(row: &JsonValue, key: &str) -> Result<String, PhaseError> {
    row.get(key)
        .and_then(JsonValue::as_str)
        .map(str::to_string)
        .ok_or_else(|| {
            PhaseError::Internal(format!("audio_rewire: manifest row missing {key:?}: {row}"))
        })
}

fn parse_normal_rows(manifest: &JsonValue) -> Result<Vec<ManifestRow>, PhaseError> {
    let rows = manifest.as_array().ok_or_else(|| {
        PhaseError::Internal("audio_rewire: the manifest must be a JSON array".into())
    })?;
    rows.iter()
        .map(|row| {
            Ok(ManifestRow {
                fo4_form_key: json_str_field(row, "fo4_form_key")?,
                fo4_editor_id: json_str_field(row, "fo4_editor_id")?,
                role: json_str_field(row, "role")?,
                source_rel: json_str_field(row, "source_rel")?,
                event_guid: json_str_field(row, "event_guid")?,
                wwed_local_formid: json_str_field(row, "wwed_local_formid")?,
            })
        })
        .collect()
}

fn parse_hex_formid(s: &str) -> Result<u32, PhaseError> {
    let hex = s.strip_prefix("0x").unwrap_or(s);
    u32::from_str_radix(hex, 16)
        .map_err(|e| PhaseError::Internal(format!("audio_rewire: bad hex FormID {s:?}: {e}")))
}

struct AudioGroupPlan {
    fo4_form_key: String,
    is_ambience: bool,
    start_guid: [u8; 16],
    stop_guid: Option<[u8; 16]>,
    wwed_local_formid: Option<u32>,
    sample_source_rel: String,
    sample_editor_id: String,
}

#[derive(Default)]
struct GroupBuilder {
    is_ambience: bool,
    start: Option<[u8; 16]>,
    stop: Option<[u8; 16]>,
    wwed_local_formid: Option<u32>,
    sample_source_rel: String,
    sample_editor_id: String,
}

/// Groups manifest rows by `fo4_form_key`; a start/stop or open/close pair is one group. Also returns messages for groups with no start row.
fn group_manifest_rows(
    rows: &[ManifestRow],
) -> Result<(Vec<AudioGroupPlan>, Vec<String>), PhaseError> {
    let mut order: Vec<String> = Vec::new();
    let mut builders: HashMap<String, GroupBuilder> = HashMap::new();

    for row in rows {
        let guid = guid_string_to_bytes(&row.event_guid).map_err(|e| {
            PhaseError::Internal(format!(
                "audio_rewire: bad event_guid {:?} for fo4_form_key={}: {e}",
                row.event_guid, row.fo4_form_key
            ))
        })?;
        let wwed_local = parse_hex_formid(&row.wwed_local_formid)?;

        if !builders.contains_key(&row.fo4_form_key) {
            order.push(row.fo4_form_key.clone());
        }
        let b = builders.entry(row.fo4_form_key.clone()).or_default();
        b.wwed_local_formid = Some(wwed_local);
        b.sample_source_rel = row.source_rel.clone();
        b.sample_editor_id = row.fo4_editor_id.clone();
        match row.role.as_str() {
            "music_start" => {
                b.start = Some(guid);
                b.is_ambience = false;
            }
            "ambience_loop" => {
                b.start = Some(guid);
                b.is_ambience = true;
            }
            "music_stop" | "ambience_stop" | "door_close" => {
                b.stop = Some(guid);
            }
            "door_open" | "effect" => {
                b.start = Some(guid);
            }
            other => {
                return Err(PhaseError::Internal(format!(
                    "audio_rewire: unknown manifest role {other:?} for fo4_form_key={}",
                    row.fo4_form_key
                )));
            }
        }
    }

    let mut plans = Vec::new();
    let mut malformed = Vec::new();
    for key in order {
        let b = builders
            .remove(&key)
            .expect("key was just inserted into builders");
        match b.start {
            Some(start) => plans.push(AudioGroupPlan {
                fo4_form_key: key,
                is_ambience: b.is_ambience,
                start_guid: start,
                stop_guid: b.stop,
                wwed_local_formid: b.wwed_local_formid,
                sample_source_rel: b.sample_source_rel,
                sample_editor_id: b.sample_editor_id,
            }),
            None => malformed.push(format!(
                "manifest group fo4_form_key={key} has no start row (source_rel={})",
                b.sample_source_rel
            )),
        }
    }
    Ok((plans, malformed))
}

fn rewire_content_refs(
    target_handle: u64,
    schema_target: &AuthoringSchema,
    interner: &StringInterner,
    mapper: &FormKeyMapper<'_>,
    groups: &[AudioGroupPlan],
    script_sounds: &HashSet<FormKey>,
    own_index: u32,
) -> Result<(u32, Vec<String>), PhaseError> {
    let mtsh_sig = sub("MTSH");
    let asls_sig = sub("ASLS");
    let smls_sig = sub("SMLS");

    let mut changed_records = Vec::new();
    let mut unmatched = Vec::new();

    for plan in groups {
        let source_fk = match FormKey::parse(&plan.fo4_form_key, interner) {
            Ok(fk) => fk,
            Err(e) => {
                unmatched.push(format!(
                    "bad fo4_form_key {:?} in manifest (source_rel={}): {e}",
                    plan.fo4_form_key, plan.sample_source_rel
                ));
                continue;
            }
        };
        // Script properties name the event itself.
        if script_sounds.contains(&source_fk) {
            continue;
        }
        let Some(target_fk) = mapper.lookup(source_fk) else {
            unmatched.push(format!(
                "no target FormKey mapping for fo4_form_key={} editor_id={} source_rel={}",
                plan.fo4_form_key, plan.sample_editor_id, plan.sample_source_rel
            ));
            continue;
        };
        let Ok(mut record) = read_record_relayout_by_form_key(
            target_handle,
            &target_fk,
            schema_target,
            interner,
            None,
        ) else {
            unmatched.push(format!(
                "target record {} not found for fo4_form_key={} source_rel={}",
                target_fk.format(interner),
                plan.fo4_form_key,
                plan.sample_source_rel
            ));
            continue;
        };

        // A door's open/close pair is two one-event sets, not a start/stop pair.
        if record.sig.as_str() == "DOOR" && !plan.is_ambience {
            let mut changed = write_sound_event_set(&mut record, sub("DOSH"), plan.start_guid, None, None);
            if let Some(close) = plan.stop_guid {
                changed |= write_sound_event_set(&mut record, sub("DCSH"), close, None, None);
            }
            if changed {
                changed_records.push(record);
            }
            continue;
        }

        let field_sig = match (record.sig.as_str(), plan.is_ambience) {
            ("MUST", false) => mtsh_sig,
            ("ASPC", true) => asls_sig,
            ("SOUN", _) => smls_sig,
            ("ACTI", false) => sub("ACSH"),
            ("ACTI", true) => sub("ALSH"),
            (other, _) => {
                unmatched.push(format!(
                    "target record {} has unexpected signature {other} for fo4_form_key={}",
                    target_fk.format(interner),
                    plan.fo4_form_key
                ));
                continue;
            }
        };

        let wwed_raw = if WRITE_WWED_SECONDARY {
            plan.wwed_local_formid
                .map(|local| (own_index << 24) | (local & 0x00FF_FFFF))
        } else {
            None
        };

        if write_sound_event_set(
            &mut record,
            field_sig,
            plan.start_guid,
            plan.stop_guid,
            wwed_raw,
        ) {
            if record.sig.as_str() == "ACTI" {
                // Starfield keeps the sound before the prompt and flags.
                let set = record.fields.pop().expect("just written");
                let at = record.fields.iter().position(|f| matches!(f.sig.as_str(), "ATTX" | "FNAM" | "JNAM")).unwrap_or(record.fields.len());
                record.fields.insert(at, set);
            }
            changed_records.push(record);
        }
    }

    let n = changed_records.len() as u32;
    if !changed_records.is_empty() {
        replace_records_native(target_handle, changed_records, schema_target, interner)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
    }
    Ok((n, unmatched))
}

fn materialize_defaults_pass(
    target_handle: u64,
    schema_target: &AuthoringSchema,
    interner: &StringInterner,
) -> Result<u32, PhaseError> {
    let mut changed_records = Vec::new();
    for sig_str in ["MUSC", "MUST", "ASPC", "SOUN"] {
        let sig = SigCode::from_str(sig_str).map_err(|error| PhaseError::Internal(error.to_string()))?;
        let form_keys = iter_form_keys_of_sig(target_handle, sig, interner)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        for fk in form_keys {
            let record =
                read_record_relayout_by_form_key(target_handle, &fk, schema_target, interner, None)
                    .map_err(|e| PhaseError::Internal(e.to_string()))?;
            let (updated, changed) = materialize_audio_defaults(record);
            if changed {
                changed_records.push(updated);
            }
        }
    }
    let n = changed_records.len() as u32;
    if !changed_records.is_empty() {
        replace_records_native(target_handle, changed_records, schema_target, interner)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
    }
    Ok(n)
}

// SF REGN has no music subrecord, so the region's MUSC goes onto the exterior CELLs that list
// it in CELL.XCLR (no spatial polygon test). A CELL's own XCMO wins.

fn regn_music_compensation(
    source_handle: u64,
    target_handle: u64,
    schema_source: &AuthoringSchema,
    schema_target: &AuthoringSchema,
    interner: &StringInterner,
    mapper: &FormKeyMapper<'_>,
) -> Result<(u32, Vec<String>), PhaseError> {
    let cell_sig = SigCode::from_str("CELL").map_err(|error| PhaseError::Internal(error.to_string()))?;
    let xcmo_sig = sub("XCMO");

    let mut changed_records = Vec::new();
    let mut unmatched = Vec::new();

    let source_cells = iter_form_keys_of_sig(source_handle, cell_sig, interner)
        .map_err(|e| PhaseError::Internal(e.to_string()))?;

    for source_cell_fk in source_cells {
        let Ok(source_cell) = read_record_relayout_by_form_key(
            source_handle,
            &source_cell_fk,
            schema_source,
            interner,
            None,
        ) else {
            continue;
        };
        let regions = form_key_list_field(&source_cell, "XCLR");
        if regions.is_empty() {
            continue;
        }

        let music_fk = regions.iter().find_map(|region_fk| {
            if region_fk.local == 0 {
                return None;
            }
            let region = read_record_relayout_by_form_key(
                source_handle,
                region_fk,
                schema_source,
                interner,
                None,
            )
            .ok()?;
            form_key_field(&region, "RDMO").filter(|fk| fk.local != 0)
        });
        let Some(music_fk) = music_fk else { continue };

        let Some(target_music_fk) = mapper.lookup(music_fk) else {
            unmatched.push(format!(
                "REGN.RDMO -> MUSC {} has no target mapping (compensating cell {})",
                music_fk.format(interner),
                source_cell_fk.format(interner)
            ));
            continue;
        };
        // The cell may have been excluded or dropped; nothing to compensate then.
        let Some(target_cell_fk) = mapper.lookup(source_cell_fk) else {
            continue;
        };

        let Ok(mut target_cell) = read_record_relayout_by_form_key(
            target_handle,
            &target_cell_fk,
            schema_target,
            interner,
            None,
        ) else {
            continue;
        };

        let has_direct_xcmo = form_key_field(&target_cell, "XCMO")
            .map(|fk| fk.local != 0)
            .unwrap_or(false);
        if has_direct_xcmo {
            continue;
        }

        set_form_key_field(&mut target_cell, xcmo_sig, target_music_fk);
        changed_records.push(target_cell);
    }

    let n = changed_records.len() as u32;
    if !changed_records.is_empty() {
        replace_records_native(target_handle, changed_records, schema_target, interner)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
    }
    Ok((n, unmatched))
}

pub struct AudioRewirePhase;

impl Phase for AudioRewirePhase {
    fn name(&self) -> &'static str {
        "audio_rewire"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let manifest = load_manifest(ctx.mod_path)?;
        run_normal(ctx, &manifest)
    }
}

fn run_normal(ctx: &mut PhaseCtx<'_>, manifest: &JsonValue) -> Result<PhaseReport, PhaseError> {
    ctx.check_cancel()?;
    let rows = parse_normal_rows(manifest)?;
    let (groups, mut unmatched_messages) = group_manifest_rows(&rows)?;

    let target_handle = ctx.run.target_handle_id;
    let source_handle = ctx.run.source_handle_id;
    let schema_target = ctx.run.schema_target.clone();
    let schema_source = ctx.run.schema_source.clone();
    // Same own-file master index as `target_write.rs` and `formkey_mapper.rs`.
    let own_index = (ctx.run.config.target_master_names.len() as u32) & 0xFF;

    let defaults_changed =
        materialize_defaults_pass(target_handle, &schema_target, &ctx.run.interner)?;
    ctx.check_cancel()?;

    let sndr_sig = SigCode::from_str("SNDR").map_err(|error| PhaseError::Internal(error.to_string()))?;
    let script_sounds = iter_form_keys_of_sig(source_handle, sndr_sig, &ctx.run.interner)
        .map_err(|e| PhaseError::Internal(e.to_string()))?
        .into_iter()
        .collect();

    let state = ctx.run.mapper_state.as_mut().ok_or_else(|| {
        PhaseError::Internal(
            "audio_rewire: mapper_state not initialized; must run after translate".into(),
        )
    })?;
    let mapper = FormKeyMapper::from_state(state, &ctx.run.interner);

    let (content_changed, mut content_unmatched) = rewire_content_refs(
        target_handle,
        &schema_target,
        mapper.interner,
        &mapper,
        &groups,
        &script_sounds,
        own_index,
    )?;
    unmatched_messages.append(&mut content_unmatched);

    let (regn_changed, mut regn_unmatched) = regn_music_compensation(
        source_handle,
        target_handle,
        &schema_source,
        &schema_target,
        mapper.interner,
        &mapper,
    )?;
    unmatched_messages.append(&mut regn_unmatched);

    for msg in &unmatched_messages {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "audio_rewire",
            level: LogLevel::Warn,
            message: format!("audio_rewire: {msg}"),
        });
    }

    let records_changed = defaults_changed + content_changed + regn_changed;
    let unmatched = unmatched_messages.len() as u32;

    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
        phase: "audio_rewire",
        level: LogLevel::Info,
        message: format!(
            "audio_rewire: defaults_materialized={defaults_changed} content_ref_rewired={content_changed} \
             regn_compensated={regn_changed} unmatched={unmatched}"
        ),
    });

    Ok(PhaseReport {
        records_changed,
        warnings: unmatched,
        items_failed: unmatched,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};

    fn record_with_fields(
        sig: &str,
        local: u32,
        plugin: conv_legacy_model::sym::Sym,
        fields: Vec<(&str, FieldValue)>,
    ) -> Record {
        let mut record = Record::new(SigCode::from_str(sig).unwrap(), FormKey { local, plugin });
        for (sig_str, value) in fields {
            record.fields.push(FieldEntry {
                sig: sub(sig_str),
                value,
            });
        }
        record
    }

    #[test]
    fn musc_and_must_defaults_are_added_only_when_absent() {
        let interner = StringInterner::new();
        let plugin = interner.intern("Starfield.esm");
        let record = record_with_fields("MUSC", 0x1000, plugin, vec![]);

        let (updated, changed) = materialize_audio_defaults(record);
        assert!(changed);
        assert_eq!(
            updated
                .fields
                .iter()
                .find(|f| f.sig == sub("VNAM"))
                .map(|f| &f.value),
            Some(&FieldValue::Uint(0))
        );
        assert_eq!(
            updated
                .fields
                .iter()
                .find(|f| f.sig == sub("UNAM"))
                .map(|f| &f.value),
            Some(&FieldValue::Uint(0))
        );

        let interner = StringInterner::new();
        let plugin = interner.intern("Starfield.esm");
        let record = record_with_fields(
            "MUSC",
            0x1000,
            plugin,
            vec![
                ("VNAM", FieldValue::Uint(2000)),
                ("UNAM", FieldValue::Uint(6000)),
            ],
        );

        let (updated, changed) = materialize_audio_defaults(record);
        assert!(!changed);
        assert_eq!(
            updated
                .fields
                .iter()
                .find(|f| f.sig == sub("VNAM"))
                .map(|f| &f.value),
            Some(&FieldValue::Uint(2000))
        );

        let interner = StringInterner::new();
        let plugin = interner.intern("Starfield.esm");
        let record = record_with_fields("MUST", 0x1000, plugin, vec![]);

        let (updated, changed) = materialize_audio_defaults(record);
        assert!(changed);
        assert_eq!(
            updated
                .fields
                .iter()
                .find(|f| f.sig == sub("MSTF"))
                .map(|f| &f.value),
            Some(&FieldValue::Bool(false))
        );
    }

    #[test]
    fn aspc_defaults_are_added_when_absent_force_exterior_weather_and_skip_non_audio() {
        let interner = StringInterner::new();
        let plugin = interner.intern("Starfield.esm");
        let record = record_with_fields("ASPC", 0x1000, plugin, vec![]);

        let (updated, changed) = materialize_audio_defaults(record);
        assert!(changed);
        let get = |s: &str| {
            updated
                .fields
                .iter()
                .find(|f| f.sig == sub(s))
                .map(|f| &f.value)
        };
        assert_eq!(get("ODTY"), Some(&FieldValue::Float(0.0)));
        assert_eq!(get("FLTV"), Some(&FieldValue::Float(1.0)));
        assert_eq!(get("BOLV"), Some(&FieldValue::Bool(false)));
        assert_eq!(get("DEVT"), Some(&FieldValue::Uint(0)));
        assert_eq!(get("AEAR"), Some(&FieldValue::Float(1.0)));
        assert_eq!(get("ASDF"), Some(&FieldValue::Uint(16)));

        let interner = StringInterner::new();
        let plugin = interner.intern("Starfield.esm");
        let record = record_with_fields(
            "ASPC",
            0x1000,
            plugin,
            vec![
                ("ODTY", FieldValue::Float(0.5)),
                ("FLTV", FieldValue::Float(0.8)),
                ("BOLV", FieldValue::Bool(true)),
                ("DEVT", FieldValue::Uint(3)),
                ("AEAR", FieldValue::Float(1.0)),
                ("ASDF", FieldValue::Uint(16)),
            ],
        );

        let (updated, changed) = materialize_audio_defaults(record);
        assert!(!changed);
        assert_eq!(
            updated
                .fields
                .iter()
                .find(|f| f.sig == sub("ODTY"))
                .map(|f| &f.value),
            Some(&FieldValue::Float(0.5))
        );

        let interner = StringInterner::new();
        let plugin = interner.intern("Starfield.esm");
        let record =
            record_with_fields("ASPC", 0x1000, plugin, vec![("ASDF", FieldValue::Uint(1))]);

        let (updated, changed) = materialize_audio_defaults(record);
        assert!(changed);
        let asdf = updated
            .fields
            .iter()
            .find(|f| f.sig == sub("ASDF"))
            .unwrap();
        assert_eq!(asdf.value, FieldValue::Uint(1 | 16));

        let interner = StringInterner::new();
        let plugin = interner.intern("Starfield.esm");
        let record = record_with_fields("STAT", 0x1000, plugin, vec![]);
        let (updated, changed) = materialize_audio_defaults(record);
        assert!(!changed);
        assert!(updated.fields.is_empty());
    }

    #[test]
    fn write_sound_event_set_writes_full_40_bytes_idempotently() {
        let interner = StringInterner::new();
        let plugin = interner.intern("Starfield.esm");
        let mut record = record_with_fields("MUST", 0x1000, plugin, vec![]);

        let start = [0xAAu8; 16];
        let stop = [0xBBu8; 16];
        let changed = write_sound_event_set(
            &mut record,
            sub("MTSH"),
            start,
            Some(stop),
            Some(0x01_000800),
        );
        assert!(changed);

        let entry = record.fields.iter().find(|f| f.sig == sub("MTSH")).unwrap();
        let FieldValue::Bytes(bytes) = &entry.value else {
            panic!("expected FieldValue::Bytes, got {:?}", entry.value);
        };
        assert_eq!(bytes.len(), 40, "R-4: must always emit the full 40 bytes");
        assert_eq!(&bytes[0..16], &start[..]);
        assert_eq!(&bytes[16..32], &stop[..]);
        assert_eq!(
            &bytes[32..36],
            &[0, 0, 0, 0],
            "Condition FormID always 0 (no CNDF synthesis)"
        );
        assert_eq!(&bytes[36..40], &0x01_000800u32.to_le_bytes());

        let interner = StringInterner::new();
        let plugin = interner.intern("Starfield.esm");
        let mut record = record_with_fields("ASPC", 0x1000, plugin, vec![]);

        let start = [0x11u8; 16];
        write_sound_event_set(&mut record, sub("ASLS"), start, None, None);

        let entry = record.fields.iter().find(|f| f.sig == sub("ASLS")).unwrap();
        let FieldValue::Bytes(bytes) = &entry.value else {
            panic!("expected Bytes");
        };
        assert_eq!(&bytes[16..40], &[0u8; 24][..]);

        let interner = StringInterner::new();
        let plugin = interner.intern("Starfield.esm");
        let mut record = record_with_fields(
            "MUST",
            0x1000,
            plugin,
            vec![(
                "MTSH",
                FieldValue::Bytes(SmallVec::from_slice(&[0xFFu8; 16])),
            )],
        );

        let start = [0x22u8; 16];
        let changed = write_sound_event_set(&mut record, sub("MTSH"), start, None, None);
        assert!(changed);
        let entry = record.fields.iter().find(|f| f.sig == sub("MTSH")).unwrap();
        let FieldValue::Bytes(bytes) = &entry.value else {
            panic!("expected Bytes");
        };
        assert_eq!(bytes.len(), 40);
        assert_eq!(&bytes[0..16], &start[..]);

        let interner = StringInterner::new();
        let plugin = interner.intern("Starfield.esm");
        let mut record = record_with_fields("MUST", 0x1000, plugin, vec![]);
        let start = [0x33u8; 16];
        assert!(write_sound_event_set(
            &mut record,
            sub("MTSH"),
            start,
            None,
            None
        ));
        assert!(!write_sound_event_set(
            &mut record,
            sub("MTSH"),
            start,
            None,
            None
        ));
    }

    #[test]
    fn group_manifest_rows_pairs_door_open_and_close() {
        let row = |role: &str, guid: &str| ManifestRow {
            fo4_form_key: "1BED85@Fallout4.esm".into(),
            fo4_editor_id: "PaintedWoodDoorLoadC02".into(),
            role: role.into(),
            source_rel: "sound/fx/door.xwm".into(),
            event_guid: guid.into(),
            wwed_local_formid: "0x000802".into(),
        };
        let rows = vec![row("door_close", "CFCCC7D7-D5C3-475D-8C84-DBC1309F61FC"), row("door_open", "7376FFF8-E9A2-40FB-AFE8-C0FF75148AF7")];
        let (groups, malformed) = group_manifest_rows(&rows).unwrap();
        assert!(malformed.is_empty());
        assert_eq!(groups.len(), 1);
        assert!(!groups[0].is_ambience);
        assert_eq!(groups[0].start_guid, guid_string_to_bytes("7376FFF8-E9A2-40FB-AFE8-C0FF75148AF7").unwrap(), "open is the start");
        assert_eq!(groups[0].stop_guid, Some(guid_string_to_bytes("CFCCC7D7-D5C3-475D-8C84-DBC1309F61FC").unwrap()), "close is the stop");
    }

    #[test]
    fn group_manifest_rows_pairs_music_and_ambience_stop_and_rejects_unknown_roles() {
        let rows = vec![
            ManifestRow {
                fo4_form_key: "0217A3@Fallout4.esm".into(),
                fo4_editor_id: "MUSGenesisCombatHigh03Track".into(),
                role: "music_start".into(),
                source_rel: "music/a.xwm".into(),
                event_guid: "7376FFF8-E9A2-40FB-AFE8-C0FF75148AF7".into(),
                wwed_local_formid: "0x000800".into(),
            },
            ManifestRow {
                fo4_form_key: "0217A3@Fallout4.esm".into(),
                fo4_editor_id: "MUSGenesisCombatHigh03Track".into(),
                role: "music_stop".into(),
                source_rel: "music/a_finale.xwm".into(),
                event_guid: "CFCCC7D7-D5C3-475D-8C84-DBC1309F61FC".into(),
                wwed_local_formid: "0x000800".into(),
            },
        ];
        let (groups, malformed) = group_manifest_rows(&rows).unwrap();
        assert!(malformed.is_empty());
        assert_eq!(groups.len(), 1);
        assert!(!groups[0].is_ambience);
        assert!(groups[0].stop_guid.is_some());
        assert_eq!(groups[0].wwed_local_formid, Some(0x000800));

        let ambience = |role: &str, guid: &str| ManifestRow {
            fo4_form_key: "002000@Fallout4.esm".into(),
            fo4_editor_id: "AmbSpace".into(),
            role: role.into(),
            source_rel: "sound/fx/amb.xwm".into(),
            event_guid: guid.into(),
            wwed_local_formid: "0x000801".into(),
        };
        let rows = vec![ambience("ambience_loop", "E563D9FB-C52A-492A-8FF7-6623CB5CDC31"), ambience("ambience_stop", "CFCCC7D7-D5C3-475D-8C84-DBC1309F61FC")];
        let (groups, malformed) = group_manifest_rows(&rows).unwrap();
        assert!(malformed.is_empty());
        assert_eq!(groups.len(), 1);
        assert!(groups[0].is_ambience);
        assert_eq!(groups[0].stop_guid, Some(guid_string_to_bytes("CFCCC7D7-D5C3-475D-8C84-DBC1309F61FC").unwrap()), "the loop's _Stop event fills ASLS's Stop slot");

        let rows = vec![ManifestRow {
            fo4_form_key: "002000@Fallout4.esm".into(),
            fo4_editor_id: "X".into(),
            role: "bogus_role".into(),
            source_rel: "x.xwm".into(),
            event_guid: "E563D9FB-C52A-492A-8FF7-6623CB5CDC31".into(),
            wwed_local_formid: "0x000801".into(),
        }];
        assert!(group_manifest_rows(&rows).is_err());
    }

    fn test_mapper_state(target_master_names: Vec<String>) -> MapperState {
        MapperState::new(
            std::iter::empty(),
            MapperOptions {
                output_plugin_name: "Fallout4_SF.esm".into(),
                target_master_names,
                ..Default::default()
            },
        )
    }

    #[test]
    fn rewire_content_refs_patches_must_mtsh_and_reports_unmatched() {
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_close_native, plugin_handle_new_native,
        };

        let target_handle = plugin_handle_new_native("Fallout4_SF.esm", Some("starfield")).unwrap();
        let interner = StringInterner::new();
        let schema_target = AuthoringSchema::for_game("starfield").unwrap();

        let fo4_plugin = interner.intern("Fallout4.esm");
        let sf_plugin = interner.intern("Fallout4_SF.esm");
        let source_must_fk = FormKey {
            local: 0x0217A3,
            plugin: fo4_plugin,
        };
        let target_must_fk = FormKey {
            local: 0x000900,
            plugin: sf_plugin,
        };

        let must_record = record_with_fields(
            "MUST",
            target_must_fk.local,
            target_must_fk.plugin,
            vec![
                ("CNAM", FieldValue::Uint(1859641416)),
                ("MTSH", FieldValue::Bytes(SmallVec::from_slice(&[0u8; 40]))),
            ],
        );
        crate::target_write::add_record_native(
            target_handle,
            must_record,
            &schema_target,
            &interner,
        )
        .unwrap();

        let mut state = test_mapper_state(vec!["Starfield.esm".into()]);
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        mapper.add_mapping(source_must_fk, target_must_fk);
        let unmapped_source_fk = FormKey {
            local: 0x099999,
            plugin: fo4_plugin,
        };

        let groups = vec![
            AudioGroupPlan {
                fo4_form_key: source_must_fk.format(&interner),
                is_ambience: false,
                start_guid: [0xAAu8; 16],
                stop_guid: Some([0xBBu8; 16]),
                wwed_local_formid: Some(0x000800),
                sample_source_rel: "music/a.xwm".into(),
                sample_editor_id: "Track".into(),
            },
            AudioGroupPlan {
                fo4_form_key: unmapped_source_fk.format(&interner),
                is_ambience: false,
                start_guid: [0xCCu8; 16],
                stop_guid: None,
                wwed_local_formid: None,
                sample_source_rel: "music/unmapped.xwm".into(),
                sample_editor_id: "Unmapped".into(),
            },
        ];

        let own_index = 1u32;
        let (n_changed, unmatched) = rewire_content_refs(
            target_handle,
            &schema_target,
            &interner,
            &mapper,
            &groups,
            &HashSet::new(),
            own_index,
        )
        .unwrap();

        assert_eq!(n_changed, 1);
        assert_eq!(unmatched.len(), 1);
        assert!(unmatched[0].contains("music/unmapped.xwm"));

        let patched = read_record_relayout_by_form_key(
            target_handle,
            &target_must_fk,
            &schema_target,
            &interner,
            None,
        )
        .unwrap();
        let mtsh = patched
            .fields
            .iter()
            .find(|f| f.sig == sub("MTSH"))
            .unwrap();
        let FieldValue::Bytes(bytes) = &mtsh.value else {
            panic!("expected Bytes");
        };
        assert_eq!(bytes.len(), 40);
        assert_eq!(&bytes[0..16], &[0xAAu8; 16][..]);
        assert_eq!(&bytes[16..32], &[0xBBu8; 16][..]);
        assert_eq!(&bytes[36..40], &((1u32 << 24) | 0x000800u32).to_le_bytes());

        plugin_handle_close_native(target_handle);
    }

    #[test]
    fn rewire_content_refs_ambience_group_targets_aspc_asls_solo() {
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_close_native, plugin_handle_new_native,
        };

        let target_handle =
            plugin_handle_new_native("Fallout4_SF2.esm", Some("starfield")).unwrap();
        let interner = StringInterner::new();
        let schema_target = AuthoringSchema::for_game("starfield").unwrap();

        let fo4_plugin = interner.intern("Fallout4.esm");
        let sf_plugin = interner.intern("Fallout4_SF2.esm");
        let source_aspc_fk = FormKey {
            local: 0x002000,
            plugin: fo4_plugin,
        };
        let target_aspc_fk = FormKey {
            local: 0x000901,
            plugin: sf_plugin,
        };

        let aspc_record = record_with_fields(
            "ASPC",
            target_aspc_fk.local,
            target_aspc_fk.plugin,
            vec![("ASLS", FieldValue::Bytes(SmallVec::from_slice(&[0u8; 40])))],
        );
        crate::target_write::add_record_native(
            target_handle,
            aspc_record,
            &schema_target,
            &interner,
        )
        .unwrap();

        let mut state = test_mapper_state(vec!["Starfield.esm".into()]);
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        mapper.add_mapping(source_aspc_fk, target_aspc_fk);

        let groups = vec![AudioGroupPlan {
            fo4_form_key: source_aspc_fk.format(&interner),
            is_ambience: true,
            start_guid: [0x11u8; 16],
            stop_guid: None,
            wwed_local_formid: Some(0x000801),
            sample_source_rel: "sound/fx/amb.xwm".into(),
            sample_editor_id: "AmbSpace".into(),
        }];

        let (n_changed, unmatched) = rewire_content_refs(
            target_handle,
            &schema_target,
            &interner,
            &mapper,
            &groups,
            &HashSet::new(),
            1,
        )
        .unwrap();
        assert_eq!(n_changed, 1);
        assert!(unmatched.is_empty());

        let patched = read_record_relayout_by_form_key(
            target_handle,
            &target_aspc_fk,
            &schema_target,
            &interner,
            None,
        )
        .unwrap();
        let asls = patched
            .fields
            .iter()
            .find(|f| f.sig == sub("ASLS"))
            .unwrap();
        let FieldValue::Bytes(bytes) = &asls.value else {
            panic!("expected Bytes");
        };
        assert_eq!(&bytes[0..16], &[0x11u8; 16][..]);
        assert_eq!(
            &bytes[16..32],
            &[0u8; 16][..],
            "ambience_loop rows are always solo: stop stays zero"
        );

        plugin_handle_close_native(target_handle);
    }

    #[test]
    fn regn_music_compensation_fills_uncovered_cells_without_overriding_direct_xcmo() {
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_close_native, plugin_handle_new_native,
        };

        let source_handle = plugin_handle_new_native("Fallout4.esm", Some("fo4")).unwrap();
        let target_handle =
            plugin_handle_new_native("Fallout4_SF3.esm", Some("starfield")).unwrap();
        let interner = StringInterner::new();
        let schema_source = AuthoringSchema::for_game("fo4").unwrap();
        let schema_target = AuthoringSchema::for_game("starfield").unwrap();

        let fo4_plugin = interner.intern("Fallout4.esm");
        let sf_plugin = interner.intern("Fallout4_SF3.esm");

        let source_regn_fk = FormKey {
            local: 0x0117EB,
            plugin: fo4_plugin,
        };
        let source_musc_fk = FormKey {
            local: 0x00C5D2,
            plugin: fo4_plugin,
        };
        let source_cell_fk = FormKey {
            local: 0x001234,
            plugin: fo4_plugin,
        };

        let regn_record = record_with_fields(
            "REGN",
            source_regn_fk.local,
            fo4_plugin,
            vec![
                (
                    "RDAT",
                    FieldValue::Bytes(SmallVec::from_slice(&[7, 0, 0, 0, 0, 0, 0, 0])),
                ),
                ("RDMO", FieldValue::FormKey(source_musc_fk)),
            ],
        );
        crate::target_write::add_record_native(
            source_handle,
            regn_record,
            &schema_source,
            &interner,
        )
        .unwrap();

        let cell_record = record_with_fields(
            "CELL",
            source_cell_fk.local,
            fo4_plugin,
            vec![(
                "XCLR",
                FieldValue::List(vec![FieldValue::FormKey(source_regn_fk)]),
            )],
        );
        crate::target_write::add_record_native(
            source_handle,
            cell_record,
            &schema_source,
            &interner,
        )
        .unwrap();

        let target_musc_fk = FormKey {
            local: 0x000700,
            plugin: sf_plugin,
        };
        let target_cell_fk = FormKey {
            local: 0x000701,
            plugin: sf_plugin,
        };
        let target_cell_record =
            record_with_fields("CELL", target_cell_fk.local, sf_plugin, vec![]);
        crate::target_write::add_record_native(
            target_handle,
            target_cell_record,
            &schema_target,
            &interner,
        )
        .unwrap();

        let mut state = test_mapper_state(vec!["Starfield.esm".into()]);
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        mapper.add_mapping(source_musc_fk, target_musc_fk);
        mapper.add_mapping(source_cell_fk, target_cell_fk);

        let (n_changed, unmatched) = regn_music_compensation(
            source_handle,
            target_handle,
            &schema_source,
            &schema_target,
            &interner,
            &mapper,
        )
        .unwrap();
        assert_eq!(n_changed, 1);
        assert!(unmatched.is_empty());

        let patched = read_record_relayout_by_form_key(
            target_handle,
            &target_cell_fk,
            &schema_target,
            &interner,
            None,
        )
        .unwrap();
        assert_eq!(form_key_field(&patched, "XCMO"), Some(target_musc_fk));

        plugin_handle_close_native(source_handle);
        plugin_handle_close_native(target_handle);

        let source_handle = plugin_handle_new_native("Fallout4b.esm", Some("fo4")).unwrap();
        let target_handle =
            plugin_handle_new_native("Fallout4_SF4.esm", Some("starfield")).unwrap();
        let interner = StringInterner::new();
        let schema_source = AuthoringSchema::for_game("fo4").unwrap();
        let schema_target = AuthoringSchema::for_game("starfield").unwrap();

        let fo4_plugin = interner.intern("Fallout4b.esm");
        let sf_plugin = interner.intern("Fallout4_SF4.esm");

        let source_regn_fk = FormKey {
            local: 0x0117EB,
            plugin: fo4_plugin,
        };
        let source_musc_fk = FormKey {
            local: 0x00C5D2,
            plugin: fo4_plugin,
        };
        let source_cell_fk = FormKey {
            local: 0x001234,
            plugin: fo4_plugin,
        };

        let regn_record = record_with_fields(
            "REGN",
            source_regn_fk.local,
            fo4_plugin,
            vec![
                (
                    "RDAT",
                    FieldValue::Bytes(SmallVec::from_slice(&[7, 0, 0, 0, 0, 0, 0, 0])),
                ),
                ("RDMO", FieldValue::FormKey(source_musc_fk)),
            ],
        );
        crate::target_write::add_record_native(
            source_handle,
            regn_record,
            &schema_source,
            &interner,
        )
        .unwrap();
        let cell_record = record_with_fields(
            "CELL",
            source_cell_fk.local,
            fo4_plugin,
            vec![(
                "XCLR",
                FieldValue::List(vec![FieldValue::FormKey(source_regn_fk)]),
            )],
        );
        crate::target_write::add_record_native(
            source_handle,
            cell_record,
            &schema_source,
            &interner,
        )
        .unwrap();

        let target_musc_fk = FormKey {
            local: 0x000700,
            plugin: sf_plugin,
        };
        let target_cell_fk = FormKey {
            local: 0x000701,
            plugin: sf_plugin,
        };
        let direct_musc_fk = FormKey {
            local: 0x000702,
            plugin: sf_plugin,
        };
        let target_cell_record = record_with_fields(
            "CELL",
            target_cell_fk.local,
            sf_plugin,
            vec![("XCMO", FieldValue::FormKey(direct_musc_fk))],
        );
        crate::target_write::add_record_native(
            target_handle,
            target_cell_record,
            &schema_target,
            &interner,
        )
        .unwrap();

        let mut state = test_mapper_state(vec!["Starfield.esm".into()]);
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        mapper.add_mapping(source_musc_fk, target_musc_fk);
        mapper.add_mapping(source_cell_fk, target_cell_fk);

        let (n_changed, _unmatched) = regn_music_compensation(
            source_handle,
            target_handle,
            &schema_source,
            &schema_target,
            &interner,
            &mapper,
        )
        .unwrap();
        assert_eq!(
            n_changed, 0,
            "must not touch a cell that already has its own XCMO"
        );

        let patched = read_record_relayout_by_form_key(
            target_handle,
            &target_cell_fk,
            &schema_target,
            &interner,
            None,
        )
        .unwrap();
        assert_eq!(form_key_field(&patched, "XCMO"), Some(direct_musc_fk));

        plugin_handle_close_native(source_handle);
        plugin_handle_close_native(target_handle);
    }
}
