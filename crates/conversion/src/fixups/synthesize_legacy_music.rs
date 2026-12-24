use rustc_hash::{FxHashMap, FxHashSet};

use crate::fixups::{Fixup, FixupConfig, FixupError, FixupReport, allocate_keyed};
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::schema::AuthoringSchema;
use crate::session::PluginSession;

const SINGLE_TRACK: u64 = 1_859_641_416;
const SILENT_TRACK: u64 = 2_712_257_749;
/// DefaultBattle, the DOBJ battle_music of FalloutNV.esm and Fallout3.esm; FusionFramework plays it in place of FO4's battle music in the converted worlds.
const DEFAULT_BATTLE: u32 = 0x08_957D;
/// FNV's and FO3's DefaultPublic, DefaultDungeon, DefaultExplore and DefaultBase.
const DEFAULT_PUBLIC: u32 = 0x09_0906;
const DEFAULT_DUNGEON: u32 = 0x09_0907;
const DEFAULT_EXPLORE: u32 = 0x09_0908;
const DEFAULT_BASE: u32 = 0x09_0CE7;
/// MSET NAM1 "Battle Set", "Location Set", "Dungeon Set".
const BATTLE_SET: u64 = 0;
const LOCATION_SET: u64 = 1;
const DUNGEON_SET: u64 = 2;
/// A battle set's loop, a location set's day and night outer, middle and inner tracks, a dungeon set's three.
const MEDIA_SET_TRACK_FIELDS: [(u64, &[&str]); 3] = [
    (BATTLE_SET, &["NAM2"]),
    (LOCATION_SET, &["NAM2", "NAM3", "NAM4", "NAM5", "NAM6", "NAM7"]),
    (DUNGEON_SET, &["NAM2", "NAM3", "NAM4"]),
];
/// FO4's MUSSpecialDeath: Plays One Selection | Abrupt Transition | Cycle Tracks, priority 2, no fade.
const DEATH_SETTINGS: MusicSettings = (0x07, 2, 0, 0.0);
/// FO4's _MUSExploreSILENT30, the track of its silent music type `_NONE`.
const SILENT_TRACK_SECONDS: f32 = 30.0;

/// MUSC FNAM flags (1 Plays One Selection, 2 Abrupt Transition, 4 Cycle Tracks, 0x20 Ducks Current Track), PNAM
/// priority and ducking, WNAM fade.
type MusicSettings = (u64, u64, u64, f32);

/// How a converted music type plays. FO4's music stack plays the lowest priority and a tie keeps the current type,
/// so each role needs its own.
#[derive(Clone, Copy)]
enum MusicRole {
    Battle,
    /// A cell's or worldspace's music: it plays until the player leaves.
    Location,
    /// A type with no file (FNV and FO3 `1NoMusic`), which silences location music.
    Silence,
    /// Played by GECK `PlayMusic`, which plays at once over location music. `loops`: several tracks, or a positive FNV ANAM dB.
    Scripted { loops: bool },
}

/// Oblivion has no music types: its engine plays a `Data\Music` folder by the cell's or worldspace's music (Default, Public, Dungeon),
/// in combat and when the player dies. These stand in for them.
pub const OBLIVION_MUSIC: [(&str, &str); 5] = [
    ("OblivionMusicExplore", "Explore"),
    ("OblivionMusicPublic", "Public"),
    ("OblivionMusicDungeon", "Dungeon"),
    ("OblivionMusicBattle", "Battle"),
    ("OblivionMusicDeath", "Special/death.mp3"),
];

pub struct SynthesizeLegacyMusicFixup;

impl Fixup for SynthesizeLegacyMusicFixup {
    fn name(&self) -> &'static str {
        "synthesize_legacy_music"
    }

    fn uses_session(&self) -> bool {
        true
    }

    fn applies_to_session(&self, session: &PluginSession, _config: &FixupConfig) -> bool {
        let source_game = session
            .source_slot_opt()
            .and_then(|slot| slot.parsed.game.as_deref());
        let target_game = session.target_slot().parsed.game.as_deref();
        matches!(source_game, Some("fnv" | "fo3" | "oblivion")) && target_game == Some("fo4")
    }

    fn run_with_session(
        &self,
        session: &mut PluginSession,
        mapper: &mut FormKeyMapper,
        config: &FixupConfig,
    ) -> Result<FixupReport, FixupError> {
        if session.source_slot_opt().and_then(|slot| slot.parsed.game.as_deref()) == Some("oblivion") {
            return synthesize_oblivion_music(session, mapper, config);
        }
        let source_schema = session
            .source_schema()
            .map_err(|error| FixupError::HandleError(error.to_string()))?;
        let target_schema = session
            .schema()
            .map_err(|error| FixupError::HandleError(error.to_string()))?;
        let musc_sig = sig("MUSC")?;
        let fnam_sig = subrecord("FNAM")?;
        let anam_sig = subrecord("ANAM")?;
        let media_set_tracks = media_set_tracks(session, mapper, source_schema.as_ref())?;
        let location_music = location_music(session, mapper)?;

        let mut music_types = Vec::new();
        let mut tracks_by_path = FxHashMap::default();
        let mut added_tracks = Vec::new();
        let mut silent_track = None;
        let mut report = FixupReport::empty();

        let mut source_form_keys = session
            .source_form_keys_of_sig(musc_sig, mapper.interner)
            .map_err(|error| FixupError::HandleError(error.to_string()))?;
        source_form_keys.sort_unstable_by_key(|form_key| form_key.local);

        for source_fk in source_form_keys {
            let Some(target_fk) = mapper.lookup(source_fk) else {
                continue;
            };
            let source = session
                .source_record_decoded(&source_fk, source_schema.as_ref(), mapper.interner)
                .map_err(|error| FixupError::HandleError(error.to_string()))?;
            let legacy_path = string_field(&source, fnam_sig, mapper).unwrap_or_default();
            let battle = source_fk.local == DEFAULT_BATTLE;
            let mut tracks = matching_tracks(&legacy_path, &config.legacy_music_tracks);
            // FNV's default music types name FO3's folders, which it doesn't ship; they play media sets (MSET), a type FO4 lacks, each pooling every set of its kind.
            if let Some(kind) = media_set_pool(source_fk.local).filter(|_| tracks.is_empty()) {
                for path in media_set_tracks.get(&kind).into_iter().flatten() {
                    for track in matching_tracks(path, &config.legacy_music_tracks) {
                        if !tracks.iter().any(|known| std::ptr::eq(*known, track)) {
                            tracks.push(track);
                        }
                    }
                }
            }
            let mut track_form_keys = Vec::with_capacity(tracks.len().max(1));

            for track in tracks {
                let key = track.track_path.to_ascii_lowercase();
                let track_fk = if let Some(existing) = tracks_by_path.get(&key).copied() {
                    existing
                } else {
                    let track_fk = allocate_keyed(mapper, "MUST.legacy_track", &key)?;
                    let editor_id = generated_editor_id(
                        source.eid.and_then(|eid| mapper.interner.resolve(eid)),
                        added_tracks.len() + 1,
                    );
                    added_tracks.push(build_single_track(
                        track_fk,
                        &editor_id,
                        &track.track_path,
                        mapper,
                    )?);
                    tracks_by_path.insert(key, track_fk);
                    track_fk
                };
                track_form_keys.push(track_fk);
            }

            if track_form_keys.is_empty() {
                let track_fk = if let Some(existing) = silent_track {
                    existing
                } else {
                    let track_fk = allocate_keyed(mapper, "MUST.singleton", "LegacyMusicMissingTrack")?;
                    added_tracks.push(build_silent_track(track_fk, mapper)?);
                    silent_track = Some(track_fk);
                    track_fk
                };
                track_form_keys.push(track_fk);
                if !legacy_path.is_empty() {
                    report.warnings.push(mapper.interner.intern(&format!(
                        "synthesize_legacy_music:no_tracks:{:06X}:{}",
                        source_fk.local, legacy_path
                    )));
                }
            }

            let mut target = session
                .record_decoded(&target_fk, target_schema.as_ref(), mapper.interner)
                .map_err(|error| FixupError::HandleError(error.to_string()))?;
            let loops = track_form_keys.len() > 1
                || source.fields.iter().any(|entry| entry.sig == anam_sig && matches!(entry.value, FieldValue::Float(db) if db > 0.0));
            let role = if battle {
                MusicRole::Battle
            } else if legacy_path.is_empty() {
                MusicRole::Silence
            } else if location_music.contains(&source_fk) {
                MusicRole::Location
            } else {
                MusicRole::Scripted { loops }
            };
            let (editor_id, settings) = (target.eid.or(source.eid), music_settings(role));
            populate_music_type(&mut target, editor_id, track_form_keys, settings, mapper)?;
            music_types.push(target);
        }

        report.records_added = session
            .add_records(added_tracks, target_schema.as_ref(), mapper.interner)
            .map_err(|error| FixupError::HandleError(error.to_string()))?
            .try_into()
            .unwrap_or(u32::MAX);
        report.records_changed = session
            .replace_records_contents(music_types, target_schema.as_ref(), mapper.interner)
            .map_err(|error| FixupError::HandleError(error.to_string()))?
            .try_into()
            .unwrap_or(u32::MAX);
        Ok(report)
    }
}

/// Makes [`OBLIVION_MUSIC`] from the run's music folders and gives every worldspace and interior its type.
fn synthesize_oblivion_music(
    session: &mut PluginSession,
    mapper: &mut FormKeyMapper,
    config: &FixupConfig,
) -> Result<FixupReport, FixupError> {
    let handle_error = |error: crate::session::SessionError| FixupError::HandleError(error.to_string());
    let target_schema = session.schema().map_err(handle_error)?;
    let mut report = FixupReport::empty();
    let mut records = Vec::new();
    let mut types = FxHashMap::default();
    for (editor_id, folder) in OBLIVION_MUSIC {
        let tracks = matching_tracks(folder, &config.legacy_music_tracks);
        if tracks.is_empty() {
            report.warnings.push(mapper.interner.intern(&format!("synthesize_legacy_music:no_tracks:{editor_id}:{folder}")));
            continue;
        }
        let music_fk = allocate_keyed(mapper, "MUSC.ob", editor_id)?;
        let mut track_form_keys = Vec::with_capacity(tracks.len());
        for track in tracks {
            let track_fk = allocate_keyed(mapper, "MUST.ob_track", format_args!("{editor_id}|{}", track.track_path.to_ascii_lowercase()))?;
            let track_editor_id = generated_editor_id(Some(editor_id), track_form_keys.len() + 1);
            records.push(build_single_track(track_fk, &track_editor_id, &track.track_path, mapper)?);
            track_form_keys.push(track_fk);
        }
        let settings = match editor_id {
            "OblivionMusicDeath" => DEATH_SETTINGS,
            "OblivionMusicBattle" => music_settings(MusicRole::Battle),
            _ => music_settings(MusicRole::Location),
        };
        let mut music = Record::new(sig("MUSC")?, music_fk);
        populate_music_type(&mut music, Some(mapper.interner.intern(editor_id)), track_form_keys, settings, mapper)?;
        records.push(music);
        types.insert(editor_id, music_fk);
    }
    report.records_added = session.add_records(records, target_schema.as_ref(), mapper.interner).map_err(handle_error)?.try_into().unwrap_or(u32::MAX);
    report.records_changed = assign_oblivion_music(session, mapper, &types)?;
    Ok(report)
}

/// Oblivion's music (WRLD SNAM, CELL XCMT): 0 Default, 1 Public, 2 Dungeon. A worldspace's Default is explore music,
/// an interior's is dungeon music, as Oblivion plays them. Exterior cells play their worldspace's.
fn assign_oblivion_music(
    session: &mut PluginSession,
    mapper: &FormKeyMapper,
    types: &FxHashMap<&str, FormKey>,
) -> Result<u32, FixupError> {
    let handle_error = |error: crate::session::SessionError| FixupError::HandleError(error.to_string());
    let source_schema = session.source_schema().map_err(handle_error)?;
    let target_schema = session.schema().map_err(handle_error)?;
    let mut changed = Vec::new();
    for (record_sig, music_sig, field_sig) in [("WRLD", "SNAM", "ZNAM"), ("CELL", "XCMT", "XCMO")] {
        let (music_sig, field_subrecord) = (subrecord(music_sig)?, subrecord(field_sig)?);
        let mut sources = session.source_form_keys_of_sig(sig(record_sig)?, mapper.interner).map_err(handle_error)?;
        sources.sort_unstable_by_key(|form_key| form_key.local);
        for source_fk in sources {
            let Some(target_fk) = mapper.lookup(source_fk) else { continue };
            let interior = record_sig == "CELL";
            // A missing target or an exterior cell (terrain makes FO4's exteriors) is skipped.
            if interior && !matches!(session.record_has_any_subrecord(&target_fk, &["XCLC"]), Ok(false)) {
                continue;
            }
            let source = session.source_record_decoded(&source_fk, source_schema.as_ref(), mapper.interner).map_err(handle_error)?;
            let music = source.fields.iter().find(|entry| entry.sig == music_sig).and_then(|entry| enum_value(&entry.value));
            let editor_id = match music {
                Some(1) => "OblivionMusicPublic",
                Some(2) => "OblivionMusicDungeon",
                _ if interior => "OblivionMusicDungeon",
                _ => "OblivionMusicExplore",
            };
            let Some(&music_type) = types.get(editor_id) else { continue };
            let Ok(mut target) = session.record_decoded(&target_fk, target_schema.as_ref(), mapper.interner) else { continue };
            if target.fields.iter().any(|entry| entry.sig == field_subrecord) {
                continue;
            }
            target.fields.push(field(field_sig, FieldValue::FormKey(music_type))?);
            changed.push(target);
        }
    }
    Ok(session
        .replace_records_contents(changed, target_schema.as_ref(), mapper.interner)
        .map_err(handle_error)?
        .try_into()
        .unwrap_or(u32::MAX))
}

/// An enum subrecord's number, whether it decodes bare or as a one-field struct.
fn enum_value(value: &FieldValue) -> Option<u64> {
    match value {
        FieldValue::Uint(number) => Some(*number),
        FieldValue::Int(number) => u64::try_from(*number).ok(),
        FieldValue::Struct(fields) => fields.first().and_then(|(_, value)| enum_value(value)),
        _ => None,
    }
}

fn matching_tracks<'a>(
    legacy_path: &str,
    tracks: &'a [crate::run::LegacyMusicTrackRow],
) -> Vec<&'a crate::run::LegacyMusicTrackRow> {
    let wanted = normalize_legacy_path(legacy_path);
    if wanted.is_empty() {
        return Vec::new();
    }
    let names_file = has_extension(&wanted);
    tracks
        .iter()
        .filter(|track| {
            let relative = normalize_legacy_path(&track.legacy_relative_path);
            if names_file {
                paths_name_same_track(&relative, &wanted)
            } else {
                relative
                    .strip_prefix(&wanted)
                    .is_some_and(|suffix| suffix.starts_with('/'))
            }
        })
        .collect()
}

fn paths_name_same_track(left: &str, right: &str) -> bool {
    without_audio_extension(left) == without_audio_extension(right)
}

fn without_audio_extension(path: &str) -> &str {
    path.rsplit_once('.')
        .map_or(path, |(stem, extension)| match extension {
            "mp3" | "ogg" | "wav" | "xwm" => stem,
            _ => path,
        })
}

fn has_extension(path: &str) -> bool {
    path.rsplit_once('/')
        .map_or(path, |(_, name)| name)
        .rsplit_once('.')
        .is_some_and(|(_, extension)| !extension.is_empty())
}

fn normalize_legacy_path(path: &str) -> String {
    let normalized = path.trim().replace('\\', "/");
    let trimmed = normalized.trim_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["data/music/", "music/"] {
        if let Some(relative) = lower.strip_prefix(prefix) {
            return relative.trim_matches('/').to_string();
        }
    }
    lower
}

/// The media set kind (MSET NAM1) FNV's default music type `object_id` pools when its folder has no tracks.
fn media_set_pool(object_id: u32) -> Option<u64> {
    match object_id {
        DEFAULT_BATTLE => Some(BATTLE_SET),
        DEFAULT_EXPLORE | DEFAULT_PUBLIC => Some(LOCATION_SET),
        DEFAULT_DUNGEON | DEFAULT_BASE => Some(DUNGEON_SET),
        _ => None,
    }
}

fn media_set_track_fields(kind: u64) -> &'static [&'static str] {
    MEDIA_SET_TRACK_FIELDS.iter().find(|(set, _)| *set == kind).map_or(&[], |(_, fields)| fields)
}

/// The tracks a media set's raw subrecords name, for the asset collector: (field, Music-relative path).
pub fn media_set_track_paths<'a>(subrecords: &[(&'a str, &'a [u8])]) -> Vec<(&'a str, String)> {
    let kind = subrecords.iter().find(|(signature, _)| *signature == "NAM1").and_then(|(_, data)| data.get(..4)).map(|kind| u32::from_le_bytes(kind.try_into().unwrap()) as u64);
    let fields = kind.map_or(&[][..], media_set_track_fields);
    subrecords
        .iter()
        .copied()
        .filter(|(signature, _)| fields.contains(signature))
        .map(|(signature, data)| (signature, String::from_utf8_lossy(data).trim_end_matches('\0').trim().to_owned()))
        .filter(|(_, path)| !path.is_empty())
        .collect()
}

/// Every media set's tracks by kind, in FormID order.
fn media_set_tracks(
    session: &mut PluginSession,
    mapper: &FormKeyMapper,
    source_schema: &AuthoringSchema,
) -> Result<FxHashMap<u64, Vec<String>>, FixupError> {
    let nam1 = subrecord("NAM1")?;
    let mut sets = session
        .source_form_keys_of_sig(sig("MSET")?, mapper.interner)
        .map_err(|error| FixupError::HandleError(error.to_string()))?;
    sets.sort_unstable_by_key(|form_key| form_key.local);
    let mut tracks: FxHashMap<u64, Vec<String>> = FxHashMap::default();
    for form_key in sets {
        let set = session
            .source_record_decoded(&form_key, source_schema, mapper.interner)
            .map_err(|error| FixupError::HandleError(error.to_string()))?;
        let Some(kind) = set.fields.iter().find(|entry| entry.sig == nam1).and_then(|entry| enum_value(&entry.value)) else {
            continue;
        };
        for name in media_set_track_fields(kind) {
            if let Some(path) = string_field(&set, subrecord(name)?, mapper).filter(|path| !path.is_empty()) {
                tracks.entry(kind).or_default().push(path);
            }
        }
    }
    Ok(tracks)
}

fn music_settings(role: MusicRole) -> MusicSettings {
    match role {
        // FO4's MUSzCombat: at the location music's priority it would tie with it and never play.
        MusicRole::Battle => (0x24, 8, 10_000, 20.0),
        MusicRole::Location => (4, 90, 0, 12.0),
        // FO4's `_NONE`, which loops a silent track above its location music (80 to 90).
        MusicRole::Silence => (0, 60, 0, 0.0),
        // Priority between combat and silence. Abrupt Transition cuts the music it replaces, as GECK PlayMusic does, and marks the type
        // as made for scripts: FusionPapyrus's PlayMusic plays it as these flags say.
        MusicRole::Scripted { loops } => (if loops { 0x06 } else { 0x03 }, 50, 0, 12.0),
    }
}

/// The source music types a CELL (XCMO) or WRLD (ZNAM) of this plugin plays as its location music.
fn location_music(session: &mut PluginSession, mapper: &FormKeyMapper) -> Result<FxHashSet<FormKey>, FixupError> {
    let source_id = session.source_id().ok_or_else(|| FixupError::HandleError("session has no source handle".into()))?;
    let scan = session.handle_raw_scan(source_id).map_err(|error| FixupError::HandleError(error.to_string()))?;
    let mut played = FxHashSet::default();
    for (record_sig, music_sig) in [("CELL", "XCMO"), ("WRLD", "ZNAM")] {
        for raw_form_id in scan.raw_form_ids_of_sig(sig(record_sig)?) {
            scan.with_record_subrecords(raw_form_id, |subrecords| {
                played.extend(
                    subrecords
                        .iter()
                        .filter(|subrecord| subrecord.signature.as_str() == music_sig)
                        .filter_map(|subrecord| subrecord.data.get(..4))
                        .map(|music| u32::from_le_bytes(music.try_into().unwrap())),
                );
            });
        }
    }
    Ok(scan
        .record_identities_of_sig(sig("MUSC")?)
        .filter(|(_, raw_form_id)| played.contains(raw_form_id))
        .map(|(key, _)| FormKey { local: key.object_id, plugin: mapper.interner.intern(&key.plugin) })
        .collect())
}

fn populate_music_type(
    target: &mut Record,
    editor_id: Option<conv_legacy_model::sym::Sym>,
    track_form_keys: Vec<FormKey>,
    (flags, priority, ducking, fade): MusicSettings,
    mapper: &FormKeyMapper,
) -> Result<(), FixupError> {
    target.eid = editor_id;
    target.fields.clear();
    if let Some(editor_id) = editor_id {
        target
            .fields
            .push(field("EDID", FieldValue::String(editor_id))?);
    }
    target.fields.push(field("FNAM", FieldValue::Uint(flags))?);
    target.fields.push(field(
        "PNAM",
        FieldValue::Struct(vec![
            (mapper.interner.intern("priority"), FieldValue::Uint(priority)),
            (mapper.interner.intern("ducking_db"), FieldValue::Uint(ducking)),
        ]),
    )?);
    target.fields.push(field("WNAM", FieldValue::Float(fade))?);
    target.fields.push(field(
        "TNAM",
        FieldValue::List(
            track_form_keys
                .into_iter()
                .map(FieldValue::FormKey)
                .collect(),
        ),
    )?);
    Ok(())
}

fn build_single_track(
    form_key: FormKey,
    editor_id: &str,
    track_path: &str,
    mapper: &FormKeyMapper,
) -> Result<Record, FixupError> {
    let mut record = Record::new(sig("MUST")?, form_key);
    let eid = mapper.interner.intern(editor_id);
    record.eid = Some(eid);
    record.fields.push(field("EDID", FieldValue::String(eid))?);
    record
        .fields
        .push(field("CNAM", FieldValue::Uint(SINGLE_TRACK))?);
    record.fields.push(field(
        "ANAM",
        FieldValue::String(mapper.interner.intern(track_path)),
    )?);
    Ok(record)
}

fn build_silent_track(form_key: FormKey, mapper: &FormKeyMapper) -> Result<Record, FixupError> {
    let mut record = Record::new(sig("MUST")?, form_key);
    let eid = mapper.interner.intern("LegacyMusicMissingTrack");
    record.eid = Some(eid);
    record.fields.push(field("EDID", FieldValue::String(eid))?);
    record
        .fields
        .push(field("CNAM", FieldValue::Uint(SILENT_TRACK))?);
    // A silent track with no duration ends on its first update, so its type would end at once instead of silencing.
    record.fields.push(field("FLTV", FieldValue::Float(SILENT_TRACK_SECONDS))?);
    Ok(record)
}

fn generated_editor_id(source_editor_id: Option<&str>, index: usize) -> String {
    let base: String = source_editor_id
        .unwrap_or("LegacyMusic")
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || *character == '_')
        .collect();
    format!("{base}_Track_{index:03}")
}

fn string_field(record: &Record, sig: SubrecordSig, mapper: &FormKeyMapper) -> Option<String> {
    record
        .fields
        .iter()
        .find(|entry| entry.sig == sig)
        .and_then(|entry| match entry.value {
            FieldValue::String(value) => mapper.interner.resolve(value).map(str::to_owned),
            _ => None,
        })
}

pub(crate) fn field(signature: &str, value: FieldValue) -> Result<FieldEntry, FixupError> {
    Ok(FieldEntry {
        sig: subrecord(signature)?,
        value,
    })
}

pub(crate) fn sig(signature: &str) -> Result<SigCode, FixupError> {
    SigCode::from_str(signature).map_err(|error| FixupError::SchemaError(error.to_string()))
}

pub(crate) fn subrecord(signature: &str) -> Result<SubrecordSig, FixupError> {
    SubrecordSig::from_str(signature).map_err(|error| FixupError::SchemaError(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
    use conv_legacy_model::record::Record;
    use crate::session::open_session;
    use conv_legacy_model::sym::StringInterner;
    use esp_authoring_core::plugin_runtime::plugin_handle_new_native;

    #[test]
    fn file_paths_match_only_the_named_track() {
        let rows = vec![crate::run::LegacyMusicTrackRow {
            legacy_relative_path: "SCR/DeathStinger.ogg".into(),
            source_path: "C:/FNV/Music/SCR/DeathStinger.ogg".into(),
            asset_path: "Music/Port/FNV/SCR/DeathStinger.xwm".into(),
            track_path: "Data\\Music\\Port\\FNV\\SCR\\DeathStinger.xwm".into(),
        }];
        assert_eq!(matching_tracks("SCR/DeathStinger.mp3", &rows).len(), 1);
        assert_eq!(matching_tracks("SCR/DeathStinger.wav", &rows).len(), 1);
        assert_eq!(matching_tracks("SCR/Other.mp3", &rows).len(), 0);
    }

    #[test]
    fn creates_fo4_tracks_and_populates_the_converted_music_type() {
        let interner = StringInterner::new();
        let source_name = "FalloutNV.esm";
        let target_name = "FalloutNV.esm";
        let source_handle = plugin_handle_new_native(source_name, Some("fnv")).unwrap();
        let target_handle = plugin_handle_new_native(target_name, Some("fo4")).unwrap();
        let source_fk = FormKey {
            local: 0x90908,
            plugin: interner.intern(source_name),
        };
        let target_fk = FormKey {
            local: 0x90908,
            plugin: interner.intern(target_name),
        };
        let source_no_music_fk = FormKey {
            local: 0x8A6D4,
            plugin: interner.intern(source_name),
        };
        let target_no_music_fk = FormKey {
            local: 0x8A6D4,
            plugin: interner.intern(target_name),
        };
        let editor_id = interner.intern("DefaultExplore");
        let no_music_editor_id = interner.intern("1NoMusic");

        let mut source_record = Record::new(SigCode::from_str("MUSC").unwrap(), source_fk);
        source_record.eid = Some(editor_id);
        source_record
            .fields
            .push(field("EDID", FieldValue::String(editor_id)).unwrap());
        source_record
            .fields
            .push(field("FNAM", FieldValue::String(interner.intern("Explore\\"))).unwrap());
        let mut target_record = Record::new(SigCode::from_str("MUSC").unwrap(), target_fk);
        target_record.eid = Some(editor_id);
        target_record
            .fields
            .push(field("EDID", FieldValue::String(editor_id)).unwrap());

        let mut source_no_music =
            Record::new(SigCode::from_str("MUSC").unwrap(), source_no_music_fk);
        source_no_music.eid = Some(no_music_editor_id);
        source_no_music
            .fields
            .push(field("EDID", FieldValue::String(no_music_editor_id)).unwrap());
        let mut target_no_music =
            Record::new(SigCode::from_str("MUSC").unwrap(), target_no_music_fk);
        target_no_music.eid = Some(no_music_editor_id);
        target_no_music
            .fields
            .push(field("EDID", FieldValue::String(no_music_editor_id)).unwrap());

        for (handle, records) in [
            (source_handle, vec![source_record, source_no_music]),
            (target_handle, vec![target_record, target_no_music]),
        ] {
            let mut session = open_session(handle, None).unwrap();
            let schema = session.schema().unwrap();
            session
                .add_records(records, schema.as_ref(), &interner)
                .unwrap();
        }

        let mut mapper_state = MapperState::new(
            std::iter::empty(),
            MapperOptions {
                output_plugin_name: target_name.into(),
                generated_object_id_floor: 0xA0000,
                ..Default::default()
            },
        );
        let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &interner);
        mapper.add_mapping(source_fk, target_fk);
        mapper.add_mapping(source_no_music_fk, target_no_music_fk);
        let config = FixupConfig {
            legacy_music_tracks: vec![crate::run::LegacyMusicTrackRow {
                legacy_relative_path: "Explore/Explore_01.mp3".into(),
                source_path: "C:/FNV/Music/Explore/Explore_01.mp3".into(),
                asset_path: "Music/FalloutNV/FNV/Explore/Explore_01.xwm".into(),
                track_path: "Data\\Music\\FalloutNV\\FNV\\Explore\\Explore_01.xwm".into(),
            }],
            ..Default::default()
        };
        let mut session = open_session(target_handle, Some(source_handle)).unwrap();
        let report = SynthesizeLegacyMusicFixup
            .run_with_session(&mut session, &mut mapper, &config)
            .unwrap();
        assert_eq!(report.records_added, 2);
        assert_eq!(report.records_changed, 2);
        assert!(report.warnings.is_empty());
        let run_ids = mapper.state().converter_ids.run_text();
        for key in [r"MUST.legacy_track|data\music\falloutnv\fnv\explore\explore_01.xwm", "MUST.singleton|LegacyMusicMissingTrack"] {
            assert!(run_ids.contains(&format!("\t{key}\n")), "{key} in {run_ids}");
        }

        let schema = session.schema().unwrap();
        let music_type = session
            .record_decoded(&target_fk, schema.as_ref(), &interner)
            .unwrap();
        let tracks = music_type
            .fields
            .iter()
            .find(|entry| entry.sig.as_str() == "TNAM")
            .map(|entry| &entry.value);
        let Some(FieldValue::List(track_values)) = tracks else {
            panic!("converted MUSC has no TNAM track list");
        };
        let [FieldValue::FormKey(track_fk)] = track_values.as_slice() else {
            panic!("converted MUSC did not reference exactly one MUST");
        };
        let track = session
            .record_decoded(track_fk, schema.as_ref(), &interner)
            .unwrap();
        let track_path = track
            .fields
            .iter()
            .find(|entry| entry.sig.as_str() == "ANAM")
            .and_then(|entry| match entry.value {
                FieldValue::String(path) => interner.resolve(path),
                _ => None,
            });
        assert_eq!(
            track_path,
            Some("Data\\Music\\FalloutNV\\FNV\\Explore\\Explore_01.xwm")
        );
        let no_music = session
            .record_decoded(&target_no_music_fk, schema.as_ref(), &interner)
            .unwrap();
        assert!(
            no_music
                .fields
                .iter()
                .any(|entry| entry.sig.as_str() == "TNAM"),
            "intentional no-music records still need a valid silent MUST list"
        );
    }

    #[test]
    fn default_battle_pools_the_battle_set_loops_with_fo4_battle_settings() {
        let interner = StringInterner::new();
        let name = "FalloutNV.esm";
        let source_handle = plugin_handle_new_native(name, Some("fnv")).unwrap();
        let target_handle = plugin_handle_new_native(name, Some("fo4")).unwrap();
        let key = |local| FormKey { local, plugin: interner.intern(name) };
        let text = |value: &str| FieldValue::String(interner.intern(value));
        let record = |signature: &str, local: u32, editor_id: &str, fields: Vec<(&str, FieldValue)>| {
            let mut record = Record::new(SigCode::from_str(signature).unwrap(), key(local));
            record.eid = Some(interner.intern(editor_id));
            record.fields.push(field("EDID", text(editor_id)).unwrap());
            record.fields.extend(fields.into_iter().map(|(sig, value)| field(sig, value).unwrap()));
            record
        };
        let (good, evil) = ("bttl/good1/mus_bttl_lp_good1_rural_full.mp3", "bttl/evil1/mus_bttl_lp_evil1_full.mp3");
        let set = |local, editor_id, kind, path: &str| {
            record("MSET", local, editor_id, vec![("NAM1", FieldValue::Uint(kind)), ("NAM2", text(&path.replace('/', "\\")))])
        };
        let source = vec![
            record("MUSC", DEFAULT_BATTLE, "DefaultBattle", vec![("FNAM", text("Battle\\"))]),
            set(0x1000, "BattleGood", BATTLE_SET, good),
            set(0x1001, "LocationDay", 1, "loc/day/mus_loc_day.mp3"),
            set(0x1002, "BattleEvil", BATTLE_SET, evil),
            set(0x1003, "BattleGoodAgain", BATTLE_SET, good),
        ];
        let target = vec![record("MUSC", DEFAULT_BATTLE, "DefaultBattle", Vec::new())];
        for (handle, records) in [(source_handle, source), (target_handle, target)] {
            let mut session = open_session(handle, None).unwrap();
            let schema = session.schema().unwrap();
            session.add_records(records, schema.as_ref(), &interner).unwrap();
        }

        let mut mapper_state = MapperState::new(
            std::iter::empty(),
            MapperOptions { output_plugin_name: name.into(), generated_object_id_floor: 0xA0000, ..Default::default() },
        );
        let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &interner);
        mapper.add_mapping(key(DEFAULT_BATTLE), key(DEFAULT_BATTLE));
        let track_path = |relative: &str| format!("Data\\Music\\FalloutNV\\FNV\\{}", relative.replace('/', "\\"));
        let config = FixupConfig {
            legacy_music_tracks: [good, evil, "loc/day/mus_loc_day.mp3"]
                .map(|relative| crate::run::LegacyMusicTrackRow {
                    legacy_relative_path: relative.into(),
                    source_path: format!("C:/FNV/Music/{relative}"),
                    asset_path: format!("Music/FalloutNV/FNV/{relative}"),
                    track_path: track_path(relative),
                })
                .into(),
            ..Default::default()
        };
        let mut session = open_session(target_handle, Some(source_handle)).unwrap();
        let report = SynthesizeLegacyMusicFixup.run_with_session(&mut session, &mut mapper, &config).unwrap();
        assert_eq!((report.records_added, report.records_changed), (2, 1));
        assert!(report.warnings.is_empty());

        let schema = session.schema().unwrap();
        let value = |record: &Record, sig: &str| {
            record.fields.iter().find(|entry| entry.sig.as_str() == sig).map(|entry| entry.value.clone())
        };
        let battle = session.record_decoded(&key(DEFAULT_BATTLE), schema.as_ref(), &interner).unwrap();
        assert_eq!(value(&battle, "FNAM"), Some(FieldValue::Uint(0x24)));
        assert_eq!(value(&battle, "WNAM"), Some(FieldValue::Float(20.0)));
        let Some(FieldValue::Bytes(pnam)) = value(&battle, "PNAM") else { panic!("battle music has no PNAM") };
        assert_eq!(pnam.as_slice(), [8u16.to_le_bytes(), 10_000u16.to_le_bytes()].concat());
        let Some(FieldValue::List(tracks)) = value(&battle, "TNAM") else { panic!("battle music has no TNAM") };
        let paths: Vec<String> = tracks
            .iter()
            .map(|track| {
                let FieldValue::FormKey(track) = track else { panic!("TNAM entry is not a form") };
                let track = session.record_decoded(track, schema.as_ref(), &interner).unwrap();
                let Some(FieldValue::String(path)) = value(&track, "ANAM") else { panic!("battle track has no ANAM") };
                interner.resolve(path).unwrap().to_owned()
            })
            .collect();
        assert_eq!(paths, [track_path(good), track_path(evil)]);
    }

    #[test]
    fn music_types_take_the_settings_of_how_cells_and_scripts_play_them() {
        let (lobby, stinger, slides, no_music) = (0x08_F640u32, 0x14_E861, 0x16_B002, 0x08_A6D4);
        let interner = StringInterner::new();
        let name = "FalloutNV.esm";
        let source_handle = plugin_handle_new_native(name, Some("fnv")).unwrap();
        let target_handle = plugin_handle_new_native(name, Some("fo4")).unwrap();
        let key = |local| FormKey { local, plugin: interner.intern(name) };
        let text = |value: &str| FieldValue::String(interner.intern(value));
        let record = |signature: &str, local: u32, editor_id: &str, fields: Vec<(&str, FieldValue)>| {
            let mut record = Record::new(SigCode::from_str(signature).unwrap(), key(local));
            record.eid = Some(interner.intern(editor_id));
            record.fields.push(field("EDID", text(editor_id)).unwrap());
            record.fields.extend(fields.into_iter().map(|(sig, value)| field(sig, value).unwrap()));
            record
        };
        let files = ["tenpenny/mus_tenpenny_01_lp.wav", "scr/mus_scr_goodspringsstinger.mp3", "special/mus_endgameslideshow.mp3"];
        let types = [(lobby, "TenpennyLobbyMusic"), (stinger, "musSCRGoodspringsStinger"), (slides, "EndSlideShow"), (no_music, "1NoMusic")];
        let fnam = |index: usize| ("FNAM", text(&files[index].replace('/', "\\")));
        let source = vec![
            record("MUSC", lobby, types[0].1, vec![fnam(0)]),
            record("MUSC", stinger, types[1].1, vec![fnam(1), ("ANAM", FieldValue::Float(-7.74))]),
            record("MUSC", slides, types[2].1, vec![fnam(2), ("ANAM", FieldValue::Float(0.0001))]),
            record("MUSC", no_music, types[3].1, Vec::new()),
            record("CELL", 0x10_FDEC, "2EOCasLoHotelLobby01", vec![("XCMO", FieldValue::FormKey(key(lobby)))]),
        ];
        let target = types.iter().map(|&(local, editor_id)| record("MUSC", local, editor_id, Vec::new())).collect();
        for (handle, records) in [(source_handle, source), (target_handle, target)] {
            let mut session = open_session(handle, None).unwrap();
            let schema = session.schema().unwrap();
            session.add_records(records, schema.as_ref(), &interner).unwrap();
        }
        let mut mapper_state = MapperState::new(
            std::iter::empty(),
            MapperOptions { output_plugin_name: name.into(), generated_object_id_floor: 0xA0000, ..Default::default() },
        );
        let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &interner);
        for (local, _) in types {
            mapper.add_mapping(key(local), key(local));
        }
        let config = FixupConfig {
            legacy_music_tracks: files
                .map(|relative| crate::run::LegacyMusicTrackRow {
                    legacy_relative_path: relative.into(),
                    source_path: format!("C:/FNV/Music/{relative}"),
                    asset_path: format!("Music/fnv/{relative}"),
                    track_path: format!("Data\\Music\\fnv\\{}", relative.replace('/', "\\")),
                })
                .into(),
            ..Default::default()
        };
        let mut session = open_session(target_handle, Some(source_handle)).unwrap();
        let report = SynthesizeLegacyMusicFixup.run_with_session(&mut session, &mut mapper, &config).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert_eq!((report.records_added, report.records_changed), (4, 4), "3 tracks + the silent one; 4 types");

        let schema = session.schema().unwrap();
        let value = |record: &Record, sig: &str| record.fields.iter().find(|entry| entry.sig.as_str() == sig).map(|entry| entry.value.clone());
        let mut settings_of = |local: u32| {
            let music = session.record_decoded(&key(local), schema.as_ref(), &interner).unwrap();
            // Struct codecs decode as raw bytes: priority, then ducking_db (u16 each).
            let Some(FieldValue::Bytes(pnam)) = value(&music, "PNAM") else { panic!("{local:06X} has no PNAM") };
            let Some(FieldValue::List(tracks)) = value(&music, "TNAM") else { panic!("{local:06X} has no TNAM") };
            let [FieldValue::FormKey(track)] = tracks.as_slice() else { panic!("{local:06X} has {} tracks", tracks.len()) };
            let track = session.record_decoded(track, schema.as_ref(), &interner).unwrap();
            (value(&music, "FNAM"), u16::from_le_bytes([pnam[0], pnam[1]]), value(&music, "WNAM"), value(&track, "FLTV"))
        };
        let float = |value: f32| Some(FieldValue::Float(value));
        assert_eq!(settings_of(lobby), (Some(FieldValue::Uint(0x04)), 90, float(12.0), None), "location loop");
        assert_eq!(settings_of(stinger), (Some(FieldValue::Uint(0x03)), 50, float(12.0), None), "one-shot stinger");
        assert_eq!(settings_of(slides), (Some(FieldValue::Uint(0x06)), 50, float(12.0), None), "looping script music");
        assert_eq!(settings_of(no_music), (Some(FieldValue::Uint(0)), 60, float(0.0), float(30.0)), "FO4's _NONE");
    }

    #[test]
    fn raw_media_sets_name_the_tracks_of_their_kind() {
        let kind = |kind: u32| kind.to_le_bytes();
        let (location, battle) = (kind(1), kind(0));
        let subrecords: [(&str, &[u8]); 4] = [("NAM1", &location), ("NAM2", b"loc\\a.mp3\0"), ("NAM7", b"loc\\b.mp3\0"), ("NAM8", b"\0")];
        assert_eq!(media_set_track_paths(&subrecords), [("NAM2", "loc\\a.mp3".to_owned()), ("NAM7", "loc\\b.mp3".to_owned())]);
        let subrecords: [(&str, &[u8]); 3] = [("NAM1", &battle), ("NAM2", b"bttl\\loop.mp3\0"), ("NAM3", b"bttl\\intro.mp3\0")];
        assert_eq!(media_set_track_paths(&subrecords), [("NAM2", "bttl\\loop.mp3".to_owned())]);
        assert!(media_set_track_paths(&[("NAM2", b"x.mp3\0".as_slice())]).is_empty(), "no kind, no tracks");
    }
}

#[cfg(test)]
mod oblivion_tests {
    use super::*;
    use crate::session::open_session;
    use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
    use conv_legacy_model::sym::StringInterner;
    use esp_authoring_core::plugin_runtime::plugin_handle_new_native;

    #[test]
    fn oblivion_music_folders_become_types_that_worldspaces_and_interiors_play() {
        let interner = StringInterner::new();
        let name = "Oblivion.esm";
        let source_handle = plugin_handle_new_native(name, Some("oblivion")).unwrap();
        let target_handle = plugin_handle_new_native(name, Some("fo4")).unwrap();
        let key = |local| FormKey { local, plugin: interner.intern(name) };
        let record = |signature: &str, local: u32, fields: Vec<FieldEntry>| {
            let mut record = Record::new(sig(signature).unwrap(), key(local));
            record.fields = fields.into();
            record
        };
        let xclc = || field("XCLC", FieldValue::Bytes(smallvec::SmallVec::from_slice(&[0u8; 12]))).unwrap();
        let sources = vec![
            record("WRLD", 0x3C, vec![]),
            record("WRLD", 0x1000, vec![field("SNAM", FieldValue::Uint(1)).unwrap()]),
            record("CELL", 0x2000, vec![field("XCMT", FieldValue::Uint(1)).unwrap()]),
            record("CELL", 0x2001, vec![]),
            record("CELL", 0x2002, vec![xclc()]),
        ];
        let targets = vec![
            record("WRLD", 0x3C, vec![]),
            record("WRLD", 0x1000, vec![]),
            record("CELL", 0x2000, vec![]),
            record("CELL", 0x2001, vec![]),
            record("CELL", 0x2002, vec![xclc()]),
        ];
        for (handle, records) in [(source_handle, sources), (target_handle, targets)] {
            let mut session = open_session(handle, None).unwrap();
            let schema = session.schema().unwrap();
            session.add_records(records, schema.as_ref(), &interner).unwrap();
        }
        let mut mapper_state = MapperState::new(
            std::iter::empty(),
            MapperOptions { output_plugin_name: name.into(), generated_object_id_floor: 0xA0000, ..Default::default() },
        );
        let mut mapper = FormKeyMapper::from_state(&mut mapper_state, &interner);
        for local in [0x3C, 0x1000, 0x2000, 0x2001, 0x2002] {
            mapper.add_mapping(key(local), key(local));
        }
        let rows = ["Explore/atmosphere_01.mp3", "Public/town_01.mp3", "Dungeon/dungeon_02.mp3", "Battle/battle_01.mp3",
                    "Battle/battle_02.mp3", "Special/death.mp3", "Special/success.mp3"];
        let config = FixupConfig {
            legacy_music_tracks: rows
                .map(|relative| crate::run::LegacyMusicTrackRow {
                    legacy_relative_path: relative.into(),
                    source_path: format!("C:/Oblivion/Data/Music/{relative}"),
                    asset_path: format!("Music/oblivion/{relative}"),
                    track_path: format!("Data\\Music\\oblivion\\{}", relative.replace('/', "\\")),
                })
                .into(),
            ..Default::default()
        };
        let mut session = open_session(target_handle, Some(source_handle)).unwrap();
        let report = SynthesizeLegacyMusicFixup.run_with_session(&mut session, &mut mapper, &config).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert_eq!((report.records_added, report.records_changed), (11, 4), "5 types + 6 tracks; 2 worlds + 2 interiors");

        let schema = session.schema().unwrap();
        let mut music_of = |local: u32, signature: &str| {
            let record = session.record_decoded(&key(local), schema.as_ref(), &interner).unwrap();
            let Some(FieldValue::FormKey(music)) = record.fields.iter().find(|entry| entry.sig.as_str() == signature).map(|entry| entry.value.clone()) else {
                return None;
            };
            let music = session.record_decoded(&music, schema.as_ref(), &interner).unwrap();
            music.eid.and_then(|eid| interner.resolve(eid)).map(str::to_owned)
        };
        assert_eq!(music_of(0x3C, "ZNAM").as_deref(), Some("OblivionMusicExplore"));
        assert_eq!(music_of(0x1000, "ZNAM").as_deref(), Some("OblivionMusicPublic"));
        assert_eq!(music_of(0x2000, "XCMO").as_deref(), Some("OblivionMusicPublic"));
        assert_eq!(music_of(0x2001, "XCMO").as_deref(), Some("OblivionMusicDungeon"));
        assert_eq!(music_of(0x2002, "XCMO"), None, "exteriors play their worldspace's");
    }
}
