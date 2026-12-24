//! Player dragon shouts for B21_NorthernFables: every converted player shout, its word spells and recoveries, and the
//! Dragonborn's VoicePowers lines. `shout01a`/`shout02`/`shout03` release one, two or three words; `shout01b` is the
//! inhale played before a second or third word.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::creature_casting::SourceShoutWord;
use super::raw::{self, RawRecord, f32_at, u32_at};
use conv_legacy_model::ids::FormKey;
use crate::run::ConversionRun;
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
    /// The converted word of power (WOOP) the word walls, quests and Fusion:Skyrim's word book name.
    word: Option<String>,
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
    /// The inhale before a second or third word.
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
    /// Source FUZ -> Data-relative xWMA path.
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

/// Shouts an INFO is spoken for: its GetEquippedShout conditions (OR'd for shared lines).
fn info_shouts(record: &RawRecord, shouts: &[FormKey]) -> Vec<FormKey> {
    let mut found = Vec::new();
    for condition in record.all(b"CTDA").filter(|data| data.len() >= 16) {
        if u16::from_le_bytes([condition[8], condition[9]]) != GET_EQUIPPED_SHOUT {
            continue;
        }
        // shortcut: raw rows match by local id, not master index; fine while Skyrim, Dawnguard
        // and Dragonborn shout ids stay distinct, resolve masters if a plugin collides.
        let local = u32_at(condition, 12).unwrap() & 0x00FF_FFFF;
        found.extend(shouts.iter().filter(|shout| shout.local == local));
    }
    found
}

/// Skyrim SHOU `SNAM` (one per word): word, spell, recovery time.
fn shout_words(record: &RawRecord, interner: &StringInterner) -> Result<Vec<SourceShoutWord>, ConversionError> {
    let mut words = Vec::new();
    let mut ordinal = 0;
    for data in record.all(b"SNAM") {
        let word = (data.len() == 12).then_some(data);
        let spell = word.and_then(|data| record.form_at(data, 4));
        let word_present = word.and_then(|data| record.form_at(data, 0)).is_some_and(|key| key.local != 0);
        let recovery = word.and_then(|data| f32_at(data, 8)).unwrap_or(0.0);
        if !recovery.is_finite() || recovery < 0.0 {
            return Err(ConversionError::InvalidData(format!("{} word {ordinal} has invalid recovery", record.key.format(interner))));
        }
        if let Some(spell) = spell.filter(|key| key.local != 0) {
            words.push(SourceShoutWord { spell, ordinal, word_present, recovery });
        }
        ordinal += 1;
    }
    if words.is_empty() || ordinal > 3 || (!words.iter().any(|word| word.word_present) && words[0].ordinal != 0) {
        return Err(ConversionError::InvalidData(format!("{} has {} usable shout words", record.key.format(interner), words.len())));
    }
    Ok(words)
}

/// The words of a shout the player can learn: every slot names a word of power with a translation and the shout has a
/// description. Dragon, draugr and Greybeard copies use untranslated words; test shouts have no description.
fn learnable_words(record: &RawRecord, word_record: impl Fn(FormKey) -> Option<RawRecord>) -> Option<Vec<FormKey>> {
    // An lstring id or a zstring: either way a missing text is all zero bytes.
    let has_text = |record: &RawRecord, sig: &[u8; 4]| record.first(sig).is_some_and(|text| text.iter().any(|byte| *byte != 0));
    if !has_text(record, b"DESC") {
        return None;
    }
    let words = record
        .all(b"SNAM")
        .map(|data| {
            let word = record.form_at(data, 0)?;
            has_text(&word_record(word)?, b"TNAM").then_some(word)
        })
        .collect::<Option<Vec<_>>>()?;
    (!words.is_empty()).then_some(words)
}

/// Player shouts among the learnable ones: a word wall or quest script must teach one of its words (`taught`). A shout
/// also owns words no other learnable shout uses; where several share them, the one the Dragonborn has voice lines
/// for owns them, since the flattened source does not say which plugin came first.
fn player_shouts(learnable: &[(FormKey, Vec<FormKey>)], voiced: &HashSet<FormKey>, taught: &HashSet<FormKey>) -> HashSet<FormKey> {
    let learnable: Vec<_> = learnable.iter().filter(|(_, words)| words.iter().any(|word| taught.contains(word))).collect();
    let mut uses: HashMap<FormKey, usize> = HashMap::new();
    for word in learnable.iter().flat_map(|(_, words)| words.iter().collect::<HashSet<_>>()) {
        *uses.entry(*word).or_default() += 1;
    }
    learnable
        .iter()
        .filter(|(shout, words)| voiced.contains(shout) || words.iter().all(|word| uses[word] == 1))
        .map(|(shout, _)| *shout)
        .collect()
}

/// The one winning source GMST `name` (exact EditorID), as seconds.
fn shout_time(gmsts: &[RawRecord], name: &str) -> Result<f32, ConversionError> {
    let matches = gmsts.iter().filter(|record| record.eid().as_deref() == Some(name)).collect::<Vec<_>>();
    let [record] = matches.as_slice() else {
        return Err(ConversionError::Missing(format!("missing unique winning source GMST {name}")));
    };
    record
        .first(b"DATA")
        .filter(|data| data.len() == 4)
        .and_then(|data| f32_at(data, 0))
        .filter(|value| value.is_finite() && *value >= 0.0)
        .ok_or_else(|| ConversionError::InvalidData(format!("source GMST {name} has invalid duration")))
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
    let target_of = |key: &FormKey| {
        mapper.source_to_target.get(key).copied().filter(|target| target.plugin == output_plugin)
    };
    raw::read(run, |reader| {
        let mut converted = Vec::new();
        let mut learnable = Vec::new();
        for source_key in reader.source_keys(*b"SHOU") {
            let Some(target) = target_of(&source_key) else { continue };
            let record = reader.source(source_key)?;
            let Some(word_keys) = learnable_words(&record, |word| reader.source(word).ok()) else { continue };
            // Test and unfinished shouts lack usable words; they stay out of the catalog.
            let Ok(words) = shout_words(&record, interner) else { continue };
            let Some(spells) = words.iter().map(|word| target_of(&word.spell)).collect::<Option<Vec<_>>>() else {
                continue;
            };
            learnable.push((source_key, word_keys.clone()));
            converted.push((source_key, target, record, words, spells, word_keys));
        }
        if converted.is_empty() {
            return Ok(None);
        }

        let mut gmsts = Vec::new();
        for key in reader.source_keys(*b"GMST") {
            let record = reader.source(key)?;
            if record.eid().is_some_and(|name| name.eq_ignore_ascii_case("fShoutTime1") || name.eq_ignore_ascii_case("fShoutTime2")) {
                gmsts.push(record);
            }
        }
        let settings = Settings {
            shout_time_1: shout_time(&gmsts, "fShoutTime1")?,
            shout_time_2: shout_time(&gmsts, "fShoutTime2")?,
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
            for info in reader.source_keys(*b"INFO") {
                let plugin = interner.resolve(info.plugin).unwrap_or_default().to_ascii_lowercase();
                let Some(found) = files.get(&(plugin, info.local)) else { continue };
                for shout in info_shouts(&reader.source(info)?, &shout_keys) {
                    for (gender, line, source, relative) in found {
                        lines.entry((shout, *line)).or_default().push((*gender, source.clone(), relative.clone()));
                    }
                }
            }
        }
        let voiced: HashSet<FormKey> = lines.keys().map(|(shout, _)| *shout).collect();
        // Who teaches words: word wall triggers (placed REFRs), quest and dialogue fragments, scene and package scripts.
        let words: Vec<FormKey> = learnable.iter().flat_map(|(_, words)| words.iter().copied()).collect::<HashSet<_>>().into_iter().collect();
        let taught = reader.source_referenced(&words, &["QUST", "REFR", "ACHR", "ACTI", "INFO", "SCEN", "PACK"]);
        let players = player_shouts(&learnable, &voiced, &taught);
        converted.retain(|(source_key, ..)| players.contains(source_key));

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
        for (source_key, target, record, words, spells, word_keys) in converted {
            shouts.push(Shout {
                shout: runtime_key(target, interner),
                source_shout: source_key.format(interner),
                name: record.full.clone().or_else(|| record.eid()).unwrap_or_default(),
                charge_voice: voice(source_key, None),
                words: words
                    .iter()
                    .zip(spells)
                    .map(|(word, spell)| Word {
                        ordinal: word.ordinal,
                        word: word_keys.get(word.ordinal).and_then(target_of).map(|key| runtime_key(key, interner)),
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_shout_words_conditions_and_timing() {
        let interner = StringInterner::new();
        let files = [interner.intern("Skyrim.esm")];
        let key = |local| FormKey { local, plugin: files[0] };
        let word = |word: u32, spell: u32, recovery: f32| {
            [word.to_le_bytes(), spell.to_le_bytes(), recovery.to_le_bytes()].concat()
        };
        let shout = RawRecord::new(
            b"SHOU",
            key(0x13E07),
            vec![(b"SNAM", word(0x602A3, 0x13E08, 20.0)), (b"SNAM", word(0x602A4, 0, 0.0)), (b"SNAM", word(0, 0x13E0A, 45.0))],
            &files,
        );
        let words = shout_words(&shout, &interner).unwrap();
        assert_eq!(words.iter().map(|w| (w.spell, w.ordinal, w.word_present, w.recovery)).collect::<Vec<_>>(), [
            (key(0x13E08), 0, true, 20.0),
            (key(0x13E0A), 2, false, 45.0),
        ]);
        let mut ctda = vec![0; 32];
        ctda[8..10].copy_from_slice(&GET_EQUIPPED_SHOUT.to_le_bytes());
        ctda[12..16].copy_from_slice(&0x13E07u32.to_le_bytes());
        let info = RawRecord::new(b"INFO", key(0x13E03), vec![(b"CTDA", ctda)], &files);
        assert_eq!(info_shouts(&info, &[key(0x13E07), key(0x13E09)]), [key(0x13E07)]);
        let gmst = |local, name: &str, value: f32| {
            RawRecord::new(b"GMST", key(local), vec![(b"EDID", format!("{name}\0").into_bytes()), (b"DATA", value.to_le_bytes().to_vec())], &files)
        };
        let gmsts = [gmst(1, "fShoutTime1", 0.5), gmst(2, "fShoutTime2", -1.0)];
        assert_eq!((shout_time(&gmsts, "fShoutTime1")).unwrap(), 0.5);
        assert!(shout_time(&gmsts, "fShoutTime2").is_err());
        assert!(shout_time(&gmsts, "fshouttime1").is_err());
    }

    #[test]
    fn only_shouts_with_their_own_translated_words_are_the_players() {
        let interner = StringInterner::new();
        let files = [interner.intern("Skyrim.esm")];
        let key = |local| FormKey { local, plugin: files[0] };
        let word = |local: u32, translation: u32| RawRecord::new(b"WOOP", key(local), vec![(b"TNAM", translation.to_le_bytes().to_vec())], &files);
        let words = [word(0x13E22, 0x123F2), word(0x13E23, 0x123F3), word(0x252C3, 0)];
        let lookup = |key: FormKey| words.iter().find(|word| word.key == key).cloned();
        let shout = |local, desc: Option<u32>, slots: &[u32]| {
            let mut subs: Vec<(&[u8; 4], Vec<u8>)> = desc.map(|id| (b"DESC", id.to_le_bytes().to_vec())).into_iter().collect();
            subs.extend(slots.iter().map(|word| (b"SNAM", [word.to_le_bytes(), 0x13E09u32.to_le_bytes(), 15f32.to_le_bytes()].concat())));
            RawRecord::new(b"SHOU", key(local), subs, &files)
        };
        assert_eq!(learnable_words(&shout(0x13E07, Some(0x3AF), &[0x13E22, 0x13E23]), lookup), Some(vec![key(0x13E22), key(0x13E23)]));
        // Dragon copies, test shouts and a missing word have no learnable words.
        assert_eq!(learnable_words(&shout(0x16CF0, Some(0x3AF), &[0x13E22, 0x252C3]), lookup), None);
        assert_eq!(learnable_words(&shout(0x2F2DF, Some(0), &[0x13E22]), lookup), None);
        assert_eq!(learnable_words(&shout(0x2F2DF, None, &[0x13E22]), lookup), None);
        assert_eq!(learnable_words(&shout(0x13E08, Some(0x3AF), &[0x13E22, 0]), lookup), None);

        // Shouts sharing words: the voiced one owns them.
        let learnable = [(key(1), vec![key(10), key(11)]), (key(2), vec![key(10), key(11)]), (key(3), vec![key(12), key(12)])];
        let taught = HashSet::from([key(10), key(12)]);
        assert_eq!(player_shouts(&learnable, &HashSet::from([key(1)]), &taught), HashSet::from([key(1), key(3)]));
        assert_eq!(player_shouts(&learnable, &HashSet::new(), &taught), HashSet::from([key(3)]));
        // Words of its own that no script teaches.
        let summon = [(key(4), vec![key(13), key(14), key(15)])];
        assert_eq!(player_shouts(&summon, &HashSet::new(), &taught), HashSet::new());
    }

    #[test]
    fn voice_file_names_name_their_line_and_info() {
        assert_eq!(parse_voice_file("voicepowers_shout01a_00013e03_1.fuz"), Some((Some(0), 0x013E03)));
        assert_eq!(parse_voice_file("VoicePowers_Shout01b_02013E04_1.fuz"), Some((None, 0x013E04)));
        assert_eq!(parse_voice_file("voicepowers_shout03_00013e02_1.fuz"), Some((Some(2), 0x013E02)));
        assert_eq!(parse_voice_file("voicepowers_throwvoiceline_00013e02_1.fuz"), None);
        assert_eq!(parse_voice_file("voicepowers_shout02_00013e05_2.fuz"), None);
    }

    #[test]
    fn fuz_audio_skips_the_lip_block() {
        let mut fuz = b"FUZE".to_vec();
        fuz.extend(1u32.to_le_bytes());
        fuz.extend(3u32.to_le_bytes());
        fuz.extend(b"lipRIFFxwma");
        assert_eq!(fuz_audio(&fuz).unwrap(), b"RIFFxwma");
        assert!(fuz_audio(b"RIFF").is_err());
        fuz.truncate(16);
        assert!(fuz_audio(&fuz).is_err());
    }
}
