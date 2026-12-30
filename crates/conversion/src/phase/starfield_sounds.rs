//! `starfield_sounds`: the sound leg of `starfield:fo4`, run after `translate_v2`. Event GUIDs exist only in `soundbanksinfo.json`,
//! which also lists each event's media, so no HIRC walk is needed to resolve event -> `.wem`. Each event becomes one FO4 `SNDR`;
//! blend containers keep their heaviest layer only ([`HircIndex`]), since one FO4 descriptor cannot play layers together.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustc_hash::FxHashMap;
use serde_json::Value as JsonValue;
use smallvec::SmallVec;

use audio_native::wwise_vorbis::{codebooks_in, wem_to_ogg, CodebookTable};
use audio_native::xwma::{self, Pcm};
use conv_core::converter_ids::ConverterKey;
use conv_core::plugin::Plugin;
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::schema::AuthoringSchema;
use conv_legacy_model::sym::StringInterner;
use havok_native::starfield_anim::afx::{AfxAudio, parse_afx_str};
use regen_core::{AssetJob, DataPath, ItemFailure, JobCx, JobKey, JobKind, Jobs};

use crate::phase::animations::starfield_weapons::anim_set;
use crate::phase::{file_in_roots, LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::source_read::read_record_relayout_by_form_key;
use crate::target_write::{add_record_native, replace_records_native};
use crate::wwise::encode::guid_string_to_bytes;
use crate::wwise::hirc::HircIndex;

const PHASE: &str = "starfield_sounds";
const SYNTH_PLUGIN: &str = "__synth_starfield_sounds__";
const FO4_MASTER: &str = "Fallout4.esm";
const SOUND_ROOT: &str = "Sound\\FX\\Starfield";
const MUSIC_ROOT: &str = "Music\\Starfield";
const MUSIC_BANK: &str = "Starfield_MUS";

const STANDARD_DESCRIPTOR_TYPE: u64 = 0x1EEF_540A;
const LNAM_LOOP: u8 = 8;
const DEFAULT_PRIORITY: u8 = 128;
const AUDIO_CATEGORY_SFX: u32 = 0x0172A1;
const AUDIO_CATEGORY_UI: u32 = 0x064451;
const AUDIO_CATEGORY_AMB: u32 = 0x07F80B;
const AUDIO_CATEGORY_MUS: u32 = 0x071E64;
const SOM_STEREO: u32 = 0x07EDCA;
const SOM_UI_DEFAULT: u32 = 0x0B75FB;
/// `SOMMono00500` .. `SOMMono10000`: (max distance in units, Fallout4.esm SOPM).
const DISTANCE_OUTPUT_MODELS: &[(u32, u32)] = &[(500, 0x099391), (800, 0x074808), (1_500, 0x05A28A), (3_000, 0x0ABEF3), (5_000, 0x03F77F), (10_000, 0x0B4248)];
const STARFIELD_METERS_TO_FO4_UNITS: f32 = 70.0;

const MUST_PALETTE: u64 = 0x23F6_78C3;
const MUST_SINGLE: u64 = 0x6ED7_E048;
const MUST_SILENT: u64 = 0xA1A9_C4D5;

#[derive(Debug, Clone, PartialEq)]
pub struct Media {
    pub id: u32,
    pub short_name: String,
    /// Played through one of the event's switch containers.
    pub switched: bool,
}

/// Source-name parts of the Wwise layers a fire event plays beside the shot (trigger and ammo clicks, shakes, motor).
const FIRE_SWEETENERS: [&str; 5] = ["trigger_press", "trigger_release", "lowammo", "cockpitshake", "motor_out"];

impl Media {
    fn fire_sweetener(&self) -> bool {
        let name = self.short_name.to_ascii_lowercase();
        FIRE_SWEETENERS.iter().any(|part| name.contains(part))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub name: String,
    pub bank: String,
    pub looping: bool,
    /// Seconds (min, max) Wwise waits between the event's one-shots; a sound marker repeats it (`REPT`).
    pub repeat: Option<(f32, f32)>,
    /// Meters. `None`: Wwise lists no range.
    pub max_attenuation: Option<f32>,
    pub media: Vec<Media>,
}

#[derive(Debug, Default)]
pub struct WwiseCatalog {
    /// By the ESM's 16 GUID bytes.
    pub events: FxHashMap<[u8; 16], Event>,
}

impl WwiseCatalog {
    pub fn parse(json: &str) -> Result<Self, String> {
        Self::parse_all(&[json])
    }

    /// Several bank catalogs as one: `soundbanksinfo.json`, then each per-bank `<id>.json` a Creation ships.
    pub fn parse_all(jsons: &[&str]) -> Result<Self, String> {
        let roots = jsons.iter().map(|json| serde_json::from_str::<JsonValue>(json).map_err(|e| e.to_string())).collect::<Result<Vec<_>, _>>()?;
        let mut banks = Vec::new();
        for root in &roots {
            banks.extend(root.pointer("/SoundBanksInfo/SoundBanks").and_then(JsonValue::as_array).ok_or("no SoundBanksInfo.SoundBanks")?);
        }
        struct Raw<'a> {
            guid: [u8; 16],
            event: Event,
            posts: Vec<&'a str>,
        }
        let mut raws: Vec<Raw> = Vec::new();
        let mut by_id: FxHashMap<&str, usize> = FxHashMap::default();
        for bank in banks {
            let bank_name = bank["ShortName"].as_str().unwrap_or_default();
            for ev in bank["IncludedEvents"].as_array().into_iter().flatten() {
                let Some(guid) = ev["GUID"].as_str().and_then(|g| guid_string_to_bytes(g).ok()) else { continue };
                if let Some(id) = ev["Id"].as_str() {
                    by_id.entry(id).or_insert(raws.len());
                }
                let event = Event {
                    name: ev["Name"].as_str().unwrap_or_default().to_string(),
                    bank: bank_name.to_string(),
                    looping: ev["DurationType"].as_str() == Some("Infinite"),
                    repeat: None,
                    max_attenuation: ev["MaxAttenuation"].as_str().and_then(|s| s.trim_end_matches('.').parse().ok()),
                    media: event_media(ev),
                };
                let posts = ev["ActionPostEvent"].as_array().into_iter().flatten().filter_map(|p| p["Id"].as_str()).collect();
                raws.push(Raw { guid, event, posts });
            }
        }
        // A posted event (ActionPostEvent) plays with its poster, transitively.
        let mut events: FxHashMap<[u8; 16], Event> = FxHashMap::default();
        for (i, raw) in raws.iter().enumerate() {
            let mut event = raw.event.clone();
            let mut seen = BTreeSet::from([i]);
            let mut stack: Vec<usize> = raw.posts.iter().filter_map(|p| by_id.get(p).copied()).collect();
            while let Some(j) = stack.pop() {
                if !seen.insert(j) {
                    continue;
                }
                for m in &raws[j].event.media {
                    if !event.media.iter().any(|x| x.id == m.id) {
                        event.media.push(m.clone());
                    }
                }
                stack.extend(raws[j].posts.iter().filter_map(|p| by_id.get(p).copied()));
            }
            // One GUID can sit in two banks with the media in only one.
            match events.entry(raw.guid) {
                std::collections::hash_map::Entry::Occupied(mut e) if e.get().media.is_empty() => {
                    e.insert(event);
                }
                std::collections::hash_map::Entry::Occupied(_) => {}
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(event);
                }
            }
        }
        Ok(Self { events })
    }

    pub fn guid_of(&self, name: &str) -> Option<[u8; 16]> {
        self.events.iter().find(|(_, e)| e.name == name).map(|(g, _)| *g)
    }

    /// Narrows every event's media to [`HircIndex::dominant_blend_layers`]; returns how many events changed.
    pub fn apply_blend_layers(&mut self, hirc: &HircIndex, weight: impl Fn(u32) -> u64) -> usize {
        let mut changed = 0;
        for event in self.events.values_mut().filter(|e| e.media.len() > 1) {
            let ids: Vec<u32> = event.media.iter().map(|m| m.id).collect();
            let kept = hirc.dominant_blend_layers(&ids, &weight);
            if kept.len() < ids.len() {
                event.media.retain(|m| kept.contains(&m.id));
                changed += 1;
            }
        }
        changed
    }

    /// Media an endless event plays through a spacing container are one-shots, not a bed (FO4 loops one random file back to back).
    /// An event of only such media becomes a one-shot a sound marker repeats; one with a bed keeps the bed. Returns the count changed.
    pub fn apply_repeat_delays(&mut self, hirc: &HircIndex) -> usize {
        let mut changed = 0;
        for event in self.events.values_mut().filter(|e| e.looping && !e.media.is_empty()) {
            let gaps: Vec<_> = event.media.iter().map(|m| hirc.repeat_gap(m.id)).collect();
            if gaps.iter().all(Option::is_some) {
                let widest = gaps.iter().flatten().fold((f32::MAX, 0.0f32), |(min, max), gap| (min.min(gap.0), max.max(gap.1)));
                event.looping = false;
                event.repeat = Some(widest);
            } else if gaps.iter().any(Option::is_some) {
                let mut gap = gaps.iter();
                event.media.retain(|_| gap.next().is_some_and(Option::is_none));
            } else {
                continue;
            }
            changed += 1;
        }
        changed
    }

    /// Fits fire events to FO4's `PlayFireSounds`: a looping KSSM descriptor starts once per burst and loops one file, a one-shot
    /// plays per shot. A KSSM whose primary keeps several files plays them and its reverb tails as one-shots. Switch-container layers
    /// and [`FIRE_SWEETENERS`] beside the shot drop first (FO4 picks one listed file per play). Returns how many events changed.
    pub fn apply_fire_one_shots(&mut self, kssms: &[Kssm]) -> usize {
        let mut changed: BTreeSet<[u8; 16]> = BTreeSet::new();
        for sound in kssms.iter().flat_map(Kssm::sounds) {
            let Some(event) = self.events.get_mut(&sound.guid) else { continue };
            if event.media.iter().any(|m| m.switched) && event.media.iter().any(|m| !m.switched) {
                event.media.retain(|m| !m.switched);
                changed.insert(sound.guid);
            }
            if event.media.iter().any(Media::fire_sweetener) && !event.media.iter().all(Media::fire_sweetener) {
                event.media.retain(|m| !m.fire_sweetener());
                changed.insert(sound.guid);
            }
        }
        for kssm in kssms {
            if self.events.get(&kssm.primary.guid).is_some_and(|e| e.looping && e.media.len() == 1) {
                continue;
            }
            for sound in kssm.sounds() {
                if let Some(event) = self.events.get_mut(&sound.guid).filter(|e| e.looping) {
                    event.looping = false;
                    changed.insert(sound.guid);
                }
            }
        }
        changed.len()
    }

    pub fn apply_overrides(&mut self) {
        for (name, keep, looping) in EVENT_MEDIA_OVERRIDES {
            for event in self.events.values_mut().filter(|e| e.name == *name) {
                let kept: Vec<Media> = event.media.iter().filter(|m| m.short_name.contains(keep)).cloned().collect();
                if !kept.is_empty() {
                    event.media = kept;
                    event.looping = *looping;
                }
            }
        }
    }
}

/// (event, media short-name part to keep, loops): events whose flattened media would play the wrong thing. Applied before
/// [`WwiseCatalog::apply_blend_layers`], which then has one layer left to keep.
pub const EVENT_MEDIA_OVERRIDES: &[(&str, &str, bool)] = &[
    ("SFBGS004_CreationsVehicle_Engine_Play", "Rev8_Engine_Idle", true),
    ("SFBGS004_CreationsVehicle_Boost_Play", "SFBGS004_Vehicle_Boost_0", false),
];

/// Vehicle sound keys a FURN does not carry in `VWWD`: (FURN EditorID, key, start event, stop event).
/// `None` holds for every vehicle no entry names.
pub const VEHICLE_EXTRA_EVENTS: &[(Option<&str>, &str, &str, &str)] = &[
    (None, "boost", "SFBGS004_CreationsVehicle_Boost_Play", "SFBGS004_CreationsVehicle_Boost_Stop"),
    (Some("MoonJumper"), "boost", "SFBGS00D_VEH_Moon_Jumper_Boost_Play", "SFBGS00D_VEH_Moon_Jumper_Boost_Stop"),
    (Some("MoonJumper"), "vertical_boost", "SFBGS00D_VEH_Moon_Jumper_BoostJump_Play", "SFBGS00D_VEH_Moon_Jumper_BoostJump_Stop"),
];

pub fn vehicle_extra_events(editor_id: &str) -> impl Iterator<Item = (&'static str, &'static str, &'static str)> + '_ {
    let named = VEHICLE_EXTRA_EVENTS.iter().any(|(vehicle, ..)| vehicle.is_some_and(|v| v.eq_ignore_ascii_case(editor_id)));
    VEHICLE_EXTRA_EVENTS
        .iter()
        .filter(move |(vehicle, ..)| vehicle.map_or(!named, |v| v.eq_ignore_ascii_case(editor_id)))
        .map(|&(_, key, start, stop)| (key, start, stop))
}

pub fn weapon_fire_event(source: &Plugin, weapon: u32) -> Option<[u8; 16]> {
    let ids = |data: &[u8]| data.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<u32>>();
    let keywords = ids(source.read(weapon)?.first(b"KWDA")?);
    let maps = source.form_ids(b"KSSM").iter().filter_map(|&id| {
        let rec = source.read(id)?;
        let guid = start_guid(rec.first(b"WED0")?, 0)?;
        Some((rec.subs.iter().filter(|sub| &sub.sig == b"KNAM").flat_map(|sub| ids(&sub.data)).collect(), guid))
    });
    conv_rules_starfield::vehicle_data::fire_event(&keywords, maps)
}

/// Every playable start/stop event of the source's vehicle FURNs (`VWWD`), [`VEHICLE_EXTRA_EVENTS`] and each vehicle weapon's fire event
/// (`VCMT`). No FO4 field the turret reaches points at them (FO4 plays a KSSM only for a weapon an actor fires); the vehicle catalog names their SNDRs.
pub fn vehicle_sounds(source: &Plugin, catalog: &WwiseCatalog) -> BTreeSet<SoundKey> {
    let playable = |guid: &[u8; 16]| catalog.events.get(guid).is_some_and(|e| !e.media.is_empty());
    let mut out = BTreeSet::new();
    for &form_id in source.form_ids(b"FURN") {
        let Some(rec) = source.read(form_id) else { continue };
        let Some(vwwd) = rec.first(b"VWWD") else { continue };
        for (_, start, stop) in conv_rules_starfield::vehicle_data::vwwd_events(vwwd) {
            out.extend(start.into_iter().chain(stop).filter(playable).map(|guid| SoundKey { guid, ambience: false }));
        }
        let weapon = rec.first(b"VCMT").and_then(|data| data.get(..4)).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        out.extend(weapon.and_then(|weapon| weapon_fire_event(source, weapon)).filter(playable).map(|guid| SoundKey { guid, ambience: false }));
        let editor_id = rec.first(b"EDID").map(|data| String::from_utf8_lossy(data.split(|&b| b == 0).next().unwrap_or_default()).into_owned()).unwrap_or_default();
        for (_, start, stop) in vehicle_extra_events(&editor_id) {
            out.extend([start, stop].into_iter().filter_map(|n| catalog.guid_of(n)).filter(playable).map(|guid| SoundKey { guid, ambience: false }));
        }
    }
    out
}

/// The SNDR EditorID a Starfield clip's `.afx` audio row plays as a FO4 `SoundPlay.<EditorID>` annotation (matches [`sndr_editor_id`]).
/// `None` for stop rows, `_WwiseMotion` rows (haptics) and `FST_*` body foley: FO4 plays movement from the clip's
/// `FootLeft`/`FootRight` through the actor's footstep sets.
pub fn foley_sndr(audio: &AfxAudio) -> Option<String> {
    let name = audio.foley.trim();
    let lower = name.to_ascii_lowercase();
    let skipped = lower.ends_with("_wwisemotion") || lower.starts_with("fst_");
    (!name.is_empty() && audio.command.is_none() && !skipped).then(|| format!("SF_{name}"))
}

/// The events every source weapon's converted clips play (see [`foley_sndr`]), from the `.afx` rows of both perspectives of its animation set.
pub fn weapon_foley(source: &Plugin, catalog: &WwiseCatalog, sf_meshes: &Path) -> BTreeSet<SoundKey> {
    let mut by_name: FxHashMap<String, [u8; 16]> = FxHashMap::default();
    for (guid, event) in catalog.events.iter().filter(|(_, e)| !e.media.is_empty()) {
        let slot = by_name.entry(event.name.to_ascii_lowercase()).or_insert(*guid);
        *slot = (*slot).min(*guid);
    }
    let mut keyword_names: FxHashMap<u32, Option<String>> = FxHashMap::default();
    let mut afx_files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut sets_seen: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    for &form_id in source.form_ids(b"WEAP") {
        let Some(kwda) = source.read(form_id).and_then(|rec| rec.first(b"KWDA").map(<[u8]>::to_vec)) else { continue };
        let keywords: Vec<String> = kwda
            .chunks_exact(4)
            .filter_map(|c| {
                let id = u32::from_le_bytes(c.try_into().unwrap());
                keyword_names
                    .entry(id)
                    .or_insert_with(|| source.read(id).and_then(|k| k.first(b"EDID").map(|e| String::from_utf8_lossy(e).trim_end_matches('\0').to_string())))
                    .clone()
            })
            .collect();
        let Some(set) = anim_set(sf_meshes, &keywords) else { continue };
        if !sets_seen.insert((set.folder_1p.clone(), set.weapon.clone())) {
            continue;
        }
        for first_person in [false, true] {
            afx_files.extend(set.stems(sf_meshes, first_person).into_values().map(|af| af.with_extension("afx")));
        }
    }
    let mut out = BTreeSet::new();
    for path in afx_files {
        let Some(afx) = source_vfs::read_to_string(&path).ok().and_then(|text| parse_afx_str(&text).ok()) else { continue };
        for audio in &afx.audios {
            if foley_sndr(audio).is_some()
                && let Some(guid) = by_name.get(&audio.foley.trim().to_ascii_lowercase())
            {
                out.insert(SoundKey { guid: *guid, ambience: false });
            }
        }
    }
    out
}

/// The event's own SFX media (reverb impulse responses under `Plugins\` are not sounds). When the event
/// switches, only the default switch value's media stay, besides media outside every switch.
fn event_media(ev: &JsonValue) -> Vec<Media> {
    let mut out: Vec<Media> = Vec::new();
    for list in ["ReferencedStreamedFiles", "IncludedMemoryFiles", "ExcludedMemoryFiles"] {
        for f in ev[list].as_array().into_iter().flatten() {
            let (Some(id), Some(path), Some(short)) = (f["Id"].as_str().and_then(|s| s.parse().ok()), f["Path"].as_str(), f["ShortName"].as_str()) else { continue };
            if path.starts_with("SFX\\") && !out.iter().any(|m| m.id == id) {
                out.push(Media { id, short_name: short.to_string(), switched: false });
            }
        }
    }
    let switches = ev["SwitchContainers"].as_array();
    if let (Some(switches), Some(default)) = (switches, ev["DefaultSwitchValue"].as_str()) {
        let ids = |c: &JsonValue| -> Vec<u32> { c["Media"].as_array().into_iter().flatten().filter_map(|m| m["Id"].as_str()?.parse().ok()).collect() };
        let switched: BTreeSet<u32> = switches.iter().flat_map(ids).collect();
        let chosen: BTreeSet<u32> = switches.iter().filter(|c| c["SwitchValue"].as_str() == Some(default)).flat_map(ids).collect();
        if !chosen.is_empty() {
            out.retain(|m| !switched.contains(&m.id) || chosen.contains(&m.id));
        }
        for m in &mut out {
            m.switched = switched.contains(&m.id);
        }
    }
    out
}

/// Where a sound lands on the FO4 record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Slot {
    Form(&'static [u8; 4]),
    /// A named FormID inside a struct subrecord, with its byte offset for a raw-bytes field.
    StructField(&'static [u8; 4], &'static str, usize),
}

/// (record, source subrecord, offset of the 40-byte sound reference, FO4 slot).
pub const WIRES: &[(&[u8; 4], &[u8; 4], usize, Slot)] = &[
    (b"DOOR", b"DOSH", 0, Slot::Form(b"SNAM")),
    (b"DOOR", b"DCSH", 0, Slot::Form(b"ANAM")),
    (b"DOOR", b"DLSH", 0, Slot::Form(b"BNAM")),
    (b"ACTI", b"ALSH", 0, Slot::Form(b"SNAM")),
    (b"ACTI", b"ACSH", 0, Slot::Form(b"VNAM")),
    (b"CONT", b"WED0", 0, Slot::Form(b"SNAM")),
    (b"CONT", b"WED1", 0, Slot::Form(b"QNAM")),
    (b"FLOR", b"PFHS", 0, Slot::Form(b"SNAM")),
    (b"SOUN", b"SMLS", 0, Slot::Form(b"SDSC")),
    (b"ALCH", b"PUSH", 0, Slot::Form(b"YNAM")),
    (b"ALCH", b"PDSH", 0, Slot::Form(b"ZNAM")),
    (b"AMMO", b"PUSH", 0, Slot::Form(b"YNAM")),
    (b"AMMO", b"PDSH", 0, Slot::Form(b"ZNAM")),
    (b"ARMO", b"PUSH", 0, Slot::Form(b"YNAM")),
    (b"ARMO", b"PDSH", 0, Slot::Form(b"ZNAM")),
    (b"BOOK", b"PUSH", 0, Slot::Form(b"YNAM")),
    (b"BOOK", b"PDSH", 0, Slot::Form(b"ZNAM")),
    (b"INGR", b"PUSH", 0, Slot::Form(b"YNAM")),
    (b"INGR", b"PDSH", 0, Slot::Form(b"ZNAM")),
    (b"KEYM", b"PUSH", 0, Slot::Form(b"YNAM")),
    (b"KEYM", b"PDSH", 0, Slot::Form(b"ZNAM")),
    (b"MISC", b"PUSH", 0, Slot::Form(b"YNAM")),
    (b"MISC", b"PDSH", 0, Slot::Form(b"ZNAM")),
    (b"WEAP", b"PUSH", 0, Slot::Form(b"YNAM")),
    (b"WEAP", b"PDSH", 0, Slot::Form(b"ZNAM")),
    // WAUD holds seven 40-byte sound references: attack, throwable primed, attack fail, idle, equip, unequip, fast equip.
    (b"WEAP", b"WAUD", 0, Slot::StructField(b"DNAM", "sound_attack", 73)),
    (b"WEAP", b"WAUD", 80, Slot::StructField(b"DNAM", "sound_attack_fail", 85)),
    (b"WEAP", b"WAUD", 120, Slot::StructField(b"DNAM", "sound_idle", 89)),
    (b"WEAP", b"WAUD", 160, Slot::StructField(b"DNAM", "sound_equip_sound", 93)),
    (b"WEAP", b"WAUD", 200, Slot::StructField(b"DNAM", "sound_unequip_sound", 97)),
    (b"WEAP", b"WAUD", 240, Slot::StructField(b"DNAM", "sound_fast_equip_sound", 101)),
    // WAUD +40 (throwable primed) has no FO4 slot. Fire, loop and tail sounds are KSSM, not WEAP fields.
    // IPCT IDP1/IDP3 (player-shooter / player-target variants) have no FO4 slot.
    (b"IPCT", b"IDSH", 0, Slot::Form(b"SNAM")),
    (b"PROJ", b"PRAS", 0, Slot::StructField(b"DNAM", "sound", 36)),
    (b"PROJ", b"PRCS", 0, Slot::StructField(b"DNAM", "sound_countdown", 52)),
    // Starfield ENIT (56 bytes): value, flags, addiction, chance, then the consume sound.
    (b"ALCH", b"ENIT", 16, Slot::StructField(b"ENIT", "sound_consume", 16)),
    // Starfield leads HAZD.DNAM with its sound (`serial::hazard`).
    (b"HAZD", b"DNAM", 0, Slot::StructField(b"DNAM", "sound", 36)),
    // Starfield EXPL.ENAM: light, then two sounds (`serial::explosion` writes it as DATA).
    (b"EXPL", b"ENAM", 4, Slot::StructField(b"DATA", "sound_1", 4)),
    (b"EXPL", b"ENAM", 44, Slot::StructField(b"DATA", "sound_2", 8)),
    // Starfield RACE open/close corpse (looting) sounds.
    (b"RACE", b"WED0", 0, Slot::Form(b"ONAM")),
    (b"RACE", b"WED1", 0, Slot::Form(b"LNAM")),
];

/// One SNDR: an event, and whether it plays as a 2D stereo bed (interior/region ambience).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SoundKey {
    pub guid: [u8; 16],
    pub ambience: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Use {
    Field { sig: [u8; 4], form_id: u32, slot: Slot, sound: SoundKey },
    MustTrack { form_id: u32, sound: SoundKey },
    /// NPC_ `CS3H`/`CS3S`/`CS3F` (one conscious loop) onto FO4's `CS2H`/`CS2D`/`CS2E`/`CS2F`.
    ActorSound { form_id: u32, sound: SoundKey, stop_when_unconscious: bool },
}

impl Use {
    pub fn form_id(&self) -> u32 {
        match self {
            Use::Field { form_id, .. } | Use::MustTrack { form_id, .. } | Use::ActorSound { form_id, .. } => *form_id,
        }
    }

    pub fn sound(&self) -> SoundKey {
        match self {
            Use::Field { sound, .. } | Use::MustTrack { sound, .. } | Use::ActorSound { sound, .. } => *sound,
        }
    }
}

/// A Starfield KSSM: keywords on the firing object select `primary` (WED0) instead of its own sound, with per reverb class tails
/// (`RSMC` count, then `RSMC` class + `RSMH` sound pairs). FO4's KSSM is the same system (`RNAM` {class, descriptor}, classes Default, A-E).
#[derive(Debug, Clone, PartialEq)]
pub struct Kssm {
    pub form_id: u32,
    pub editor_id: String,
    pub primary: SoundKey,
    /// Raw source FormIDs.
    pub keywords: Vec<u32>,
    pub reverbs: Vec<(u32, SoundKey)>,
}

impl Kssm {
    pub fn sounds(&self) -> impl Iterator<Item = SoundKey> + '_ {
        std::iter::once(self.primary).chain(self.reverbs.iter().map(|(_, s)| *s))
    }
}

/// Every source KSSM whose primary event has media; reverb tails without media are left out.
pub fn collect_kssms(source: &Plugin, catalog: &WwiseCatalog) -> Vec<Kssm> {
    let playable = |guid: &[u8; 16]| catalog.events.get(guid).is_some_and(|e| !e.media.is_empty());
    let mut out = Vec::new();
    for &form_id in source.form_ids(b"KSSM") {
        let Some(rec) = source.read(form_id) else { continue };
        let Some(guid) = rec.first(b"WED0").and_then(|d| start_guid(d, 0)).filter(playable) else { continue };
        let u32_of = |d: &[u8]| d.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let mut keywords = Vec::new();
        let mut reverbs = Vec::new();
        let mut class: Option<u32> = None;
        let mut counted = false;
        for sub in &rec.subs {
            match &sub.sig {
                b"KNAM" => keywords.extend(u32_of(&sub.data)),
                // The first RSMC is the row count; each later one opens a row.
                b"RSMC" if !counted => counted = true,
                b"RSMC" => class = u32_of(&sub.data),
                b"RSMH" => {
                    if let (Some(c), Some(g)) = (class.take(), start_guid(&sub.data, 0).filter(playable)) {
                        reverbs.push((c, SoundKey { guid: g, ambience: false }));
                    }
                }
                _ => {}
            }
        }
        let editor_id = rec.first(b"EDID").map(|d| String::from_utf8_lossy(d.split(|&b| b == 0).next().unwrap_or_default()).into_owned()).unwrap_or_default();
        out.push(Kssm { form_id, editor_id, primary: SoundKey { guid, ambience: false }, keywords, reverbs });
    }
    out
}

/// The start-event GUID of the sound reference at `offset` (the stop GUID, condition and WWED form follow).
fn start_guid(data: &[u8], offset: usize) -> Option<[u8; 16]> {
    let guid: [u8; 16] = data.get(offset..offset + 16)?.try_into().ok()?;
    (guid != [0; 16]).then_some(guid)
}

/// Every sound reference of the source plugin whose event has media.
pub fn collect_uses(source: &Plugin, catalog: &WwiseCatalog) -> Vec<Use> {
    let playable = |guid: &[u8; 16]| catalog.events.get(guid).is_some_and(|e| !e.media.is_empty());
    let mut uses = Vec::new();
    for (sig, sub, offset, slot) in WIRES {
        for &form_id in source.form_ids(sig) {
            let Some(rec) = source.read(form_id) else { continue };
            let Some(guid) = rec.first(sub).and_then(|d| start_guid(d, *offset)).filter(playable) else { continue };
            uses.push(Use::Field { sig: **sig, form_id, slot: *slot, sound: SoundKey { guid, ambience: false } });
        }
    }
    for &form_id in source.form_ids(b"ASPC") {
        let Some(rec) = source.read(form_id) else { continue };
        if let Some(guid) = aspc_loop(source, &rec, catalog) {
            uses.push(Use::Field { sig: *b"ASPC", form_id, slot: Slot::Form(b"SNAM"), sound: SoundKey { guid, ambience: true } });
        }
    }
    for &form_id in source.form_ids(b"MUST") {
        let Some(rec) = source.read(form_id) else { continue };
        if let Some(guid) = rec.first(b"MTSH").and_then(|d| start_guid(d, 0)).filter(playable) {
            uses.push(Use::MustTrack { form_id, sound: SoundKey { guid, ambience: false } });
        }
    }
    for &form_id in source.form_ids(b"NPC_") {
        let Some(rec) = source.read(form_id) else { continue };
        if let Some(guid) = rec.first(b"CS3S").and_then(|d| start_guid(d, 0)).filter(playable) {
            let stop_when_unconscious = rec.first(b"CS3F").and_then(|d| d.first()).is_some_and(|&b| b != 0);
            uses.push(Use::ActorSound { form_id, sound: SoundKey { guid, ambience: false }, stop_when_unconscious });
        }
    }
    uses
}

/// The ASPC's own looping sound, else the first looping layer of its ambience set (`AAMB` -> AMBS
/// `ASAE`), else its first playable layer: FO4's ASPC carries one loop.
fn aspc_loop(source: &Plugin, rec: &conv_core::plugin::Rec, catalog: &WwiseCatalog) -> Option<[u8; 16]> {
    let event = |g: &[u8; 16]| catalog.events.get(g).filter(|e| !e.media.is_empty());
    if let Some(guid) = rec.first(b"ASLS").and_then(|d| start_guid(d, 0)).filter(|g| event(g).is_some()) {
        return Some(guid);
    }
    let ambs = rec.first(b"AAMB").filter(|d| d.len() == 4).map(|d| u32::from_le_bytes(d.try_into().unwrap()))?;
    let layers: Vec<[u8; 16]> = source.read(ambs)?.subs.iter().filter(|s| &s.sig == b"ASAE").filter_map(|s| start_guid(&s.data, 0)).filter(|g| event(g).is_some()).collect();
    layers.iter().find(|g| event(g).is_some_and(|e| e.looping)).or(layers.first()).copied()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaOut {
    /// Data-relative, forward slashes (`Sound/FX/Starfield/...`).
    pub at: String,
    pub xwm: bool,
}

impl MediaOut {
    /// The SNDR `ANAM` / MUST `ANAM` form: `Data\...`, backslashes.
    pub fn record_path(&self) -> String {
        format!("Data\\{}", self.at.replace('/', "\\"))
    }
}

/// A Wwise source name without its extension, backslashes.
fn media_stem(short_name: &str) -> String {
    let name = short_name.replace('/', "\\");
    let name = name.trim_start_matches('\\');
    name.rsplit_once('.').map_or(name, |(stem, _)| stem).to_string()
}

/// One output per media id. Music-bank media go to `Music\Starfield` and media of music or looping events
/// become xWMA; the rest are 16-bit WAV. Two ids with one Wwise source name keep the name for the lower id.
pub fn plan_media(catalog: &WwiseCatalog, sounds: &BTreeSet<SoundKey>) -> BTreeMap<u32, MediaOut> {
    let mut wanted: BTreeMap<u32, (String, bool, bool)> = BTreeMap::new();
    for key in sounds {
        let Some(event) = catalog.events.get(&key.guid) else { continue };
        let music = event.bank == MUSIC_BANK;
        for m in &event.media {
            let entry = wanted.entry(m.id).or_insert_with(|| (m.short_name.clone(), false, false));
            entry.1 |= music;
            entry.2 |= music || event.looping;
        }
    }
    let mut taken: BTreeSet<String> = BTreeSet::new();
    let mut out = BTreeMap::new();
    for (id, (short, music, xwm)) in wanted {
        let root = if music { MUSIC_ROOT } else { SOUND_ROOT };
        let stem = media_stem(&short);
        let ext = if xwm { "xwm" } else { "wav" };
        let mut rel = format!("{root}\\{stem}");
        if !taken.insert(rel.to_ascii_lowercase()) {
            rel = format!("{rel}_{id}");
            taken.insert(rel.to_ascii_lowercase());
        }
        out.insert(id, MediaOut { at: format!("{rel}.{ext}").replace('\\', "/"), xwm });
    }
    out
}

/// Where the converted base plays each of `ids`, for a user mod that replaces the game's own files. Read off the base's records
/// (an SNDR is named after its event, a MUST keeps its EditorID), so a file lands where that conversion put it. `games`: the
/// source game's plugins. A name two media share belongs to the lower id, as [`plan_media`] gives it out.
pub fn replaced_media(catalog: &WwiseCatalog, base: &Plugin, games: &[Plugin], ids: &BTreeSet<u32>) -> BTreeMap<u32, MediaOut> {
    let text = |data: &[u8]| String::from_utf8_lossy(data.split(|&b| b == 0).next().unwrap_or_default()).into_owned();
    let named = |sig: &[u8; 4]| -> Vec<(String, Vec<String>)> {
        let records = base.form_ids(sig).iter().filter_map(|&id| base.read(id));
        records.filter_map(|rec| Some((text(rec.first(b"EDID")?), rec.subs.iter().filter(|sub| &sub.sig == b"ANAM").map(|sub| text(&sub.data)).collect()))).collect()
    };
    let mut by_name: FxHashMap<&str, Vec<&Event>> = FxHashMap::default();
    for event in catalog.events.values() {
        by_name.entry(&event.name).or_default().push(event);
    }
    let mut plays: Vec<(&Event, Vec<String>)> = Vec::new();
    for (editor_id, files) in named(b"SNDR") {
        let Some(name) = editor_id.strip_prefix("SF_") else { continue };
        let events = by_name.get(name).or_else(|| by_name.get(name.strip_suffix("_2D")?));
        plays.extend(events.into_iter().flatten().map(|event| (*event, files.clone())));
    }
    let tracks: FxHashMap<String, Vec<String>> = named(b"MUST").into_iter().collect();
    for rec in games.iter().flat_map(|game| game.form_ids(b"MUST").iter().filter_map(|&id| game.read(id))) {
        let event = rec.first(b"MTSH").and_then(|data| start_guid(data, 0)).and_then(|guid| catalog.events.get(&guid));
        let files = rec.first(b"EDID").and_then(|data| tracks.get(&text(data)));
        plays.extend(event.zip(files).map(|(event, files)| (event, files.clone())));
    }
    let mut out = BTreeMap::new();
    for (event, files) in &plays {
        for media in event.media.iter().filter(|media| ids.contains(&media.id)) {
            let stem = media_stem(&media.short_name);
            let file = [format!("{stem}_{}", media.id), stem].iter().find_map(|stem| {
                files.iter().find(|file| {
                    let file = file.strip_prefix("Data\\").unwrap_or(file);
                    let below = [SOUND_ROOT, MUSIC_ROOT].iter().find_map(|root| file.strip_prefix(root)?.strip_prefix('\\'));
                    below.and_then(|name| name.rsplit_once('.')).is_some_and(|(name, _)| name.eq_ignore_ascii_case(stem))
                })
            });
            if let Some(file) = file {
                let at = file.strip_prefix("Data\\").unwrap_or(file).replace('\\', "/");
                out.entry(media.id).or_insert_with(|| MediaOut { xwm: at.to_ascii_lowercase().ends_with(".xwm"), at });
            }
        }
    }
    out
}

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const WWISE_VORBIS: u16 = 0xFFFF;

pub fn wem_uses_vorbis(wem: &[u8]) -> bool {
    wem_format(wem) == Some(WWISE_VORBIS)
}

fn wem_format(wem: &[u8]) -> Option<u16> {
    if wem.get(..4) != Some(b"RIFF") || wem.get(12..16) != Some(b"fmt ") {
        return None;
    }
    Some(u16::from_le_bytes(wem.get(20..22)?.try_into().ok()?))
}

fn riff_chunks(wem: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let (mut fmt, mut data) = (None, None);
    let mut at = 12;
    while let Some(id) = wem.get(at..at + 4) {
        let size = u32::from_le_bytes(wem.get(at + 4..at + 8).ok_or("truncated chunk header")?.try_into().unwrap()) as usize;
        let body = wem.get(at + 8..(at + 8 + size).min(wem.len())).ok_or("truncated chunk")?;
        match id {
            b"fmt " => fmt = Some(body),
            b"data" => data = Some(body),
            _ => {}
        }
        at += 8 + size + size % 2;
    }
    Ok((fmt.ok_or("no fmt chunk")?, data.ok_or("no data chunk")?))
}

/// The file's size, from the archive index when it is archived, without reading it.
fn wem_len(path: &Path) -> Option<u64> {
    source_vfs::len(path).ok()
}

/// `(sample * 32767).round()` held to 16 bits, without the call `round` makes: a sample is exact as an
/// `f64`, so is the half added away from zero, and the cast drops the fraction.
fn pcm16(sample: f32) -> i16 {
    let scaled = f64::from(sample * 32767.0);
    ((scaled + 0.5f64.copysign(scaled)) as i32).clamp(-32768, 32767) as i16
}

/// A Starfield `.wem` (16-bit PCM or Wwise Vorbis) as 16-bit PCM, at most stereo. Wwise writes PCM with a
/// 24-byte EXTENSIBLE `fmt ` (no subformat GUID) that general WAV readers reject, so it is read here.
pub fn wem_to_pcm(wem: &[u8], codebooks: Option<&CodebookTable>) -> Result<Pcm, String> {
    let (sample_rate, channels, samples): (u32, usize, Vec<i16>) = match wem_format(wem) {
        Some(WAVE_FORMAT_PCM | WAVE_FORMAT_EXTENSIBLE) => {
            let (fmt, data) = riff_chunks(wem)?;
            let field = |at: usize| fmt.get(at..at + 2).map(|b| u16::from_le_bytes(b.try_into().unwrap())).ok_or("short fmt chunk");
            if field(14)? != 16 {
                return Err(format!("{}-bit PCM wem", field(14)?));
            }
            let rate = u32::from_le_bytes(fmt.get(4..8).ok_or("short fmt chunk")?.try_into().unwrap());
            (rate, usize::from(field(2)?), data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect())
        }
        Some(WWISE_VORBIS) => {
            let codebooks = codebooks.ok_or("Wwise Vorbis needs the Starfield.exe codebook table, which was not found")?;
            let d = audio_native::decode::decode_audio_bytes(wem_to_ogg(wem, codebooks)?, "ogg", true)?;
            (d.sample_rate, usize::from(d.channels), d.samples.iter().map(|&s| pcm16(s)).collect())
        }
        Some(other) => return Err(format!("unsupported wem codec 0x{other:04X}")),
        None => return Err("not a RIFF wem".into()),
    };
    if channels == 0 || sample_rate == 0 || samples.len() < channels {
        return Err("no audio samples".into());
    }
    if channels <= 2 {
        return Ok(Pcm { sample_rate, channels: channels as u16, samples });
    }
    // shortcut: surround beds fold even channels left and odd right (no matrix); upgrade if a bed sounds lopsided.
    let side = |frame: &[i16], parity: usize| {
        let picked: Vec<i32> = frame.iter().skip(parity).step_by(2).map(|&s| i32::from(s)).collect();
        (picked.iter().sum::<i32>() / picked.len() as i32) as i16
    };
    let samples = samples.chunks_exact(channels).flat_map(|frame| [side(frame, 0), side(frame, 1)]).collect();
    Ok(Pcm { sample_rate, channels: 2, samples })
}

pub fn pcm_wav_bytes(pcm: &Pcm) -> Vec<u8> {
    let data_len = (pcm.samples.len() * 2) as u32;
    let block_align = pcm.channels * 2;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&WAVE_FORMAT_PCM.to_le_bytes());
    b.extend_from_slice(&pcm.channels.to_le_bytes());
    b.extend_from_slice(&pcm.sample_rate.to_le_bytes());
    b.extend_from_slice(&(pcm.sample_rate * u32::from(block_align)).to_le_bytes());
    b.extend_from_slice(&block_align.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in &pcm.samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    b
}

pub fn convert_wem(wem: &[u8], xwm: bool, codebooks: Option<&CodebookTable>) -> Result<Vec<u8>, String> {
    let pcm = wem_to_pcm(wem, codebooks)?;
    if xwm { xwma::encode(&pcm, None) } else { Ok(pcm_wav_bytes(&pcm)) }
}

struct WemJob {
    wem: PathBuf,
    out: DataPath,
    xwm: bool,
    codebooks: Option<Arc<CodebookTable>>,
    input_bytes: u64,
}

impl AssetJob for WemJob {
    const KIND: JobKind = JobKind::Sound;
    type Out = ();

    fn key(&self) -> JobKey {
        let params = format!("starfield_wem\n{}\n{}", self.out.as_str(), self.xwm);
        JobKey::new(Self::KIND, params.as_bytes(), &[regen_core::jobs::input_fingerprint(&self.wem)])
    }

    fn estimate(&self) -> u64 {
        // Decoded PCM is ~10x a Vorbis wem.
        Self::KIND.estimate(self.input_bytes * 10)
    }

    fn run(&self, cx: &JobCx<'_>) -> Result<(), ItemFailure> {
        let fail = |e: String| ItemFailure::Failed(format!("{}: {e}", self.wem.display()));
        let wem = source_vfs::read(&self.wem).map_err(|e| fail(e.to_string()))?;
        let bytes = convert_wem(&wem, self.xwm, self.codebooks.as_deref()).map_err(fail)?;
        cx.sink().put(&self.out, &bytes, cx.by()).map_err(|e| fail(e.to_string()))?;
        Ok(())
    }

    fn cacheable(&self, _out: &()) -> bool {
        true
    }

    fn cached(&self, _outputs: &[regen_core::Receipt]) -> Option<()> {
        Some(())
    }
}

pub fn build_sndr(form_key: FormKey, editor_id: &str, event: &Event, ambience: bool, files: &[String], interner: &StringInterner) -> Record {
    let fo4 = |local: u32| FieldValue::FormKey(FormKey { local, plugin: interner.intern(FO4_MASTER) });
    let ui = event.bank == "Starfield_UI";
    let category = if ui {
        AUDIO_CATEGORY_UI
    } else if event.bank == MUSIC_BANK {
        AUDIO_CATEGORY_MUS
    } else if ambience || event.bank == "Starfield_AMB" {
        AUDIO_CATEGORY_AMB
    } else {
        AUDIO_CATEGORY_SFX
    };
    let output_model = if ui {
        SOM_UI_DEFAULT
    } else if ambience || event.bank == MUSIC_BANK {
        SOM_STEREO
    } else {
        // No range takes the widest model: a narrower one silenced player-side and distance-layered sounds.
        let units = event.max_attenuation.map_or(u32::MAX, |meters| (meters * STARFIELD_METERS_TO_FO4_UNITS) as u32);
        DISTANCE_OUTPUT_MODELS.iter().min_by_key(|(d, _)| d.abs_diff(units)).map(|(_, id)| *id).unwrap()
    };
    let mut record = Record::new(SigCode::from_str("SNDR").unwrap(), form_key);
    let eid = interner.intern(editor_id);
    record.eid = Some(eid);
    let mut push = |sig: &str, value: FieldValue| record.fields.push(FieldEntry { sig: SubrecordSig::from_str(sig).unwrap(), value });
    push("EDID", FieldValue::String(eid));
    push("CNAM", FieldValue::Uint(STANDARD_DESCRIPTOR_TYPE));
    push("GNAM", fo4(category));
    for file in files {
        push("ANAM", FieldValue::String(interner.intern(file)));
    }
    push("ONAM", fo4(output_model));
    push("LNAM", FieldValue::Bytes(SmallVec::from_slice(&[0, if event.looping { LNAM_LOOP } else { 0 }, 0, 0])));
    // Frequency shift, variance, priority, dB variance, static attenuation (u16).
    push("BNAM", FieldValue::Bytes(SmallVec::from_slice(&[0, 0, DEFAULT_PRIORITY, 0, 0, 0])));
    record
}

/// FO4 `SOUN.REPT`: min and max seconds between plays, not stackable.
pub fn repeat_field((min, max): (f32, f32)) -> FieldValue {
    let mut bytes = SmallVec::new();
    bytes.extend_from_slice(&min.to_le_bytes());
    bytes.extend_from_slice(&max.to_le_bytes());
    bytes.push(0);
    FieldValue::Bytes(bytes)
}

pub fn sndr_editor_id(event: &Event, ambience: bool) -> String {
    format!("SF_{}{}", event.name, if ambience { "_2D" } else { "" })
}

/// Sets `sig` to `value`, a missing subrecord goes where the FO4 schema orders it.
pub(crate) fn set_field(record: &mut Record, schema: &AuthoringSchema, sig: &str, value: FieldValue) {
    let sub = SubrecordSig::from_str(sig).unwrap();
    if let Some(entry) = record.fields.iter_mut().find(|f| f.sig == sub) {
        entry.value = value;
        return;
    }
    let at = schema_insert_at(record, schema, sig);
    record.fields.insert(at, FieldEntry { sig: sub, value });
}

/// Where a new `sig` subrecord goes: before the first field the FO4 schema orders after it.
fn schema_insert_at(record: &Record, schema: &AuthoringSchema, sig: &str) -> usize {
    let order: Vec<&str> = schema.record_def(record.sig.as_str()).map(|d| d.subrecords.iter().map(|s| s.id.as_str()).collect()).unwrap_or_default();
    let rank = |s: &str| order.iter().position(|o| *o == s);
    rank(sig).and_then(|own| record.fields.iter().position(|f| rank(f.sig.as_str()).is_some_and(|r| r > own))).unwrap_or(record.fields.len())
}

const ACTOR_SOUND_SIGS: [&str; 5] = ["CS2H", "CS2K", "CS2D", "CS2E", "CS2F"];
const ACBS_HAS_BASE_SOUND_DATA: u64 = 0x100;

/// Replaces the NPC_'s actor sounds with one keyless row playing `sndr` and sets ACBS "Has Base Sound Data".
fn set_actor_sound(record: &mut Record, schema: &AuthoringSchema, sndr: FormKey, stop_when_unconscious: bool, interner: &StringInterner) {
    record.fields.retain(|f| !ACTOR_SOUND_SIGS.contains(&f.sig.as_str()));
    let at = schema_insert_at(record, schema, "CS2H");
    let rows = [
        ("CS2H", FieldValue::Uint(1)),
        ("CS2D", FieldValue::FormKey(sndr)),
        ("CS2E", FieldValue::Bytes(SmallVec::new())),
        ("CS2F", FieldValue::Bytes(SmallVec::from_slice(&[u8::from(stop_when_unconscious)]))),
    ];
    for (i, (sig, value)) in rows.into_iter().enumerate() {
        record.fields.insert(at + i, FieldEntry { sig: SubrecordSig::from_str(sig).unwrap(), value });
    }
    let Some(acbs) = record.fields.iter_mut().find(|f| f.sig.as_str() == "ACBS") else { return };
    match &mut acbs.value {
        FieldValue::Struct(fields) => {
            if let Some((_, FieldValue::Uint(flags))) = fields.iter_mut().find(|(k, _)| interner.resolve(*k) == Some("flags")) {
                *flags |= ACBS_HAS_BASE_SOUND_DATA;
            }
        }
        FieldValue::Bytes(bytes) if bytes.len() >= 4 => bytes[1] |= (ACBS_HAS_BASE_SOUND_DATA >> 8) as u8,
        _ => {}
    }
}

pub fn build_kssm(form_key: FormKey, editor_id: &str, primary: FormKey, keywords: &[FormKey], reverbs: &[(u32, FormKey)], interner: &StringInterner) -> Record {
    let mut record = Record::new(SigCode::from_str("KSSM").unwrap(), form_key);
    let eid = interner.intern(editor_id);
    record.eid = Some(eid);
    let mut push = |sig: &str, value: FieldValue| record.fields.push(FieldEntry { sig: SubrecordSig::from_str(sig).unwrap(), value });
    push("EDID", FieldValue::String(eid));
    push("DNAM", FieldValue::FormKey(primary));
    for keyword in keywords {
        push("KNAM", FieldValue::FormKey(*keyword));
    }
    for (class, sndr) in reverbs {
        push("RNAM", FieldValue::Struct(vec![(interner.intern("reverb_class"), FieldValue::Uint(u64::from(*class))), (interner.intern("descriptor"), FieldValue::FormKey(*sndr))]));
    }
    record
}

/// Points a struct subrecord's FormID field at `sndr`: by name when decoded, by offset when raw.
fn set_struct_form(record: &mut Record, sig: &str, name: &str, offset: usize, sndr: FormKey, sndr_raw: u32, interner: &StringInterner) -> bool {
    let sub = SubrecordSig::from_str(sig).unwrap();
    let Some(entry) = record.fields.iter_mut().find(|f| f.sig == sub) else { return false };
    match &mut entry.value {
        FieldValue::Struct(fields) => match fields.iter_mut().find(|(k, _)| interner.resolve(*k) == Some(name)) {
            Some(field) => {
                field.1 = FieldValue::FormKey(sndr);
                true
            }
            None => false,
        },
        FieldValue::Bytes(bytes) if bytes.len() >= offset + 4 => {
            bytes[offset..offset + 4].copy_from_slice(&sndr_raw.to_le_bytes());
            true
        }
        _ => false,
    }
}

fn must_track_type(cnam: Option<&[u8]>) -> Option<u64> {
    let text = cnam?.split(|&b| b == 0).next()?;
    match text {
        b"PaletteTrack" => Some(MUST_PALETTE),
        b"SingleTrack" => Some(MUST_SINGLE),
        b"SilentTrack" => Some(MUST_SILENT),
        _ => None,
    }
}

pub struct StarfieldSoundsPhase;

impl Phase for StarfieldSoundsPhase {
    fn name(&self) -> &'static str {
        PHASE
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let log = |ctx: &PhaseCtx<'_>, level: LogLevel, message: String| {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: PHASE, level, message });
        };
        let internal = |e: String| PhaseError::Internal(format!("{PHASE}: {e}"));
        let soundbanks = ctx.source_extracted_dir.join("sound").join("soundbanks");
        let bank_dirs: Vec<PathBuf> = ctx.source_roots().iter().map(|root| root.join("sound").join("soundbanks")).collect();
        let info = soundbanks.join("soundbanksinfo.json");
        let Ok(json) = source_vfs::read_to_string(&info) else {
            log(ctx, LogLevel::Warn, format!("{PHASE}: {} is missing; no sounds converted", info.display()));
            return Ok(PhaseReport { warnings: 1, ..Default::default() });
        };
        let mut bank_infos: Vec<PathBuf> = bank_dirs.iter().flat_map(|dir| source_vfs::read_dir(dir).unwrap_or_default()).collect();
        bank_infos.retain(|path| {
            path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                && path.file_stem().and_then(|stem| stem.to_str()).is_some_and(|stem| stem.bytes().all(|b| b.is_ascii_digit()))
        });
        bank_infos.sort();
        let mut jsons = vec![json];
        for path in &bank_infos {
            let json = source_vfs::read_to_string(path).map_err(|e| e.to_string());
            if path.starts_with(&soundbanks) {
                jsons.push(json.map_err(|e| internal(format!("{}: {e}", path.display())))?);
                continue;
            }
            match json.and_then(|json| WwiseCatalog::parse(&json).map(|_| json)) {
                Ok(json) => jsons.push(json),
                Err(e) => log(ctx, LogLevel::Warn, format!("{PHASE}: {}: {e}; the sounds it lists are skipped", path.display())),
            }
        }
        let jsons: Vec<&str> = jsons.iter().map(String::as_str).collect();
        let mut catalog = WwiseCatalog::parse_all(&jsons).map_err(|e| internal(format!("{}: {e}", info.display())))?;
        catalog.apply_overrides();
        let (blended, repeating) = match HircIndex::load_dirs(&bank_dirs) {
            Ok(hirc) => {
                // The game's own file first: a mod's replacement must not change which layer the base conversion kept.
                let blended = catalog.apply_blend_layers(&hirc, |id| bank_dirs.iter().rev().find_map(|dir| wem_len(&dir.join(format!("{id}.wem")))).unwrap_or(0));
                (blended, catalog.apply_repeat_delays(&hirc))
            }
            Err(e) => {
                log(ctx, LogLevel::Warn, format!("{PHASE}: no HIRC index ({e}); blend events keep every layer"));
                (0, 0)
            }
        };
        let source_handle = ctx.run.source_handle().ok_or_else(|| internal("requires a source plugin".into()))?;
        let source_path = regen_taps::write::handle_file_path(source_handle).map(PathBuf::from).ok_or_else(|| internal("source plugin has no file".into()))?;
        let source = Plugin::open(&source_path).map_err(|e| internal(format!("{}: {e}", source_path.display())))?;
        ctx.check_cancel()?;

        let uses = collect_uses(&source, &catalog);
        let vehicle = vehicle_sounds(&source, &catalog);
        let kssms = collect_kssms(&source, &catalog);
        let fire_one_shots = catalog.apply_fire_one_shots(&kssms);
        let foley = weapon_foley(&source, &catalog, &ctx.source_extracted_dir.join("meshes"));
        let mut sounds: BTreeSet<SoundKey> = uses.iter().map(Use::sound).collect();
        sounds.extend(vehicle.iter().copied());
        sounds.extend(kssms.iter().flat_map(Kssm::sounds));
        sounds.extend(foley.iter().copied());
        let media = plan_media(&catalog, &sounds);
        let mod_media: BTreeSet<u32> = bank_dirs
            .iter()
            .take(bank_dirs.len() - 1)
            .flat_map(|dir| source_vfs::read_dir(dir).unwrap_or_default())
            .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wem")))
            .filter_map(|path| path.file_stem()?.to_str()?.parse().ok())
            .collect();
        let mut replaced = BTreeMap::new();
        if let Some(base) = ctx.run.config.converted_master_plugins.first().filter(|_| !mod_media.is_empty()) {
            let open = |path: &PathBuf| Plugin::open(path).map_err(|e| internal(format!("{}: {e}", path.display())));
            let games = ctx.run.config.user_mod_base_masters.iter().map(open).collect::<Result<Vec<_>, _>>()?;
            replaced = replaced_media(&catalog, &open(base)?, &games, &mod_media);
            let mut taken: BTreeSet<String> = media.values().map(|out| out.at.to_ascii_lowercase()).collect();
            replaced.retain(|_, out| taken.insert(out.at.to_ascii_lowercase()));
        }

        // Wwise Vorbis needs the codebook table in the game executable beside `Data\`.
        let exe = ctx.params.get("codebook_executable").and_then(JsonValue::as_str).map(PathBuf::from).or_else(|| source_path.parent()?.parent().map(|game| game.join("Starfield.exe")));
        let codebooks = match exe.as_deref().map(codebooks_in) {
            Some(Ok(table)) => Some(table),
            Some(Err(e)) => {
                log(ctx, LogLevel::Warn, format!("{PHASE}: no Wwise Vorbis codebooks ({e}); Vorbis media are skipped"));
                None
            }
            None => None,
        };

        let mut jobs = Vec::with_capacity(media.len());
        let mut job_ids = Vec::with_capacity(media.len());
        let mut failures: Vec<String> = Vec::new();
        for (id, out) in media.iter().chain(&replaced) {
            let wem = file_in_roots(&bank_dirs, format!("{id}.wem"));
            let Some(input_bytes) = wem_len(&wem) else {
                failures.push(format!("{} is missing", wem.display()));
                continue;
            };
            let out_path = DataPath::new(&out.at).map_err(|e| internal(e.to_string()))?;
            jobs.push(WemJob { wem, out: out_path, xwm: out.xwm, codebooks: codebooks.clone(), input_bytes });
            job_ids.push(*id);
        }
        let core = crate::phase::sounds::asset_jobs_core(ctx);
        let runner = Jobs { workers: ctx.run.config.conversion_workers, budget: &core.budget, sink: &core.sink, gpu: None, cancel: ctx.cancel };
        let results = runner.run_with(&jobs, || {});
        let mut converted: BTreeSet<u32> = BTreeSet::new();
        let mut written = 0u32;
        for (id, result) in job_ids.iter().zip(results) {
            match result {
                Ok(()) => {
                    converted.insert(*id);
                    written += 1;
                }
                Err(ItemFailure::Cancelled) => return Err(PhaseError::Cancelled),
                Err(ItemFailure::Failed(message)) => failures.push(message),
            }
        }
        regen_core::sink::store_receipts(ctx.mod_path, &core.sink.receipts()).map_err(|e| internal(format!("receipt store: {e}")))?;
        for message in failures.iter().take(20) {
            log(ctx, LogLevel::Warn, format!("{PHASE}: {message}"));
        }
        let unplayed: Vec<String> = mod_media.iter().filter(|id| !media.contains_key(id) && !replaced.contains_key(id)).map(|id| format!("{id}.wem")).collect();
        if !unplayed.is_empty() {
            let names = unplayed.iter().take(20).cloned().collect::<Vec<_>>().join(", ");
            log(ctx, LogLevel::Warn, format!("{PHASE}: {} of the mod's sound file(s) are not converted, nothing converted plays them: {names}", unplayed.len()));
        }
        ctx.check_cancel()?;

        let files_of = |guid: &[u8; 16]| -> Vec<String> {
            catalog.events[guid].media.iter().filter(|m| converted.contains(&m.id)).filter_map(|m| Some(media.get(&m.id)?.record_path())).collect()
        };

        // One SNDR per event that kept a file; field uses only (a MUST names its file directly).
        let mut field_sounds: BTreeSet<SoundKey> = uses.iter().filter(|u| !matches!(u, Use::MustTrack { .. })).map(Use::sound).collect();
        field_sounds.extend(vehicle.iter().copied());
        field_sounds.extend(kssms.iter().flat_map(Kssm::sounds));
        field_sounds.extend(foley.iter().copied());
        let mut ordered: Vec<(String, SoundKey)> = field_sounds.iter().filter(|k| !files_of(&k.guid).is_empty()).map(|k| (sndr_editor_id(&catalog.events[&k.guid], k.ambience), *k)).collect();
        ordered.sort();
        let interner = &ctx.run.interner;
        let synth = interner.intern(SYNTH_PLUGIN);
        let state = ctx.run.mapper_state.as_mut().ok_or_else(|| internal("mapper_state not initialized; must run after translate".into()))?;
        let mut mapper = FormKeyMapper::from_state(state, interner);
        let mut sndrs: FxHashMap<SoundKey, FormKey> = FxHashMap::default();
        let mut sidecar_sndrs: FxHashMap<String, FormKey> = FxHashMap::default();
        let mut new_records = Vec::with_capacity(ordered.len());
        for (i, (eid, key)) in ordered.iter().enumerate() {
            // The run's handle for the sidecar; the id comes from the event's key.
            let synth_key = FormKey { local: i as u32 + 1, plugin: synth };
            let stable = ConverterKey::new("SNDR.sf", format_args!("{}|{}", hex::encode(key.guid), if key.ambience { "2d" } else { "3d" }));
            let fk = match mapper.vanilla_remap(synth_key, interner.intern(eid), SigCode(*b"SNDR")) {
                Some(vanilla) => {
                    mapper.add_mapping(synth_key, vanilla);
                    vanilla
                }
                None => mapper.allocate_keyed(synth_key, &stable).map_err(internal)?,
            };
            if vehicle.contains(key) {
                if let Some(guid) = conv_rules_starfield::vehicle_data::wwise_guid(&key.guid) {
                    sidecar_sndrs.insert(guid, synth_key);
                }
                sidecar_sndrs.insert(catalog.events[&key.guid].name.clone(), synth_key);
            }
            new_records.push(build_sndr(fk, eid, &catalog.events[&key.guid], key.ambience, &files_of(&key.guid), interner));
            sndrs.insert(*key, fk);
        }
        let options = mapper.state().options.clone();
        let schema_target = ctx.run.schema_target.clone();
        let target_handle = ctx.run.target_handle_id;
        let mut changed = Vec::new();

        // KSSMs: every keyword must resolve (a missing one would widen the match to other weapons).
        let kssm_sig = SigCode::from_str("KSSM").unwrap();
        let (mut kssm_built, mut kssm_unresolved) = (0u32, 0u32);
        for kssm in &kssms {
            let resolve = |raw: u32| options.source_form_key_for_raw_formid(raw, interner).and_then(|src| mapper.lookup(src));
            let keywords: Option<Vec<FormKey>> = kssm.keywords.iter().map(|&k| resolve(k)).collect();
            let (Some(keywords), Some(&primary)) = (keywords.filter(|k| !k.is_empty()), sndrs.get(&kssm.primary)) else {
                kssm_unresolved += 1;
                continue;
            };
            let reverbs: Vec<(u32, FormKey)> = kssm.reverbs.iter().filter_map(|(c, s)| Some((*c, *sndrs.get(s)?))).collect();
            let Some(src) = options.source_form_key_for_raw_formid(kssm.form_id, interner) else { continue };
            let fk = mapper.try_allocate_or_resolve(src, Some(interner.intern(&kssm.editor_id)), kssm_sig).map_err(PhaseError::Internal)?;
            // A vanilla FO4 KSSM with the EditorID stays as Fallout4.esm has it.
            if fk.plugin != mapper.output_plugin_sym() {
                continue;
            }
            let record = build_kssm(fk, &kssm.editor_id, primary, &keywords, &reverbs, interner);
            if read_record_relayout_by_form_key(target_handle, &fk, schema_target.as_ref(), interner, None).is_ok() {
                changed.push(record);
            } else {
                new_records.push(record);
            }
            kssm_built += 1;
        }

        let target_of = |form_id: u32| options.source_form_key_for_raw_formid(form_id, interner).and_then(|src| mapper.lookup(src));
        let target_masters = ctx.run.config.target_master_names.len() as u32;

        let mut edits: BTreeMap<u32, Vec<&Use>> = BTreeMap::new();
        for u in &uses {
            edits.entry(u.form_id()).or_default().push(u);
        }
        for &form_id in source.form_ids(b"MUST") {
            edits.entry(form_id).or_default();
        }

        let mut unwired = 0u32;
        let mut actor_sounds = 0u32;
        for (form_id, list) in &edits {
            let Some(tfk) = target_of(*form_id) else { continue };
            let Ok(mut record) = read_record_relayout_by_form_key(target_handle, &tfk, schema_target.as_ref(), interner, None) else { continue };
            let mut dirty = false;
            for u in list {
                match u {
                    Use::Field { sig: record_sig, slot, sound, .. } => {
                        let Some(&sndr) = sndrs.get(sound) else { continue };
                        match slot {
                            Slot::Form(sig) => {
                                set_field(&mut record, schema_target.as_ref(), std::str::from_utf8(*sig).unwrap(), FieldValue::FormKey(sndr));
                                if let Some(repeat) = catalog.events.get(&sound.guid).and_then(|e| e.repeat).filter(|_| record_sig == b"SOUN") {
                                    set_field(&mut record, schema_target.as_ref(), "REPT", repeat_field(repeat));
                                }
                                dirty = true;
                            }
                            Slot::StructField(sig, name, offset) => {
                                let raw = (target_masters << 24) | sndr.local;
                                if set_struct_form(&mut record, std::str::from_utf8(*sig).unwrap(), name, *offset, sndr, raw, interner) {
                                    dirty = true;
                                } else {
                                    unwired += 1;
                                }
                            }
                        }
                    }
                    Use::MustTrack { sound, .. } => {
                        if let Some(file) = files_of(&sound.guid).into_iter().next() {
                            set_field(&mut record, schema_target.as_ref(), "ANAM", FieldValue::String(interner.intern(&file)));
                            dirty = true;
                        }
                    }
                    Use::ActorSound { sound, stop_when_unconscious, .. } => {
                        let Some(&sndr) = sndrs.get(sound) else { continue };
                        set_actor_sound(&mut record, schema_target.as_ref(), sndr, *stop_when_unconscious, interner);
                        actor_sounds += 1;
                        dirty = true;
                    }
                }
            }
            if record.sig.as_str() == "MUST" {
                let src = source.read(*form_id);
                if let Some(kind) = src.as_ref().and_then(|r| must_track_type(r.first(b"CNAM"))) {
                    set_field(&mut record, schema_target.as_ref(), "CNAM", FieldValue::Uint(kind));
                    dirty = true;
                }
                let tracks: Vec<FieldValue> = src
                    .as_ref()
                    .and_then(|r| r.first(b"SNAM"))
                    .map(|d| d.chunks_exact(4).filter_map(|c| target_of(u32::from_le_bytes(c.try_into().unwrap()))).map(FieldValue::FormKey).collect())
                    .unwrap_or_default();
                if !tracks.is_empty() {
                    set_field(&mut record, schema_target.as_ref(), "SNAM", FieldValue::List(tracks));
                    dirty = true;
                }
            }
            if dirty {
                changed.push(record);
            }
        }

        // WRLD ZNAM (music type): the translate whitelist drops it; the MUSC records themselves translate.
        let mut world_music = 0u32;
        let biomes = conv_rules_starfield::biomes::Biomes::read(&source);
        for &form_id in source.form_ids(b"WRLD") {
            let Some(musc) = source.read(form_id).and_then(|r| biomes.music(&r)) else { continue };
            let (Some(world), Some(music)) = (target_of(form_id), target_of(musc)) else { continue };
            let Ok(mut record) = read_record_relayout_by_form_key(target_handle, &world, schema_target.as_ref(), interner, None) else { continue };
            if record.sig.as_str() != "WRLD" {
                continue;
            }
            set_field(&mut record, schema_target.as_ref(), "ZNAM", FieldValue::FormKey(music));
            changed.push(record);
            world_music += 1;
        }

        let records_added = new_records.len() as u32;
        for record in new_records {
            add_record_native(target_handle, record, schema_target.as_ref(), interner).map_err(|e| internal(e.to_string()))?;
        }
        let records_changed = changed.len() as u32;
        replace_records_native(target_handle, changed, schema_target.as_ref(), interner).map_err(|e| internal(e.to_string()))?;
        ctx.run.starfield_sidecar_sndrs = sidecar_sndrs;

        log(
            ctx,
            LogLevel::Info,
            format!(
                "{PHASE}: events={} weapon_foley={} media={} converted={} failed={} blend_events={blended} repeating_events={repeating} records_added={records_added} records_wired={records_changed} unwired={unwired} kssm={kssm_built} kssm_unresolved={kssm_unresolved} fire_one_shots={fire_one_shots} actor_sounds={actor_sounds} world_music={world_music} replaced={}",
                sounds.len(),
                foley.len(),
                media.len(),
                written,
                failures.len(),
                replaced.len()
            ),
        );
        Ok(PhaseReport {
            records_added,
            records_changed,
            assets_written: written,
            warnings: failures.len() as u32 + unwired,
            items_failed: failures.len() as u32,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests;
