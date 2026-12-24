//! `wwise_audio`: the FO4 music, ambience and door-sound leg of the `fo4:starfield` pair.
//!
//! Reads FO4 music (`MUST.ANAM`/`BNAM`), ambience (`ASPC.SNAM` -> `SNDR.Sound`, first path only) and door open/close sounds
//! (`DOOR.SNAM`/`ANAM` -> `SNDR.Sound`) placed sound markers (`SOUN.SDSC` -> `SNDR.Sound`), activator sounds (`ACTI.VNAM`/`SNAM`) and every `SNDR` a script holds, and resolves each against `FO4_EXTRACTED_DIR`: the ESM claims `.wav` but the shipped
//! asset is usually `.xwm`. Resolved files go to `crate::wwise::build_bank` (format: `docs/RE/wwise_native_spec.md`).
//!
//! # Manifest schema: `debug/wwise/events_manifest.json`
//!
//! A flat JSON array, one row per (FO4 identity, role) pair built into a Wwise event:
//! ```json
//! [
//!   {
//!     "fo4_form_key": "0217A3@Fallout4.esm",
//!     "fo4_editor_id": "MUSGenesisCombatHigh03Track",
//!     "role": "music_start" | "music_stop" | "ambience_loop" | "ambience_stop" | "door_open" | "door_close" | "effect",
//!     "source_rel": "music/creationclub/_shared/explore_01.xwm",
//!     "event": "FO4SF_MUSIC_CREATIONCLUB__SHARED_EXPLORE_01_XWM",
//!     "event_guid": "7376FFF8-E9A2-40FB-AFE8-C0FF75148AF7",
//!     "wwed_editor_id": "FO4SF_WWED_FO4SF_MUSIC_...",
//!     "wwed_local_formid": "0x000800"
//!   }
//! ]
//! ```
//! `event_guid` is the canonical dashed Wwise GUID string. `audio_rewire` recovers the WWED/MTSH/ASLS storage bytes with
//! `conversion_native::wwise::encode::guid_string_to_bytes` (each 8-byte half byte-reversed, i.e. two little-endian u64s).
//!
//! Rows with the same `fo4_form_key` share one WWED: `music_start`/`music_stop` give its `WSED` and `WTED` (absent with no
//! stop row). `ambience_loop`/`ambience_stop` and `door_open`/`door_close` pair the same way (the door's `DOSH` and `DCSH`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value as JsonValue, json};
use smallvec::SmallVec;

use conv_core::converter_ids::{form, ConverterKey};
use conv_rules_starfield::fo4_starfield::vmad::SOUND_EVENT;
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use crate::target_write::add_record_native;
use crate::wwise::{self, BankInput, SoundKind, WwiseEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AudioRole {
    MusicStart,
    MusicStop,
    AmbienceLoop,
    AmbienceStop,
    DoorOpen,
    DoorClose,
    /// A placed `SOUN` marker, an activator or a script's sound; the looping ones are ambience.
    Effect,
}

impl AudioRole {
    fn as_str(self) -> &'static str {
        match self {
            AudioRole::MusicStart => "music_start",
            AudioRole::MusicStop => "music_stop",
            AudioRole::AmbienceLoop => "ambience_loop",
            AudioRole::AmbienceStop => "ambience_stop",
            AudioRole::DoorOpen => "door_open",
            AudioRole::DoorClose => "door_close",
            AudioRole::Effect => "effect",
        }
    }

    fn kind(self) -> SoundKind {
        match self {
            AudioRole::MusicStart | AudioRole::MusicStop => SoundKind::Music,
            AudioRole::AmbienceLoop | AudioRole::AmbienceStop => SoundKind::AmbienceLoop,
            AudioRole::DoorOpen | AudioRole::DoorClose => SoundKind::Door,
            AudioRole::Effect => SoundKind::Effect,
        }
    }
}

#[derive(Debug, Clone)]
struct AudioRef {
    fo4_form_key: FormKey,
    fo4_editor_id: String,
    role: AudioRole,
    /// Raw FO4 path (backslash form). It claims `.wav` but may ship as `.xwm`; see `resolve_source_audio`.
    source_rel_path: String,
}

fn eid_of(record: &Record, interner: &StringInterner) -> String {
    record
        .eid
        .and_then(|sym| interner.resolve(sym))
        .unwrap_or("")
        .to_string()
}

fn string_field(record: &Record, sig: &str, interner: &StringInterner) -> Option<String> {
    record
        .fields
        .iter()
        .find(|f| f.sig.as_str() == sig)
        .and_then(|f| match &f.value {
            FieldValue::String(sym) => interner.resolve(*sym).map(str::to_string),
            _ => None,
        })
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

/// `MUST.ANAM` ("Track FileName", start) and `MUST.BNAM` ("Finale FileName", stop): up to two refs.
fn audio_refs_from_must(record: &Record, interner: &StringInterner) -> Vec<AudioRef> {
    let eid = eid_of(record, interner);
    let mut out = Vec::new();
    if let Some(path) = string_field(record, "ANAM", interner) {
        out.push(AudioRef {
            fo4_form_key: record.form_key,
            fo4_editor_id: eid.clone(),
            role: AudioRole::MusicStart,
            source_rel_path: path,
        });
    }
    if let Some(path) = string_field(record, "BNAM", interner) {
        out.push(AudioRef {
            fo4_form_key: record.form_key,
            fo4_editor_id: eid,
            role: AudioRole::MusicStop,
            source_rel_path: path,
        });
    }
    out
}

/// FO4 `SNDR`'s first repeated `ANAM` ("Sound") path.
fn sndr_first_sound_path(record: &Record, interner: &StringInterner) -> Option<String> {
    record
        .fields
        .iter()
        .find(|f| f.sig.as_str() == "ANAM")
        .and_then(|f| match &f.value {
            FieldValue::String(sym) => interner.resolve(*sym).map(str::to_string),
            _ => None,
        })
}

/// The first Sound paths of `DOOR.SNAM` (open) and `DOOR.ANAM` (close) `SNDR`s, through `sndr_path`.
fn audio_refs_from_door(record: &Record, interner: &StringInterner, sndr_path: impl Fn(&FormKey) -> Option<String>) -> Vec<AudioRef> {
    [("SNAM", AudioRole::DoorOpen), ("ANAM", AudioRole::DoorClose)]
        .into_iter()
        .filter_map(|(sig, role)| {
            let path = sndr_path(&form_key_field(record, sig)?)?;
            Some(AudioRef { fo4_form_key: record.form_key, fo4_editor_id: eid_of(record, interner), role, source_rel_path: path })
        })
        .collect()
}

fn enumerate_audio_refs(ctx: &PhaseCtx<'_>) -> Result<Vec<AudioRef>, PhaseError> {
    let handle = ctx.run.source_handle_id;
    let schema = ctx.run.schema_source.as_ref();
    let interner = &ctx.run.interner;
    let mut refs = Vec::new();

    let must_sig = SigCode::from_str("MUST").map_err(|error| PhaseError::Internal(error.to_string()))?;
    for fk in crate::source_read::iter_form_keys_of_sig(handle, must_sig, interner)
        .map_err(|e| PhaseError::Internal(e.to_string()))?
    {
        let record = crate::source_read::read_record_relayout_by_form_key(
            handle, &fk, schema, interner, None,
        )
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
        refs.extend(audio_refs_from_must(&record, interner));
    }

    let aspc_sig = SigCode::from_str("ASPC").map_err(|error| PhaseError::Internal(error.to_string()))?;
    for fk in crate::source_read::iter_form_keys_of_sig(handle, aspc_sig, interner)
        .map_err(|e| PhaseError::Internal(e.to_string()))?
    {
        let record = crate::source_read::read_record_relayout_by_form_key(
            handle, &fk, schema, interner, None,
        )
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
        let Some(sndr_fk) = form_key_field(&record, "SNAM") else {
            continue;
        };
        let Ok(sndr_record) = crate::source_read::read_record_relayout_by_form_key(
            handle, &sndr_fk, schema, interner, None,
        ) else {
            continue;
        };
        let Some(path) = sndr_first_sound_path(&sndr_record, interner) else {
            continue;
        };
        refs.push(AudioRef {
            fo4_form_key: fk,
            fo4_editor_id: eid_of(&record, interner),
            role: AudioRole::AmbienceLoop,
            source_rel_path: path,
        });
    }

    let door_sig = SigCode::from_str("DOOR").map_err(|error| PhaseError::Internal(error.to_string()))?;
    let sndr_path = |fk: &FormKey| {
        let sndr = crate::source_read::read_record_relayout_by_form_key(handle, fk, schema, interner, None).ok()?;
        sndr_first_sound_path(&sndr, interner)
    };
    for fk in crate::source_read::iter_form_keys_of_sig(handle, door_sig, interner)
        .map_err(|e| PhaseError::Internal(e.to_string()))?
    {
        let record = crate::source_read::read_record_relayout_by_form_key(handle, &fk, schema, interner, None)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        refs.extend(audio_refs_from_door(&record, interner, sndr_path));
    }

    let soun_sig = SigCode::from_str("SOUN").map_err(|error| PhaseError::Internal(error.to_string()))?;
    let sndr = |fk: &FormKey| crate::source_read::read_record_relayout_by_form_key(handle, fk, schema, interner, None).ok();
    for fk in crate::source_read::iter_form_keys_of_sig(handle, soun_sig, interner)
        .map_err(|e| PhaseError::Internal(e.to_string()))?
    {
        let record = crate::source_read::read_record_relayout_by_form_key(handle, &fk, schema, interner, None)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        refs.extend(audio_ref_from_sound_marker(&record, interner, sndr));
    }

    let acti_sig = SigCode::from_str("ACTI").map_err(|error| PhaseError::Internal(error.to_string()))?;
    for fk in crate::source_read::iter_form_keys_of_sig(handle, acti_sig, interner)
        .map_err(|e| PhaseError::Internal(e.to_string()))?
    {
        let record = crate::source_read::read_record_relayout_by_form_key(handle, &fk, schema, interner, None)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        refs.extend(audio_ref_from_activator(&record, interner, sndr));
    }

    // The translate stage gave the sounds that script properties hold their event's id.
    let mapped = ctx.run.mapper_state.as_ref().map(|state| &state.source_to_target);
    let sndr_sig = SigCode::from_str("SNDR").map_err(|error| PhaseError::Internal(error.to_string()))?;
    for fk in crate::source_read::iter_form_keys_of_sig(handle, sndr_sig, interner)
        .map_err(|e| PhaseError::Internal(e.to_string()))?
    {
        let key = ConverterKey::new(SOUND_EVENT, form(interner.resolve(fk.plugin).unwrap_or(""), fk.local));
        let event = FormKey { local: 0, plugin: interner.intern(key.as_str()) };
        if mapped.is_some_and(|m| m.contains_key(&event)) {
            refs.extend(sndr(&fk).and_then(|sound| audio_ref_from_sound(&sound, sound.clone(), None, interner, sndr)));
        }
    }

    Ok(refs)
}

/// `SOUN.SDSC`'s first Sound path; a compound descriptor plays its first `DNAM` child.
// shortcut: a marker that repeats (`REPT`, 42 of 221) plays once, Starfield's `SOUN` has no repeat; needs the delay
// baked into a looping event.
fn audio_ref_from_sound_marker(record: &Record, interner: &StringInterner, sndr: impl Fn(&FormKey) -> Option<Record>) -> Option<AudioRef> {
    let sound = sndr(&form_key_field(record, "SDSC")?)?;
    audio_ref_from_sound(record, sound, None, interner, sndr)
}

/// `ACTI.VNAM` (activation) or else `SNAM` (looping).
// shortcut: an activator with both keeps only its activation sound; needs two events per record.
fn audio_ref_from_activator(record: &Record, interner: &StringInterner, sndr: impl Fn(&FormKey) -> Option<Record>) -> Option<AudioRef> {
    let (sound, role) = [("VNAM", AudioRole::Effect), ("SNAM", AudioRole::AmbienceLoop)].into_iter().find_map(|(sig, role)| Some((form_key_field(record, sig)?, role)))?;
    audio_ref_from_sound(record, sndr(&sound)?, Some(role), interner, sndr)
}

/// `owner`'s event of `sound`; `role` None goes by the sound's own looping.
fn audio_ref_from_sound(owner: &Record, mut sound: Record, role: Option<AudioRole>, interner: &StringInterner, sndr: impl Fn(&FormKey) -> Option<Record>) -> Option<AudioRef> {
    if let Some(child) = form_key_field(&sound, "DNAM") {
        sound = sndr(&child)?;
    }
    let role = role.unwrap_or(if sndr_loops(&sound) { AudioRole::AmbienceLoop } else { AudioRole::Effect });
    Some(AudioRef { fo4_form_key: owner.form_key, fo4_editor_id: eid_of(owner, interner), role, source_rel_path: sndr_first_sound_path(&sound, interner)? })
}

/// `SNDR.LNAM` byte 1: 0 plays once, 0x08 loops, 0x10 and 0x20 loop an envelope.
fn sndr_loops(sndr: &Record) -> bool {
    sndr.fields.iter().any(|f| f.sig.as_str() == "LNAM" && matches!(&f.value, FieldValue::Bytes(b) if b.get(1).is_some_and(|l| *l != 0)))
}

fn strip_data_prefix(raw: &str) -> &str {
    let mut s = raw;
    if let Some(rest) = s.strip_prefix('\\') {
        s = rest;
    }
    if let Some(rest) = s.strip_prefix('/') {
        s = rest;
    }
    for prefix in ["data\\", "data/"] {
        if let Some(rest) = crate::ascii_case::strip_prefix_ignore_ascii_case(s, prefix) {
            return rest;
        }
    }
    s
}

/// Strips a leading `data\`/`Data\`/`\Data\`, lowercases, normalizes slashes, then tries `.xwm` before `.wav` under
/// `source_extracted_dir`. Returns `(normalized_rel_key, absolute_path)`; the key is also the `build_bank` input and dedup key.
fn resolve_source_audio(source_extracted_dir: &Path, raw: &str) -> Option<(String, PathBuf)> {
    let stripped = strip_data_prefix(raw);
    let normalized = stripped.replace('\\', "/").to_ascii_lowercase();
    let stem = match normalized.rfind('.') {
        Some(idx) => &normalized[..idx],
        None => normalized.as_str(),
    };
    for ext in ["xwm", "wav"] {
        let rel = format!("{stem}.{ext}");
        let candidate = source_extracted_dir.join(Path::new(&rel));
        if source_vfs::is_file(&candidate) {
            return Some((rel, candidate));
        }
    }
    None
}

#[derive(Debug, Clone)]
struct JoinedRef {
    fo4_form_key: FormKey,
    fo4_editor_id: String,
    role: AudioRole,
    rel_key: String,
    event_name: String,
    event_guid: [u8; 16],
}

/// Events are keyed by `(source, looping)`: a looping and a one-shot use of one file are two events. An
/// `ambience_loop` ref also yields its `ambience_stop` ref (the loop's `_Stop` event).
fn join_refs_with_events(resolved: &[(AudioRef, String)], events: &[WwiseEvent]) -> Vec<JoinedRef> {
    let events_by_key: HashMap<(&str, bool), &WwiseEvent> =
        events.iter().map(|e| ((e.source_rel_path.as_str(), e.kind.looping()), e)).collect();
    let mut out = Vec::new();
    for (r, key) in resolved {
        let Some(ev) = events_by_key.get(&(key.as_str(), r.role.kind().looping())) else { continue };
        let joined = |role, event_name: &str, event_guid| JoinedRef {
            fo4_form_key: r.fo4_form_key,
            fo4_editor_id: r.fo4_editor_id.clone(),
            role,
            rel_key: key.clone(),
            event_name: event_name.to_string(),
            event_guid,
        };
        out.push(joined(r.role, &ev.event_name, ev.event_guid));
        if let Some(stop) = &ev.stop {
            out.push(joined(AudioRole::AmbienceStop, &stop.event_name, stop.event_guid));
        }
    }
    out
}

struct AudioGroup {
    fo4_form_key: FormKey,
    fo4_editor_id: String,
    start: Option<JoinedRef>,
    stop: Option<JoinedRef>,
}

fn group_joined_refs(joined: Vec<JoinedRef>) -> Vec<AudioGroup> {
    let mut order: Vec<FormKey> = Vec::new();
    let mut groups: HashMap<FormKey, AudioGroup> = HashMap::new();
    for r in joined {
        let group = groups.entry(r.fo4_form_key).or_insert_with(|| {
            order.push(r.fo4_form_key);
            AudioGroup {
                fo4_form_key: r.fo4_form_key,
                fo4_editor_id: r.fo4_editor_id.clone(),
                start: None,
                stop: None,
            }
        });
        match r.role {
            AudioRole::MusicStart | AudioRole::AmbienceLoop | AudioRole::DoorOpen | AudioRole::Effect => group.start = Some(r),
            AudioRole::MusicStop | AudioRole::AmbienceStop | AudioRole::DoorClose => group.stop = Some(r),
        }
    }
    order
        .into_iter()
        .filter_map(|fk| groups.remove(&fk))
        .collect()
}

struct ManifestRow {
    fo4_form_key: FormKey,
    fo4_editor_id: String,
    role: AudioRole,
    source_rel: String,
    event: String,
    event_guid: String,
}

struct WwedPlanEntry {
    wwed_form_key: FormKey,
    wwed_editor_id: String,
    start_guid: [u8; 16],
    stop_guid: Option<[u8; 16]>,
    manifest_rows: Vec<ManifestRow>,
}

/// The ESM stores 16 bytes as two little-endian u64 halves of the canonical GUID (hi, then lo). This inverts
/// `crate::wwise::encode::guid_string_to_bytes`, producing the canonical dashed string for the manifest.
fn canonical_guid_string(bytes: [u8; 16]) -> String {
    let hi = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
    let lo = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let hex = format!("{hi:016X}{lo:016X}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Builds one WWED per audio group. `allocate_wwed_fk` takes the source MUST/ASPC/DOOR record a WWED
/// stands for plus its EditorID, and returns its FormKey (real path: `FormKeyMapper`; tests: a counter).
fn build_wwed_plan(
    groups: &[AudioGroup],
    allocate_wwed_fk: &mut dyn FnMut(FormKey, &str) -> Result<FormKey, PhaseError>,
) -> Result<Vec<WwedPlanEntry>, PhaseError> {
    let mut out = Vec::with_capacity(groups.len());
    for group in groups {
        let Some(start) = &group.start else { continue };
        let wwed_editor_id = format!("FO4SF_WWED_{}", start.event_name);
        let wwed_form_key = allocate_wwed_fk(group.fo4_form_key, &wwed_editor_id)?;

        let mut rows = vec![ManifestRow {
            fo4_form_key: group.fo4_form_key,
            fo4_editor_id: group.fo4_editor_id.clone(),
            role: start.role,
            source_rel: start.rel_key.clone(),
            event: start.event_name.clone(),
            event_guid: canonical_guid_string(start.event_guid),
        }];

        let stop_guid = group.stop.as_ref().map(|stop| {
            rows.push(ManifestRow {
                fo4_form_key: group.fo4_form_key,
                fo4_editor_id: group.fo4_editor_id.clone(),
                role: stop.role,
                source_rel: stop.rel_key.clone(),
                event: stop.event_name.clone(),
                event_guid: canonical_guid_string(stop.event_guid),
            });
            stop.event_guid
        });

        out.push(WwedPlanEntry {
            wwed_form_key,
            wwed_editor_id,
            start_guid: start.event_guid,
            stop_guid,
            manifest_rows: rows,
        });
    }
    Ok(out)
}

fn plan_to_manifest_json(plan: &[WwedPlanEntry], interner: &StringInterner) -> JsonValue {
    let mut rows_json = Vec::new();
    for entry in plan {
        for row in &entry.manifest_rows {
            rows_json.push(json!({
                "fo4_form_key": row.fo4_form_key.format(interner),
                "fo4_editor_id": row.fo4_editor_id,
                "role": row.role.as_str(),
                "source_rel": row.source_rel,
                "event": row.event,
                "event_guid": row.event_guid,
                "wwed_editor_id": entry.wwed_editor_id,
                "wwed_local_formid": format!("0x{:06X}", entry.wwed_form_key.local),
            }));
        }
    }
    JsonValue::Array(rows_json)
}

/// `WWED` = `EDID` + `WSED` (Start, 16 B) + optional `WTED` (End, 16 B). `struct:` codec subrecords reach the encoder as raw
/// `FieldValue::Bytes` (see `target_write::encode_value`).
fn build_wwed_record(
    target_fk: FormKey,
    wwed_eid: &str,
    start_guid: [u8; 16],
    stop_guid: Option<[u8; 16]>,
    interner: &StringInterner,
) -> Result<Record, PhaseError> {
    let wwed_sig = SigCode::from_str("WWED").map_err(|error| PhaseError::Internal(error.to_string()))?;
    let edid_sig = SubrecordSig::from_str("EDID").map_err(|error| PhaseError::Internal(error.to_string()))?;
    let wsed_sig = SubrecordSig::from_str("WSED").map_err(|error| PhaseError::Internal(error.to_string()))?;
    let wted_sig = SubrecordSig::from_str("WTED").map_err(|error| PhaseError::Internal(error.to_string()))?;

    let mut record = Record::new(wwed_sig, target_fk);
    let eid_sym = interner.intern(wwed_eid);
    record.eid = Some(eid_sym);
    record.fields.push(FieldEntry {
        sig: edid_sig,
        value: FieldValue::String(eid_sym),
    });
    record.fields.push(FieldEntry {
        sig: wsed_sig,
        value: FieldValue::Bytes(SmallVec::from_slice(&start_guid)),
    });
    if let Some(stop) = stop_guid {
        record.fields.push(FieldEntry {
            sig: wted_sig,
            value: FieldValue::Bytes(SmallVec::from_slice(&stop)),
        });
    }
    Ok(record)
}

fn bank_name_from_output_plugin(output_plugin_name: &str) -> String {
    Path::new(output_plugin_name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| output_plugin_name.to_string())
}

fn write_manifest(mod_path: &Path, manifest: &JsonValue) -> Result<(), PhaseError> {
    let dir = mod_path.join("debug").join("wwise");
    std::fs::create_dir_all(&dir).map_err(|e| PhaseError::Internal(e.to_string()))?;
    let text =
        serde_json::to_string_pretty(manifest).map_err(|e| PhaseError::Internal(e.to_string()))?;
    std::fs::write(dir.join("events_manifest.json"), text)
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
    Ok(())
}

/// Every HIRC object id in the vanilla banks plus every vanilla `sound/soundbanks/<id>.wem` stem: the ids a
/// generated object or media id must miss. `None` when no vanilla Starfield bank is reachable.
fn vanilla_wwise_ids(ctx: &PhaseCtx<'_>) -> Option<HashSet<u32>> {
    const DIR: &str = "sound/soundbanks/";
    let names: Vec<String> = match ctx.run.target_assets.as_deref() {
        Some(store) => store.list_assets(DIR, ""),
        None => std::fs::read_dir(ctx.target_extracted_dir?.join(DIR))
            .ok()?
            .filter_map(Result::ok)
            .map(|e| format!("{DIR}{}", e.file_name().to_string_lossy().to_ascii_lowercase()))
            .collect(),
    };
    let mut ids = HashSet::new();
    let mut banks = 0;
    for name in &names {
        let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<u32>().ok());
        if name.ends_with(".wem") {
            ids.extend(stem);
        } else if name.ends_with(".bnk") {
            let bytes = source_vfs::read(ctx.vanilla_target_file(name)?).ok()?;
            ids.extend(wwise::bnk::hirc_ids(&bytes).ok()?);
            banks += 1;
        }
    }
    (banks > 0).then_some(ids)
}

pub struct WwiseAudioPhase;

impl Phase for WwiseAudioPhase {
    fn name(&self) -> &'static str {
        "wwise_audio"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        run_bank(ctx)
    }
}

fn run_bank(ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
    let refs = enumerate_audio_refs(ctx)?;
    ctx.check_cancel()?;

    let mut resolved: Vec<(AudioRef, String)> = Vec::new();
    let mut inputs: Vec<BankInput> = Vec::new();
    let mut seen_keys: HashSet<(String, bool)> = HashSet::new();
    let mut unresolved = 0u32;

    for r in refs {
        match resolve_source_audio(ctx.source_extracted_dir, &r.source_rel_path) {
            Some((key, abs)) => {
                // One-shot uses of a file share one event (first role's mixer); a loop is its own event.
                if seen_keys.insert((key.clone(), r.role.kind().looping())) {
                    inputs.push(BankInput { source_rel_path: key.clone(), path: abs, kind: r.role.kind() });
                }
                resolved.push((r, key));
            }
            None => {
                unresolved += 1;
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                    phase: "wwise_audio",
                    level: LogLevel::Warn,
                    message: format!("wwise_audio: unresolved audio path: {}", r.source_rel_path),
                });
            }
        }
    }

    if inputs.is_empty() {
        write_manifest(ctx.mod_path, &JsonValue::Array(Vec::new()))?;
        return Ok(PhaseReport {
            warnings: unresolved,
            items_failed: unresolved,
            ..Default::default()
        });
    }

    let bank_name = bank_name_from_output_plugin(&ctx.run.config.output_plugin_name);
    let vanilla_ids = vanilla_wwise_ids(ctx).unwrap_or_else(|| {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "wwise_audio",
            level: LogLevel::Warn,
            message: "wwise_audio: no vanilla Starfield soundbanks reachable; generated Wwise ids are not checked against vanilla".into(),
        });
        HashSet::new()
    });

    // One bank build; its files go through the sink as one job's output.
    let jobs_core = crate::phase::sounds::asset_jobs_core(ctx);
    let mut bank_key = bank_name.clone();
    for input in &inputs {
        bank_key.push('\n');
        bank_key.push_str(&input.path.to_string_lossy());
    }
    let by = regen_core::JobRef {
        kind: regen_core::JobKind::Sound,
        key: regen_core::JobKey::new(regen_core::JobKind::Sound, bank_key.as_bytes(), &[]),
    };
    let mut assets_written = 0u32;
    let events = wwise::build_bank(&inputs, &bank_name, &vanilla_ids, &mut |rel, bytes| {
        let at = regen_core::DataPath::new(&rel).map_err(conv_core::error::ConversionError::external)?;
        match jobs_core.sink.receipt(&at) {
            Some(prev) => jobs_core.sink.rewrite(&at, &prev, &bytes, by),
            None => jobs_core.sink.put(&at, &bytes, by),
        }
        .map_err(conv_core::error::ConversionError::external)?;
        assets_written += 1;
        Ok(())
    })
    .map_err(|error| PhaseError::Internal(error.to_string()))?;
    regen_core::sink::store_receipts(ctx.mod_path, &jobs_core.sink.receipts())
        .map_err(|e| PhaseError::Internal(format!("wwise_audio: receipt store: {e}")))?;

    let joined = join_refs_with_events(&resolved, &events);
    let groups = group_joined_refs(joined);

    let state = ctx.run.mapper_state.as_mut().ok_or_else(|| {
        PhaseError::Internal(
            "wwise_audio: mapper_state not initialized; must run after translate".into(),
        )
    })?;
    let mut mapper = FormKeyMapper::from_state(state, &ctx.run.interner);
    let plan = {
        let interner = mapper.interner;
        let mut allocate = |sound: FormKey, eid: &str| {
            let identity = form(interner.resolve(sound.plugin).unwrap_or(""), sound.local);
            crate::fixups::allocate_keyed_or_vanilla(&mut mapper, SOUND_EVENT, identity, interner.intern(eid), SigCode(*b"WWED"))
                .map_err(|error| PhaseError::Internal(error.to_string()))
        };
        build_wwed_plan(&groups, &mut allocate)?
    };

    let mut records_added = 0u32;
    for entry in &plan {
        let record = build_wwed_record(
            entry.wwed_form_key,
            &entry.wwed_editor_id,
            entry.start_guid,
            entry.stop_guid,
            &ctx.run.interner,
        )?;
        add_record_native(
            ctx.run.target_handle_id,
            record,
            ctx.run.schema_target.as_ref(),
            &ctx.run.interner,
        )
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
        records_added += 1;
    }

    let manifest = plan_to_manifest_json(&plan, &ctx.run.interner);
    write_manifest(ctx.mod_path, &manifest)?;

    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
        phase: "wwise_audio",
        level: LogLevel::Info,
        message: format!(
            "wwise_audio: events={} wwed_records={records_added} unresolved={unresolved}",
            events.len()
        ),
    });

    Ok(PhaseReport {
        records_added,
        assets_written,
        warnings: unresolved,
        items_failed: unresolved,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_source_audio_prefers_xwm_then_wav_then_none() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("music/creationclub/_shared");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("explore_01.xwm"), b"xwm").unwrap();

        let (key, path) = resolve_source_audio(
            tmp.path(),
            r"data\Music\CreationClub\_Shared\Explore_01.wav",
        )
        .expect("should resolve to the .xwm sibling");
        assert_eq!(key, "music/creationclub/_shared/explore_01.xwm");
        assert!(path.is_file());

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sound/fx");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("boom.wav"), b"wav").unwrap();

        let (key, _path) =
            resolve_source_audio(tmp.path(), r"Sound\fx\boom.wav").expect("should resolve to .wav");
        assert_eq!(key, "sound/fx/boom.wav");

        let tmp = tempfile::tempdir().unwrap();
        assert!(resolve_source_audio(tmp.path(), r"data\Music\missing.wav").is_none());
    }

    #[test]
    fn an_activator_plays_its_activation_sound_and_a_compound_sound_its_first_child() {
        let interner = StringInterner::new();
        let plugin = interner.intern("Fallout4.esm");
        let field = |sig: &str, value| FieldEntry { sig: SubrecordSig::from_str(sig).unwrap(), value };
        let key = |local| FieldValue::FormKey(FormKey { local, plugin });
        let record = |sig: &str, local, fields: Vec<FieldEntry>| {
            let mut record = Record::new(SigCode::from_str(sig).unwrap(), FormKey { local, plugin });
            record.fields.extend(fields);
            record
        };
        let sounds = [record("SNDR", 1, vec![field("DNAM", key(2))]), record("SNDR", 2, vec![field("ANAM", FieldValue::String(interner.intern("click.wav")))])];
        let sndr = |fk: &FormKey| sounds.iter().find(|s| s.form_key == *fk).cloned();
        let played = |fields| audio_ref_from_activator(&record("ACTI", 3, fields), &interner, sndr).map(|r| (r.fo4_form_key.local, r.role, r.source_rel_path));
        assert_eq!(played(vec![field("SNAM", key(2)), field("VNAM", key(1))]), Some((3, AudioRole::Effect, "click.wav".into())));
        assert_eq!(played(vec![field("SNAM", key(2))]), Some((3, AudioRole::AmbienceLoop, "click.wav".into())));
        assert_eq!(played(Vec::new()), None);
    }

    #[test]
    fn door_refs_take_the_open_and_close_sndr_sounds_and_pair_up() {
        let interner = StringInterner::new();
        let plugin = interner.intern("Fallout4.esm");
        let (open, close) = (FormKey { local: 0x10FD05, plugin }, FormKey { local: 0x10FD04, plugin });
        let mut door = Record::new(SigCode::from_str("DOOR").unwrap(), FormKey { local: 0x1BED85, plugin });
        door.eid = Some(interner.intern("PaintedWoodDoorLoadC02"));
        for (sig, key) in [("SNAM", open), ("ANAM", close)] {
            door.fields.push(FieldEntry { sig: SubrecordSig::from_str(sig).unwrap(), value: FieldValue::FormKey(key) });
        }
        let path = |fk: &FormKey| Some(if *fk == open { r"Sound\fx\open.wav" } else { r"Sound\fx\close.wav" }.to_string());
        let refs = audio_refs_from_door(&door, &interner, path);
        assert_eq!(refs.iter().map(|r| (r.role, r.source_rel_path.as_str())).collect::<Vec<_>>(), [(AudioRole::DoorOpen, r"Sound\fx\open.wav"), (AudioRole::DoorClose, r"Sound\fx\close.wav")]);
        assert_eq!(refs[0].fo4_editor_id, "PaintedWoodDoorLoadC02");
        let joined = refs
            .iter()
            .map(|r| JoinedRef { fo4_form_key: r.fo4_form_key, fo4_editor_id: r.fo4_editor_id.clone(), role: r.role, rel_key: r.source_rel_path.clone(), event_name: "E".into(), event_guid: [0; 16] })
            .collect();
        let groups = group_joined_refs(joined);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].start.as_ref().map(|r| r.role), Some(AudioRole::DoorOpen));
        assert_eq!(groups[0].stop.as_ref().map(|r| r.role), Some(AudioRole::DoorClose));
        assert!(audio_refs_from_door(&door, &interner, |_| None).is_empty(), "a SNDR with no sound adds nothing");
    }

    #[test]
    fn canonical_guid_string_round_trips_through_wwise_encode() {
        let bytes: [u8; 16] = [
            0xF8, 0xFF, 0x40, 0x76, 0xA2, 0xE9, 0xFB, 0x73, 0xAF, 0xE8, 0xC0, 0xFF, 0x75, 0x14,
            0x8A, 0xF7,
        ];
        let guid = canonical_guid_string(bytes);
        let round_tripped = wwise::encode::guid_string_to_bytes(&guid).unwrap();
        assert_eq!(round_tripped, bytes);
    }

    fn is_valid_wwed_eid(eid: &str) -> bool {
        eid.starts_with("FO4SF_WWED_")
            && eid
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    }

    #[test]
    fn manifest_from_stubbed_bank_out_has_one_row_per_input_and_valid_wwed_eids() {
        let interner = StringInterner::new();
        let plugin = interner.intern("Fallout4.esm");
        let music_fk = FormKey {
            local: 0x1000,
            plugin,
        };
        let amb_fk = FormKey {
            local: 0x2000,
            plugin,
        };

        let resolved = vec![
            (
                AudioRef {
                    fo4_form_key: music_fk,
                    fo4_editor_id: "MusicTrackA".to_string(),
                    role: AudioRole::MusicStart,
                    source_rel_path: "music/a.xwm".to_string(),
                },
                "music/a.xwm".to_string(),
            ),
            (
                AudioRef {
                    fo4_form_key: music_fk,
                    fo4_editor_id: "MusicTrackA".to_string(),
                    role: AudioRole::MusicStop,
                    source_rel_path: "music/a_finale.xwm".to_string(),
                },
                "music/a_finale.xwm".to_string(),
            ),
            (
                AudioRef {
                    fo4_form_key: amb_fk,
                    fo4_editor_id: "AmbSpace".to_string(),
                    role: AudioRole::AmbienceLoop,
                    source_rel_path: "sound/fx/amb.xwm".to_string(),
                },
                "sound/fx/amb.xwm".to_string(),
            ),
        ];

        let event = |name: &str, guid: u8, rel: &str, kind| WwiseEvent {
            event_name: name.to_string(),
            event_guid: [guid; 16],
            source_rel_path: rel.to_string(),
            media_id: u32::from(guid),
            kind,
            stop: None,
        };
        let mut ambience = event("FO4SF_SOUND_FX_AMB_XWM_LOOP", 3, "sound/fx/amb.xwm", SoundKind::AmbienceLoop);
        ambience.stop = Some(wwise::StopEvent { event_name: "FO4SF_SOUND_FX_AMB_XWM_LOOP_Stop".into(), event_guid: [4; 16] });
        let events = vec![
            event("FO4SF_MUSIC_A_XWM", 1, "music/a.xwm", SoundKind::Music),
            event("FO4SF_MUSIC_A_FINALE_XWM", 2, "music/a_finale.xwm", SoundKind::Music),
            ambience,
        ];
        let joined = join_refs_with_events(&resolved, &events);
        assert_eq!(joined.len(), 4, "one joined ref per input, plus the loop's stop");

        let groups = group_joined_refs(joined);
        assert_eq!(
            groups.len(),
            2,
            "music pair collapses to 1 group, ambience is its own group"
        );

        let mut next_local = 0x900u32;
        let mut allocate = |_sound: FormKey, _eid: &str| {
            let fk = FormKey {
                local: next_local,
                plugin,
            };
            next_local += 1;
            Ok(fk)
        };
        let plan = build_wwed_plan(&groups, &mut allocate).unwrap();
        assert_eq!(plan.len(), 2, "one WWED per group");

        for entry in &plan {
            assert!(
                is_valid_wwed_eid(&entry.wwed_editor_id),
                "bad WWED EditorID: {}",
                entry.wwed_editor_id
            );
        }

        let manifest = plan_to_manifest_json(&plan, &interner);
        let rows = manifest.as_array().expect("manifest is a JSON array");
        assert_eq!(rows.len(), 4, "one manifest row per event");

        let text = serde_json::to_string(&manifest).unwrap();
        let reparsed: JsonValue = serde_json::from_str(&text).unwrap();
        assert_eq!(reparsed.as_array().unwrap().len(), 4);

        let music_rows: Vec<&JsonValue> = rows
            .iter()
            .filter(|r| r["fo4_form_key"] == "001000@Fallout4.esm")
            .collect();
        assert_eq!(music_rows.len(), 2);
        assert_eq!(
            music_rows[0]["wwed_editor_id"],
            music_rows[1]["wwed_editor_id"]
        );
        assert_eq!(
            music_rows[0]["wwed_local_formid"],
            music_rows[1]["wwed_local_formid"]
        );
        let roles: Vec<&str> = music_rows
            .iter()
            .map(|r| r["role"].as_str().unwrap())
            .collect();
        assert!(roles.contains(&"music_start"));
        assert!(roles.contains(&"music_stop"));

        let amb_rows: Vec<&JsonValue> = rows.iter().filter(|r| r["fo4_form_key"] == "002000@Fallout4.esm").collect();
        assert_eq!(amb_rows.iter().map(|r| r["role"].as_str().unwrap()).collect::<Vec<_>>(), ["ambience_loop", "ambience_stop"]);
        assert_eq!(amb_rows[1]["event"], "FO4SF_SOUND_FX_AMB_XWM_LOOP_Stop");
        assert_eq!(amb_rows[0]["wwed_local_formid"], amb_rows[1]["wwed_local_formid"], "the loop's WWED carries its stop");
        assert_eq!(
            amb_rows[0]["event_guid"].as_str().unwrap().matches('-').count(),
            4
        );
    }
}
