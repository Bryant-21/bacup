//! Player dragon shouts for B21_NorthernFables: every converted shout, its word spells and recoveries, and the
//! Dragonborn's VoicePowers lines. `shout01a`/`shout02`/`shout03` release one, two or three words; `shout01b` is the
//! inhale played before a second or third word.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::super::creature_casting::{field, form_key, named, number, shout_timing_setting, shout_words};
use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::record::{FieldValue, Record};
use crate::run::ConversionRun;
use crate::source_read::{iter_form_keys_of_sig, read_record_relayout_by_form_key};
use conv_legacy_model::sym::StringInterner;
use crate::game::Game;

const GET_EQUIPPED_SHOUT: u16 = 579;
const VOICE_TYPES: [(Gender, &str); 2] = [(Gender::Male, "maleeventoned"), (Gender::Female, "femaleeventoned")];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Gender {
    Male,
    Female,
}

/// Which line a VoicePowers topic is: `Some(ordinal)` releases that word, `None` is the inhale.
fn topic_line(topic: &str) -> Option<Option<usize>> {
    match topic {
        "shout01a" => Some(Some(0)),
        "shout01b" => Some(None),
        "shout02" => Some(Some(1)),
        "shout03" => Some(Some(2)),
        _ => None,
    }
}

/// `voicepowers_<topic>_<INFO form id>_1.fuz` -> (topic line, INFO local id).
fn parse_voice_file(name: &str) -> Option<(Option<usize>, u32)> {
    let stem = name.to_ascii_lowercase();
    let stem = stem.strip_prefix("voicepowers_")?.strip_suffix("_1.fuz")?;
    let (topic, id) = stem.rsplit_once('_')?;
    if id.len() != 8 {
        return None;
    }
    Some((topic_line(topic)?, u32::from_str_radix(id, 16).ok()? & 0x00FF_FFFF))
}

/// The xWMA audio inside a FUZ: "FUZE", version, lip size, lip data, then the RIFF payload.
pub(crate) fn fuz_audio(bytes: &[u8]) -> Result<&[u8], ConversionError> {
    if bytes.len() < 12 || &bytes[..4] != b"FUZE" {
        return Err(ConversionError::InvalidData("not a FUZ file".into()));
    }
    let lip = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let audio = bytes.get(12 + lip..).ok_or(ConversionError::InvalidData("truncated FUZ file".into()))?;
    if !audio.starts_with(b"RIFF") {
        return Err(ConversionError::InvalidData("FUZ audio is not RIFF".into()));
    }
    Ok(audio)
}

#[derive(Default, Serialize)]
struct Voice {
    male: Option<String>,
    female: Option<String>,
}

impl Voice {
    fn set(&mut self, gender: Gender, path: String) {
        match gender {
            Gender::Male => self.male = Some(path),
            Gender::Female => self.female = Some(path),
        }
    }
}

#[derive(Serialize)]
struct Word {
    ordinal: usize,
    spell: String,
    source_spell: String,
    recovery: f32,
    voice: Voice,
}

#[derive(Serialize)]
struct Shout {
    shout: String,
    source_shout: String,
    name: String,
    charge_voice: Voice,
    words: Vec<Word>,
}

#[derive(Serialize)]
struct Settings {
    shout_time_1: f32,
    shout_time_2: f32,
}

#[derive(Serialize)]
pub(crate) struct ShoutRuntimeOutput {
    version: u32,
    source_game: &'static str,
    settings: Settings,
    shouts: Vec<Shout>,
    #[serde(skip)]
    plugin: String,
    #[serde(skip)]
    audio: BTreeMap<String, PathBuf>,
}

impl ShoutRuntimeOutput {
    pub(crate) fn write(&self, mod_path: &Path) -> Result<u32, ConversionError> {
        let directory = mod_path.join(crate::game::NORTHERN_FABLES_RUNTIME_DIR).join("Shouts");
        std::fs::create_dir_all(&directory).map_err(ConversionError::external)?;
        let bytes = serde_json::to_vec_pretty(self).map_err(ConversionError::external)?;
        std::fs::write(directory.join(format!("{}.json", self.plugin)), bytes).map_err(ConversionError::external)?;
        for (relative, source) in &self.audio {
            let fuz = source_vfs::read(source).map_err(|error| ConversionError::context(format!("{}: {error}", source.display()), error))?;
            let audio = fuz_audio(&fuz).map_err(|error| ConversionError::context(format!("{}: {error}", source.display()), error))?;
            let target = mod_path.join("data").join(relative.replace('\\', "/"));
            std::fs::create_dir_all(target.parent().unwrap()).map_err(ConversionError::external)?;
            std::fs::write(target, audio).map_err(ConversionError::external)?;
        }
        Ok(1 + self.audio.len() as u32)
    }
}

fn runtime_key(key: FormKey, interner: &StringInterner) -> String {
    format!("{:06X}:{}", key.local, interner.resolve(key.plugin).unwrap())
}

fn text(record: &Record, sig: &[u8; 4], interner: &StringInterner) -> Option<String> {
    match field(record, sig)? {
        FieldValue::String(value) => interner.resolve(*value).map(str::to_owned),
        _ => None,
    }
}

/// Shouts an INFO is spoken for: its GetEquippedShout conditions (OR'd for shared lines).
fn info_shouts(record: &Record, shouts: &[FormKey], interner: &StringInterner) -> Vec<FormKey> {
    let mut found = Vec::new();
    for condition in record.fields.iter().filter(|field| field.sig.0 == *b"CTDA") {
        match &condition.value {
            FieldValue::Bytes(bytes) if bytes.len() >= 16 => {
                if u16::from_le_bytes([bytes[8], bytes[9]]) != GET_EQUIPPED_SHOUT {
                    continue;
                }
                // shortcut: raw rows match by local id, not master index; fine while Skyrim, Dawnguard
                // and Dragonborn shout ids stay distinct, resolve masters if a plugin collides.
                let local = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) & 0x00FF_FFFF;
                found.extend(shouts.iter().filter(|shout| shout.local == local));
            }
            value => {
                let function = named(value, "function", interner).and_then(number);
                if function == Some(GET_EQUIPPED_SHOUT as f32) {
                    found.extend(named(value, "parameter_1", interner).and_then(form_key));
                }
            }
        }
    }
    found
}

pub(crate) fn prepare_shout_runtime_output(
    run: &ConversionRun,
    source_root: &Path,
) -> Result<Option<ShoutRuntimeOutput>, ConversionError> {
    if run.source != Game::SkyrimSe || run.target != Game::Fo4 {
        return Ok(None);
    }
    let mapper = run.mapper_state.as_ref().ok_or(ConversionError::InvalidData("Source shout mapper is unavailable".into()))?;
    let interner = &run.interner;
    let output_plugin = interner.intern(&run.config.output_plugin_name);
    let read_source = |key: &FormKey| {
        read_record_relayout_by_form_key(run.source_handle_id, key, &run.schema_source, interner, None).map_err(ConversionError::external)
    };
    let keys = |sig: &[u8; 4]| {
        iter_form_keys_of_sig(run.source_handle_id, SigCode(*sig), interner).map_err(ConversionError::external)
    };
    let target_of = |key: &FormKey| {
        mapper.source_to_target.get(key).copied().filter(|target| target.plugin == output_plugin)
    };

    let mut converted = Vec::new();
    for source_key in keys(b"SHOU")? {
        let Some(target) = target_of(&source_key) else { continue };
        let record = read_source(&source_key)?;
        // Test and unfinished shouts lack usable words; they stay out of the catalog.
        let Ok(words) = shout_words(&record, interner) else { continue };
        let Some(spells) = words.iter().map(|word| target_of(&word.spell)).collect::<Option<Vec<_>>>() else {
            continue;
        };
        converted.push((source_key, target, record, words, spells));
    }
    if converted.is_empty() {
        return Ok(None);
    }

    let mut gmsts = Vec::new();
    for key in keys(b"GMST")? {
        let record = read_source(&key)?;
        if text(&record, b"EDID", interner).is_some_and(|name| name.eq_ignore_ascii_case("fShoutTime1") || name.eq_ignore_ascii_case("fShoutTime2")) {
            gmsts.push(record);
        }
    }
    let gmst_map: HashMap<FormKey, &Record> = gmsts.iter().map(|record| (record.form_key, record)).collect();
    let settings = Settings {
        shout_time_1: shout_timing_setting(&gmst_map, "fShoutTime1", interner)?.seconds,
        shout_time_2: shout_timing_setting(&gmst_map, "fShoutTime2", interner)?.seconds,
    };

    let mut files: HashMap<(String, u32), Vec<(Gender, Option<usize>, PathBuf, String)>> = HashMap::new();
    let voice_root = source_root.join("sound/voice");
    for plugin_dir in source_vfs::read_dir(&voice_root).into_iter().flatten() {
        let plugin = plugin_dir.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        for (gender, voice_type) in VOICE_TYPES {
            let directory = plugin_dir.join(voice_type);
            for entry in source_vfs::read_dir(&directory).into_iter().flatten() {
                let name = entry.file_name().unwrap_or_default().to_string_lossy().into_owned();
                if let Some((line, local)) = parse_voice_file(&name) {
                    let stem = name[..name.len() - 4].to_ascii_lowercase();
                    let relative = format!(
                        "Sound\\Voice\\B21_NorthernFables\\{}\\{plugin}\\{voice_type}\\{stem}.xwm",
                        run.config.output_plugin_name
                    );
                    files.entry((plugin.clone(), local)).or_default().push((gender, line, entry, relative));
                }
            }
        }
    }
    let mut lines: HashMap<(FormKey, Option<usize>), Vec<(Gender, PathBuf, String)>> = HashMap::new();
    if !files.is_empty() {
        let shout_keys: Vec<FormKey> = converted.iter().map(|(source_key, ..)| *source_key).collect();
        for info in keys(b"INFO")? {
            let plugin = interner.resolve(info.plugin).unwrap_or_default().to_ascii_lowercase();
            let Some(found) = files.get(&(plugin, info.local)) else { continue };
            for shout in info_shouts(&read_source(&info)?, &shout_keys, interner) {
                for (gender, line, source, relative) in found {
                    lines.entry((shout, *line)).or_default().push((*gender, source.clone(), relative.clone()));
                }
            }
        }
    }

    let mut audio = BTreeMap::new();
    let mut voice = |shout: FormKey, line: Option<usize>| {
        let mut result = Voice::default();
        for (gender, source, relative) in lines.get(&(shout, line)).into_iter().flatten() {
            audio.insert(relative.clone(), source.clone());
            result.set(*gender, relative.clone());
        }
        result
    };
    let mut shouts = Vec::new();
    for (source_key, target, record, words, spells) in converted {
        shouts.push(Shout {
            shout: runtime_key(target, interner),
            source_shout: source_key.format(interner),
            name: text(&record, b"FULL", interner)
                .or_else(|| text(&record, b"EDID", interner))
                .unwrap_or_default(),
            charge_voice: voice(source_key, None),
            words: words
                .iter()
                .zip(spells)
                .map(|(word, spell)| Word {
                    ordinal: word.ordinal,
                    spell: runtime_key(spell, interner),
                    source_spell: word.spell.format(interner),
                    recovery: word.recovery,
                    voice: voice(source_key, Some(word.ordinal)),
                })
                .collect(),
        });
    }
    Ok(Some(ShoutRuntimeOutput {
        version: 1,
        source_game: "skyrimse",
        settings,
        shouts,
        plugin: run.config.output_plugin_name.clone(),
        audio,
    }))
}

