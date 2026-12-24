//! Native Wwise bank build for the `fo4:starfield` audio leg, from `docs/RE/wwise_native_spec.md`: each FO4
//! source is decoded to a PCM `<mediaId>.wem` (`wem`), and the output plugin gets one `<bankId>.bnk` (`bnk`)
//! plus the per-bank SoundBanksInfo JSON the game maps record GUIDs through. No Wwise install is involved.

use conv_core::error::ConversionError;
pub mod bnk;
pub mod encode;
pub mod hirc;
pub mod wem;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use audio_native::xwma::Pcm;
use serde_json::{Value, json};

use bnk::{NodeBase, Object};
use encode::fnv1_32;

/// How a source plays, which picks its mixer (bus, 2D/3D) and whether it loops (§3.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundKind {
    Music,
    AmbienceLoop,
    Door,
    /// A one-shot world sound.
    Effect,
}

impl SoundKind {
    const ALL: [SoundKind; 4] = [SoundKind::Music, SoundKind::AmbienceLoop, SoundKind::Door, SoundKind::Effect];

    fn bus(self) -> &'static str {
        match self {
            SoundKind::Music => "Bus_MUS_Score",
            SoundKind::AmbienceLoop => "Bus_AMB",
            SoundKind::Door => "Bus_DRS",
            SoundKind::Effect => "Bus_AMB",
        }
    }

    pub fn looping(self) -> bool {
        self == SoundKind::AmbienceLoop
    }

    fn is_3d(self) -> bool {
        self != SoundKind::Music
    }
}

pub struct BankInput {
    pub source_rel_path: String,
    pub path: PathBuf,
    pub kind: SoundKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WwiseEvent {
    pub event_name: String,
    /// WWED stores this as two little-endian u64s (hi‖lo) of the GUID written to the bank JSON.
    pub event_guid: [u8; 16],
    pub source_rel_path: String,
    pub media_id: u32,
    pub kind: SoundKind,
    /// The `<event>_Stop` event of a looping sound.
    pub stop: Option<StopEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopEvent {
    pub event_name: String,
    pub event_guid: [u8; 16],
}

const MAX_ATTENUATION_30M: &str = "30.";
const AMBIENCE_FADE_IN_MS: u32 = 500;
const AMBIENCE_FADE_OUT_MS: u32 = 1500;

/// Hands out object/media ids below 2^30 that miss every vanilla id (§1.4 collision rule).
struct Ids<'a> {
    vanilla: &'a HashSet<u32>,
    used: HashSet<u32>,
}

impl Ids<'_> {
    fn alloc(&mut self, seed: &str) -> u32 {
        (0u32..)
            .map(|salt| fnv1_32(&if salt == 0 { seed.to_string() } else { format!("{seed}#{salt}") }) & 0x3FFF_FFFF)
            .find(|id| *id != 0 && !self.vanilla.contains(id) && self.used.insert(*id))
            .unwrap()
    }

    /// Event ids are the name hash, so a clash cannot be salted away.
    fn event(&mut self, name: &str) -> Result<u32, ConversionError> {
        let id = fnv1_32(name);
        if self.vanilla.contains(&id) || !self.used.insert(id) {
            return Err(ConversionError::Conflict(format!("Wwise event id {id} of '{name}' is already taken")));
        }
        Ok(id)
    }
}

struct Media {
    id: u32,
    in_memory_size: u32,
    seconds: f64,
}

fn guid_string(seed: &str) -> String {
    format!("{{{}}}", encode::wwise_object_guid(seed))
}

/// Wwise's JSON number text: up to six decimals, trailing zeros dropped, the point kept (`80.`, `1.076542`).
fn wwise_number(v: f64) -> String {
    format!("{v:.6}").trim_end_matches('0').to_string()
}

fn streamed_file_json(media: &Media, source_rel_path: &str) -> Value {
    let stem = source_rel_path.rsplit_once('.').map_or(source_rel_path, |(stem, _)| stem).replace('/', "\\");
    json!({ "Id": media.id.to_string(), "Language": "SFX", "ShortName": format!("{stem}.wav"), "Path": format!("SFX\\{stem}.wem") })
}

fn event_json(bank_name: &str, name: &str, guid: &str, max_attenuation: Option<&str>, duration: Option<f64>, files: Option<&Value>) -> Value {
    let mut e = serde_json::Map::new();
    e.insert("Id".into(), json!(fnv1_32(name).to_string()));
    e.insert("Name".into(), json!(name));
    e.insert("ObjectPath".into(), json!(format!("\\Events\\{bank_name}\\{name}")));
    e.insert("GUID".into(), json!(guid));
    if let Some(max) = max_attenuation {
        e.insert("MaxAttenuation".into(), json!(max));
    }
    match duration {
        Some(seconds) => {
            e.insert("DurationType".into(), json!("OneShot"));
            e.insert("DurationMin".into(), json!(wwise_number(seconds)));
            e.insert("DurationMax".into(), json!(wwise_number(seconds)));
        }
        None => {
            e.insert("DurationType".into(), json!("Infinite"));
        }
    }
    if let Some(files) = files {
        e.insert("ReferencedStreamedFiles".into(), json!([files]));
    }
    Value::Object(e)
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// An `.xwm`, a voice `.fuz` (its embedded `.xwm`) or any file `audio_native::decode` reads, as s16 PCM at its
/// own rate; more than two channels fold to mono.
fn decode_source(path: &Path) -> Result<Pcm, ConversionError> {
    let bad = |e: String| ConversionError::InvalidData(format!("{}: {e}", path.display()));
    let pcm = if has_ext(path, "fuz") || has_ext(path, "xwm") {
        let bytes = source_vfs::read(path).map_err(ConversionError::external)?;
        let xwm = if has_ext(path, "fuz") { audio_native::lip::fuz_audio(&bytes).ok_or_else(|| bad("not a FUZE file".into()))? } else { &bytes };
        audio_native::xwma::decode(xwm).map_err(|e| bad(e.to_string()))?
    } else {
        let audio = audio_native::decode::decode_audio_file(path).map_err(bad)?;
        let samples = audio.samples.iter().map(|s| (s * 32767.0).round().clamp(-32768.0, 32767.0) as i16).collect();
        Pcm { sample_rate: audio.sample_rate, channels: audio.channels, samples }
    };
    if pcm.channels <= 2 {
        return Ok(pcm);
    }
    let channels = usize::from(pcm.channels);
    let samples = pcm.samples.chunks_exact(channels).map(|f| (f.iter().map(|&s| i32::from(s)).sum::<i32>() / channels as i32) as i16).collect();
    Ok(Pcm { sample_rate: pcm.sample_rate, channels: 1, samples })
}

/// Builds the bank for `bank_name` (the output plugin's base name, which is how the game finds it). Each
/// `(source_rel_path, kind)` must appear once; shared sources are encoded once. Every file goes to `emit` as it is produced so
/// media never pile up in memory. `vanilla_ids` holds every vanilla HIRC id and media id to avoid.
pub fn build_bank(
    inputs: &[BankInput],
    bank_name: &str,
    vanilla_ids: &HashSet<u32>,
    emit: &mut dyn FnMut(String, Vec<u8>) -> Result<(), ConversionError>,
) -> Result<Vec<WwiseEvent>, ConversionError> {
    let bank_id = fnv1_32(bank_name);
    let mut ids = Ids { vanilla: vanilla_ids, used: HashSet::new() };
    let mixers: HashMap<SoundKind, u32> = SoundKind::ALL.iter().map(|k| (*k, ids.alloc(&format!("fo4sf_mixer_{bank_name}_{k:?}")))).collect();

    let mut media: HashMap<&str, Media> = HashMap::new();
    let (mut sounds, mut actions, mut event_objects) = (Vec::new(), Vec::new(), Vec::new());
    let mut children: HashMap<SoundKind, Vec<u32>> = HashMap::new();
    let (mut events_json, mut files_json) = (Vec::new(), Vec::new());
    let mut events = Vec::with_capacity(inputs.len());

    for input in inputs {
        let rel = input.source_rel_path.as_str();
        if !media.contains_key(rel) {
            let pcm = decode_source(&input.path)?;
            let wem = wem::pcm_wem(&pcm, None);
            let m = Media {
                id: ids.alloc(&format!("fo4sf_media_{rel}")),
                in_memory_size: wem.in_memory_size(&pcm),
                seconds: pcm.samples.len() as f64 / f64::from(pcm.channels) / f64::from(pcm.sample_rate),
            };
            files_json.push(streamed_file_json(&m, rel));
            emit(format!("sound/soundbanks/{}.wem", m.id), wem.bytes)?;
            media.insert(rel, m);
        }
        let m = &media[rel];
        let kind = input.kind;
        let base = encode::sanitize_event_name(rel);
        let event_name = if kind.looping() { format!("{base}_LOOP") } else { base };
        let sound_id = ids.alloc(&format!("fo4sf_sound_{event_name}"));
        let props = if kind.looping() { vec![(bnk::PROP_LOOP_COUNT, 0)] } else { vec![] };
        sounds.push(Object::Sound {
            id: sound_id,
            plugin_id: bnk::PLUGIN_PCM,
            media_id: m.id,
            in_memory_size: m.in_memory_size,
            node: NodeBase { parent: mixers[&kind], props, ..NodeBase::default() },
        });
        children.entry(kind).or_default().push(sound_id);

        let max_attenuation = kind.is_3d().then_some(MAX_ATTENUATION_30M);
        let play_id = ids.alloc(&format!("fo4sf_play_{event_name}"));
        let fade_in = if kind.looping() { vec![(bnk::PROP_TRANSITION_TIME, AMBIENCE_FADE_IN_MS)] } else { vec![] };
        actions.push(Object::Action { id: play_id, action_type: bnk::ACTION_PLAY, target: sound_id, props: fade_in, bank_id });
        event_objects.push(Object::Event { id: ids.event(&event_name)?, actions: vec![play_id] });
        let guid = guid_string(&format!("event_{event_name}"));
        let file = streamed_file_json(m, rel);
        events_json.push(event_json(bank_name, &event_name, &guid, max_attenuation, (!kind.looping()).then_some(m.seconds), Some(&file)));

        let stop = if kind.looping() {
            let stop_name = format!("{event_name}_Stop");
            let stop_id = ids.alloc(&format!("fo4sf_stop_{event_name}"));
            let fade_out = vec![(bnk::PROP_TRANSITION_TIME, AMBIENCE_FADE_OUT_MS)];
            actions.push(Object::Action { id: stop_id, action_type: bnk::ACTION_STOP, target: sound_id, props: fade_out, bank_id: 0 });
            event_objects.push(Object::Event { id: ids.event(&stop_name)?, actions: vec![stop_id] });
            let stop_guid = guid_string(&format!("event_{stop_name}"));
            events_json.push(event_json(bank_name, &stop_name, &stop_guid, Some("0."), Some(0.0), None));
            Some(StopEvent { event_guid: encode::guid_string_to_bytes(&stop_guid)?, event_name: stop_name })
        } else {
            None
        };
        events.push(WwiseEvent {
            event_guid: encode::guid_string_to_bytes(&guid)?,
            event_name,
            source_rel_path: input.source_rel_path.clone(),
            media_id: m.id,
            kind,
            stop,
        });
    }

    let mut objects = Vec::new();
    if inputs.iter().any(|i| i.kind.is_3d()) {
        objects.push(Object::Raw { kind: bnk::ATTENUATION_30M[0], body: bnk::ATTENUATION_30M[5..].to_vec() });
    }
    objects.append(&mut sounds);
    for kind in SoundKind::ALL {
        let Some(children) = children.remove(&kind) else { continue };
        let (positioning, bits3d, props) =
            if kind.is_3d() { (0x03, 0x09, vec![(bnk::PROP_ATTENUATION, bnk::ATTENUATION_30M_ID)]) } else { (0x01, 0, vec![]) };
        let node = NodeBase { override_bus: fnv1_32(kind.bus()), props, positioning, bits3d, ..NodeBase::default() };
        objects.push(Object::ActorMixer { id: mixers[&kind], node, children });
    }
    objects.append(&mut actions);
    objects.append(&mut event_objects);
    emit(format!("sound/soundbanks/{bank_id}.bnk"), bnk::write_bank(bank_id, &objects))?;

    let info = json!({ "SoundBanksInfo": {
        "Platform": "Windows",
        "BasePlatform": "Windows",
        "SchemaVersion": "12",
        "SoundbankVersion": bnk::BANK_VERSION.to_string(),
        "RootPaths": { "ProjectRoot": "", "SourceFilesRoot": "", "SoundBanksRoot": "", "ExternalSourcesInputFile": "", "ExternalSourcesOutputRoot": "" },
        "SoundBanks": [{
            "Id": bank_id.to_string(),
            "GUID": guid_string(&format!("bank_{bank_name}")),
            "Language": "SFX",
            // UNKNOWN-7: the value's meaning is unknown and the runtime does not read the key; any u32 shape.
            "Hash": fnv1_32(&format!("fo4sf_bank_hash_{bank_name}")).to_string(),
            "ObjectPath": format!("\\SoundBanks\\{bank_name}"),
            "ShortName": bank_name,
            "Path": format!("{bank_id}.bnk"),
            "IncludedEvents": events_json,
            "ReferencedStreamedFiles": files_json,
        }],
    }});
    let mut json_bytes = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut json_bytes, serde_json::ser::PrettyFormatter::with_indent(b" "));
    serde::Serialize::serialize(&info, &mut serializer).map_err(ConversionError::external)?;
    emit(format!("sound/soundbanks/{bank_id}.json"), json_bytes)?;
    Ok(events)
}

/// A vanilla `sound/soundbanks/` file for tests: under `STARFIELD_EXTRACTED_DIR`, else the repo's `extracted/starfield`.
#[cfg(test)]
pub(crate) fn vanilla_soundbank_file(name: &str) -> Option<Vec<u8>> {
    let root = std::env::var_os("STARFIELD_EXTRACTED_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted/starfield"));
    source_vfs::read(root.join("sound/soundbanks").join(name)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_bank_parses_back_with_expected_ids() {
        let root = tempfile::tempdir().unwrap();
        let tone = |rate: u32, channels: u16| Pcm { sample_rate: rate, channels, samples: (0..rate as usize / 10 * usize::from(channels)).map(|i| ((i as f32 * 0.06).sin() * 8000.0) as i16).collect() };
        let xwm = root.path().join("Track.xwm");
        std::fs::write(&xwm, audio_native::xwma::encode(&tone(44_100, 2), None).unwrap()).unwrap();
        let wav = root.path().join("Hum.wav");
        audio_native::xwma::write_wav(&wav, &tone(48_000, 1)).unwrap();
        let inputs = vec![
            BankInput { source_rel_path: "music/track.xwm".into(), path: xwm, kind: SoundKind::Music },
            BankInput { source_rel_path: "sound/fx/hum.wav".into(), path: wav.clone(), kind: SoundKind::AmbienceLoop },
            BankInput { source_rel_path: "sound/fx/hum.wav".into(), path: wav, kind: SoundKind::Door },
        ];
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        let vanilla: HashSet<u32> = [fnv1_32("fo4sf_media_music/track.xwm") & 0x3FFF_FFFF].into();
        let events = build_bank(&inputs, "Fallout4_SF", &vanilla, &mut |p, b| {
            files.push((p, b));
            Ok(())
        })
        .unwrap();

        let bank_id = 3_768_386_522u32;
        let file = |rel: &str| &files.iter().find(|(p, _)| p == rel).unwrap_or_else(|| panic!("no {rel}")).1;
        assert_eq!(files.len(), 4, "two media (the hum is encoded once), the bank and its JSON");
        assert!(events.iter().all(|e| !vanilla.contains(&e.media_id) && e.media_id < 1 << 30), "media ids dodge vanilla ids");
        assert_eq!(events[1].media_id, events[2].media_id);
        for e in &events {
            let pcm = crate::phase::starfield_sounds::wem_to_pcm(file(&format!("sound/soundbanks/{}.wem", e.media_id)), None).unwrap();
            assert_eq!(pcm.channels, if e.kind == SoundKind::Music { 2 } else { 1 });
        }

        let (id, objects) = bnk::read_bank(file(&format!("sound/soundbanks/{bank_id}.bnk"))).unwrap();
        assert_eq!(id, bank_id);
        let kinds: Vec<&str> = objects
            .iter()
            .map(|o| match o {
                Object::Raw { .. } => "att",
                Object::Sound { .. } => "snd",
                Object::ActorMixer { .. } => "mix",
                Object::Action { .. } => "act",
                Object::Event { .. } => "evt",
            })
            .collect();
        assert_eq!(kinds, ["att", "snd", "snd", "snd", "mix", "mix", "mix", "act", "act", "act", "act", "evt", "evt", "evt", "evt"]);
        let event_ids: Vec<u32> = objects.iter().filter(|o| matches!(o, Object::Event { .. })).map(Object::id).collect();
        let names = ["FO4SF_MUSIC_TRACK_XWM", "FO4SF_SOUND_FX_HUM_WAV_LOOP", "FO4SF_SOUND_FX_HUM_WAV_LOOP_Stop", "FO4SF_SOUND_FX_HUM_WAV"];
        assert_eq!(event_ids, names.map(fnv1_32));
        let looping: Vec<_> = objects
            .iter()
            .filter_map(|o| match o {
                Object::Sound { node, .. } if !node.props.is_empty() => Some(node.props.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(looping, [vec![(bnk::PROP_LOOP_COUNT, 0)]], "only the ambience Sound loops");
        assert!(objects.iter().any(|o| matches!(o, Object::Action { action_type: bnk::ACTION_STOP, .. })));

        let info: Value = serde_json::from_slice(file(&format!("sound/soundbanks/{bank_id}.json"))).unwrap();
        let bank = &info["SoundBanksInfo"]["SoundBanks"][0];
        assert_eq!((bank["ShortName"].as_str(), bank["Id"].as_str()), (Some("Fallout4_SF"), Some("3768386522")));
        let included = bank["IncludedEvents"].as_array().unwrap();
        assert_eq!(included.iter().map(|e| e["Name"].as_str().unwrap()).collect::<Vec<_>>(), names);
        assert_eq!(included[1]["DurationType"], "Infinite");
        assert_eq!(included[2]["DurationType"], "OneShot");
        assert!(included[0].get("MaxAttenuation").is_none(), "music is 2D");
        let loop_event = &events[1];
        let stop = loop_event.stop.as_ref().unwrap();
        assert_eq!(encode::guid_string_to_bytes(included[1]["GUID"].as_str().unwrap()).unwrap(), loop_event.event_guid);
        assert_eq!(encode::guid_string_to_bytes(included[2]["GUID"].as_str().unwrap()).unwrap(), stop.event_guid);
        assert_eq!(bank["ReferencedStreamedFiles"].as_array().unwrap().len(), 2);
    }
}
