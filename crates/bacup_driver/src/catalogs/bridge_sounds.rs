//! Sounds of graphless Animation Bridge creatures. FO4 plays creature sounds from behaviour-graph `SoundPlay` events and
//! race sound data, which a bridged actor has neither of, so the bridge plays catalog slots and `Sound: <EditorID>` clip
//! keys itself.
//!
//! Source data (raw subrecords of the source plugin):
//! - slots from the NPC/CREA sound template chain (`CSCR` → `CSDT`/`CSDI`), FNV/FO3 and Skyrim alike;
//! - Skyrim footsteps from the skin's ARMA footstep set (`FSTS` → `FSTP` tag → `IPDS` first impact → `IPCT SNAM`),
//!   slot = tag without `Foot` (`FootFront` → `Front`);
//! - Skyrim `Cast` from the NPC's and race's shouts' spell effects' `Release` sound.
//!
//! Each source sound resolves to the converted SNDR with the same EditorID; a Skyrim clip key naming a SOUN resolves to
//! the converted SOUN's `SDSC` SNDR (`animation_bridge::sndr_keys`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::source::{Plugin, Result};

pub type Subrecords = Vec<(String, Vec<u8>)>;

/// FNV/FO3 legacy folder SNDR namespace, as written by the SOUN rule (`data\Sound\B21Legacy\<game>\<folder>\NN.wav`).
pub const LEGACY_ROOT: &str = "data\\Sound\\B21Legacy\\";
/// Skyrim SNDR namespace, as written by `conv_rules_skyrim` (`data\Sound\B21Skyrim\<Skyrim sound path>`).
pub const SKYRIM_ROOT: &str = "data\\Sound\\B21Skyrim\\";

/// The `CSDT` enum (FNV, FO3 and Skyrim share it) in the catalog's `Enum:` spelling; Jump and PlayRandom/Loop have no slot.
const CSDT_SLOTS: [&str; 20] = [
    "Left", "Right", "BackLeft", "BackRight", "Idle", "Aware", "Attack", "Hit", "Death", "Weapon", "MovementLoop",
    "ConsciousLoop", "Auxiliary1", "Auxiliary2", "Auxiliary3", "Auxiliary4", "Auxiliary5", "Auxiliary6", "Auxiliary7",
    "Auxiliary8",
];
const FOOT_SLOTS: [&str; 6] = ["Left", "Right", "BackLeft", "BackRight", "Front", "Back"];
const MGEF_RELEASE: u32 = 3;
const SOUN_LOOP: u32 = 0x10;
const SNDR_LOOP: u8 = 8;

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

pub(super) fn first<'a>(subs: &'a Subrecords, sig: &str) -> Option<&'a [u8]> {
    subs.iter().find(|(name, _)| name == sig).map(|(_, data)| data.as_slice())
}

fn refs(subs: &Subrecords, sig: &str) -> Vec<u32> {
    subs.iter().filter(|(name, _)| name == sig).filter_map(|(_, data)| u32_at(data, 0)).filter(|id| *id != 0).collect()
}

pub(super) fn zstring(data: &[u8]) -> String {
    String::from_utf8_lossy(data.split(|b| *b == 0).next().unwrap_or_default()).into_owned()
}

pub fn editor_id(subs: &Subrecords) -> Option<String> {
    first(subs, "EDID").map(zstring).filter(|eid| !eid.is_empty())
}

/// Slot -> source sound ids from the sound template chain (a `CSCR` template replaces the record's own sounds).
pub fn template_slots(get: &dyn Fn(u32) -> Option<Subrecords>, npc: u32) -> BTreeMap<String, Vec<u32>> {
    let mut record = get(npc);
    let mut seen = vec![npc];
    while let Some(template) = record.as_ref().and_then(|subs| refs(subs, "CSCR").first().copied()) {
        if seen.contains(&template) {
            break;
        }
        seen.push(template);
        record = get(template);
    }
    let mut slots = BTreeMap::<String, Vec<u32>>::new();
    let mut current = None;
    for (sig, data) in record.unwrap_or_default() {
        match sig.as_str() {
            "CSDT" => current = u32_at(&data, 0).and_then(|kind| CSDT_SLOTS.get(kind as usize)),
            "CSDI" => {
                if let (Some(slot), Some(sound)) = (current, u32_at(&data, 0).filter(|id| *id != 0)) {
                    slots.entry(slot.to_string()).or_default().push(sound);
                }
            }
            _ => {}
        }
    }
    slots
}

/// Skyrim: footstep tag slots from the NPC's skin (else its race's) ARMA footstep sets; the first impact of each tag.
pub fn skyrim_footsteps(get: &dyn Fn(u32) -> Option<Subrecords>, npc: u32) -> BTreeMap<String, Vec<u32>> {
    let mut slots = BTreeMap::<String, Vec<u32>>::new();
    let Some(npc) = get(npc) else { return slots };
    let race_id = refs(&npc, "RNAM").first().copied();
    let race = race_id.and_then(&get);
    let skins = Some(refs(&npc, "WNAM")).filter(|s| !s.is_empty()).or_else(|| race.as_ref().map(|race| refs(race, "WNAM")));
    // A skin lists ARMAs for several races (SkinHare's first is NakedCowAA); the engine wears only the one serving the actor's race.
    let serves_race = |arma: &Subrecords| race_id.is_none_or(|race| refs(arma, "RNAM").contains(&race) || refs(arma, "MODL").contains(&race));
    for skin in skins.unwrap_or_default().into_iter().filter_map(&get) {
        for arma in refs(&skin, "MODL").into_iter().filter_map(&get).filter(serves_race) {
            for set in refs(&arma, "SNDD").into_iter().filter_map(&get) {
                let footsteps = first(&set, "DATA").unwrap_or_default().chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
                for footstep in footsteps.filter_map(&get) {
                    let tag = first(&footstep, "ANAM").map(zstring).unwrap_or_default();
                    let slot = tag.strip_prefix("Foot").unwrap_or(&tag).to_string();
                    let impact = refs(&footstep, "DATA").first().and_then(|ipds| get(*ipds)).and_then(|ipds| first(&ipds, "PNAM").and_then(|p| u32_at(p, 4)));
                    let sound = impact.and_then(&get).and_then(|ipct| refs(&ipct, "SNAM").first().copied());
                    if let Some(sound) = sound.filter(|_| FOOT_SLOTS.contains(&slot.as_str())) {
                        slots.entry(slot).or_insert_with(|| vec![sound]);
                    }
                }
            }
        }
    }
    slots
}

/// Skyrim: the `Release` sounds of the NPC's and its race's shouts' spell effects (played on `CastFire:Voice`).
pub fn skyrim_cast(get: &dyn Fn(u32) -> Option<Subrecords>, npc: u32) -> Vec<u32> {
    let Some(npc) = get(npc) else { return Vec::new() };
    let race = refs(&npc, "RNAM").first().and_then(|race| get(*race));
    let mut out = Vec::new();
    for shout in refs(&npc, "SPLO").into_iter().chain(race.map(|race| refs(&race, "SPLO")).unwrap_or_default()).filter_map(&get) {
        let spells = shout.iter().filter(|(sig, data)| sig == "SNAM" && data.len() == 12).filter_map(|(_, data)| u32_at(data, 4));
        for effect in spells.filter_map(&get).flat_map(|spell| refs(&spell, "EFID")).filter_map(&get) {
            for pair in first(&effect, "SNDD").unwrap_or_default().chunks_exact(8) {
                let sound = u32_at(pair, 4).unwrap();
                if u32_at(pair, 0) == Some(MGEF_RELEASE) && sound != 0 && !out.contains(&sound) {
                    out.push(sound);
                }
            }
        }
    }
    out
}

/// A Skyrim SOUN plays its SNDR (`SDSC`); a looping SOUN/SNDR is left out (the bridge plays one-shots).
pub fn playable_sound(get: &dyn Fn(u32) -> Option<Subrecords>, sound: u32) -> Option<Subrecords> {
    let subs = get(sound)?;
    if let Some(descriptor) = refs(&subs, "SDSC").first() {
        return playable_sound(get, *descriptor);
    }
    let soun_loop = ["SNDD", "SNDX"].iter().filter_map(|sig| first(&subs, sig)).find_map(|d| u32_at(d, 4)).is_some_and(|flags| flags & SOUN_LOOP != 0);
    let sndr_loop = first(&subs, "LNAM").and_then(|l| l.get(1)).is_some_and(|looping| *looping == SNDR_LOOP);
    (!soun_loop && !sndr_loop).then_some(subs)
}

/// Every slot of one source creature: template slots, then (Skyrim) footsteps and cast where the template has none.
pub fn creature_slots(get: &dyn Fn(u32) -> Option<Subrecords>, npc: u32, skyrim: bool) -> BTreeMap<String, Vec<String>> {
    let mut slots = template_slots(get, npc);
    if skyrim {
        for (slot, sounds) in skyrim_footsteps(get, npc) {
            slots.entry(slot).or_insert(sounds);
        }
        slots.entry("Cast".into()).or_insert_with(|| skyrim_cast(get, npc));
    }
    slots
        .into_iter()
        .filter(|(slot, _)| !slot.ends_with("Loop"))
        .map(|(slot, sounds)| (slot, sounds.into_iter().filter_map(|s| playable_sound(get, s)).filter_map(|s| editor_id(&s)).collect::<Vec<_>>()))
        .filter(|(_, eids)| !eids.is_empty())
        .collect()
}

/// `get` in `plugin`'s load order: its own records and those of its masters found in `plugins` (a DLC creature's sound
/// template or skin often lives in the base game).
/// shortcut: ids read from a master's record are taken in `plugin`'s master list, right while each master's own masters
/// lead that list (every Bethesda DLC); map them through the master's list if a mod plugin ever needs it.
pub fn load_order_records<'a>(plugin: &'a Plugin, plugins: &'a [Plugin]) -> Result<impl Fn(u32) -> Option<Subrecords> + 'a> {
    let mut files = Vec::new();
    for master in plugin.masters()? {
        files.push(match plugins.iter().find(|p| p.file_name.eq_ignore_ascii_case(&master)) {
            Some(found) => Some((found, found.masters()?.len() as u32)),
            None => None,
        });
    }
    files.push(Some((plugin, files.len() as u32)));
    Ok(move |raw: u32| {
        let (file, own) = files.get((raw >> 24) as usize).copied().flatten()?;
        file.subrecords((own << 24) | (raw & 0xFF_FFFF)).ok().filter(|subs| !subs.is_empty())
    })
}

/// Source files for one namespaced sound path, `<root>/<alias>/Sound/<relative>` or `<root>/Sound/<relative>` (and the
/// root's parent, the merged-run layout `find_source_folder` accepts).
fn source_path(roots: &[PathBuf], aliases: &[&str], relative: &str) -> Option<PathBuf> {
    roots
        .iter()
        .flat_map(|root| [Some(root.as_path()), root.parent()])
        .flatten()
        .flat_map(|root| aliases.iter().map(move |alias| root.join(alias)).chain([root.to_path_buf()]))
        .map(|root| relative.split(['\\', '/']).fold(root.join("Sound"), |path, part| path.join(part)))
        .find(|path| source_vfs::exists(&path))
}

fn data_path(output_mod: &Path, anam: &str) -> PathBuf {
    anam.trim_start_matches(['\\', '/']).split(['\\', '/']).skip(1).fold(output_mod.join("data"), |path, part| path.join(part))
}

/// The audio in `dir`, or in its subfolders when it holds none itself (`fst\\wood\\sneak` has only `left` and `right`).
fn folder_audio(dir: &Path) -> Vec<PathBuf> {
    let (dirs, files): (Vec<_>, Vec<_>) = source_vfs::read_dir(dir).unwrap_or_default().into_iter().partition(|path| source_vfs::is_dir(path));
    let audio: Vec<_> = files.into_iter().filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wav") || ext.eq_ignore_ascii_case("ogg"))).collect();
    if audio.is_empty() { dirs.iter().flat_map(|dir| folder_audio(dir)).collect() } else { audio }
}

/// Fills every converted legacy folder SNDR's fixed names from its source folder (`.wav` files, cycled). Returns
/// (folders filled, folders missing).
pub fn stage_legacy_sound_folders(converted: &Plugin, output_mod: &Path, roots: &[PathBuf]) -> Result<(usize, Vec<String>)> {
    let mut folders = BTreeMap::<String, Vec<String>>::new();
    for row in converted.search("*", "SNDR", false)? {
        for (sig, data) in converted.subrecords(row.raw_id)? {
            let anam = zstring(&data);
            if sig == "ANAM" && anam.len() > LEGACY_ROOT.len() && anam[..LEGACY_ROOT.len()].eq_ignore_ascii_case(LEGACY_ROOT) {
                let folder = anam.rsplit_once('\\').map_or("", |(folder, _)| folder).to_string();
                folders.entry(folder).or_default().push(anam);
            }
        }
    }
    let (mut filled, mut missing) = (0, Vec::new());
    for (folder, mut names) in folders {
        names.sort();
        names.dedup();
        let (game, relative) = folder[LEGACY_ROOT.len()..].split_once('\\').unwrap_or(("fnv", ""));
        let aliases: &[&str] = match game {
            "fo3" => &["fo3", "fallout3"],
            "oblivion" => &["oblivion", "oblivionremastered"],
            _ => &["fnv", "falloutnv"],
        };
        let mut files = source_path(roots, aliases, relative).map(|dir| folder_audio(&dir)).unwrap_or_default();
        files.sort();
        if files.is_empty() {
            missing.push(folder);
            continue;
        }
        for (name, file) in names.iter().zip(files.iter().cycle()) {
            let target = data_path(output_mod, name);
            crate::util::named_fs::create_dir_all(target.parent().unwrap())?;
            if file.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wav")) {
                crate::util::named_fs::source::copy(file, &target)?;
            } else {
                // FO4 cannot play Ogg Vorbis; the slot name is .wav, so write PCM.
                crate::assets::legacy_music::decode_to_wav(file, &target).map_err(|e| super::source::CatalogError::Invalid(format!("{}: {e}", file.display())))?;
            }
        }
        filled += 1;
    }
    Ok((filled, missing))
}

/// Copies the files the converted Skyrim SNDRs name under [`SKYRIM_ROOT`], which no other stage does; returns the paths
/// not found.
pub fn stage_skyrim_sounds(converted: &Plugin, output_mod: &Path, roots: &[PathBuf]) -> Result<Vec<String>> {
    let mut missing = Vec::new();
    for sndr in converted.search("*", "SNDR", false)? {
        for (sig, data) in converted.subrecords(sndr.raw_id)? {
            let anam = zstring(&data);
            if sig != "ANAM" || anam.len() <= SKYRIM_ROOT.len() || !anam[..SKYRIM_ROOT.len()].eq_ignore_ascii_case(SKYRIM_ROOT) {
                continue;
            }
            match source_path(roots, &["skyrimse", "skyrim"], &anam[SKYRIM_ROOT.len()..]).filter(|p| source_vfs::is_file(&p)) {
                Some(file) => {
                    let target = data_path(output_mod, &anam);
                    crate::util::named_fs::create_dir_all(target.parent().unwrap())?;
                    crate::util::named_fs::source::copy(file, target)?;
                }
                None => missing.push(anam),
            }
        }
    }
    Ok(missing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn sub(sig: &str, data: &[u8]) -> (String, Vec<u8>) {
        (sig.to_string(), data.to_vec())
    }

    fn id(raw: u32) -> Vec<u8> {
        raw.to_le_bytes().to_vec()
    }

    fn named(eid: &str, mut rest: Subrecords) -> Subrecords {
        rest.insert(0, sub("EDID", format!("{eid}\0").as_bytes()));
        rest
    }

    #[test]
    fn template_chain_maps_csdt_types_to_slots_and_drops_loops() {
        let mut records: HashMap<u32, Subrecords> = HashMap::new();
        records.insert(1, vec![sub("CSCR", &id(2))]);
        records.insert(2, vec![
            sub("CSDT", &id(0)), sub("CSDI", &id(10)), sub("CSDC", &[100]),
            sub("CSDT", &id(8)), sub("CSDI", &id(11)), sub("CSDI", &id(12)),
            sub("CSDT", &id(11)), sub("CSDI", &id(13)),
            sub("CSDT", &id(20)), sub("CSDI", &id(10)),
        ]);
        let mut looped = vec![0u8; 36];
        looped[4] = 0x10;
        records.insert(10, named("NPCDeathclawFootWalkL", vec![sub("SNDD", &[0; 36])]));
        records.insert(11, named("NPCDeathclawDeath", vec![]));
        records.insert(12, named("NPCDeathclawDeathB", vec![]));
        records.insert(13, named("NPCDeathclawConsciousLP", vec![sub("SNDD", &looped)]));
        let get = |raw: u32| records.get(&raw).cloned();
        let slots = creature_slots(&get, 1, false);
        assert_eq!(slots["Left"], ["NPCDeathclawFootWalkL"]);
        assert_eq!(slots["Death"], ["NPCDeathclawDeath", "NPCDeathclawDeathB"]);
        assert!(!slots.contains_key("ConsciousLoop") && slots.len() == 2, "{slots:?}");
    }

    #[test]
    fn skyrim_footsteps_and_shout_release() {
        let mut records: HashMap<u32, Subrecords> = HashMap::new();
        records.insert(1, vec![sub("RNAM", &id(2)), sub("SPLO", &id(30)), sub("CSCR", &id(3))]);
        records.insert(2, vec![sub("WNAM", &id(4))]);
        records.insert(3, vec![sub("CSDT", &id(7)), sub("CSDI", &id(40))]);
        records.insert(4, vec![sub("MODL", &id(10)), sub("MODL", &id(5))]);
        records.insert(10, vec![sub("RNAM", &id(11)), sub("SNDD", &id(12))]);
        records.insert(12, vec![sub("DATA", &id(13))]);
        records.insert(13, vec![sub("DATA", &id(14)), sub("ANAM", b"FootFront\0")]);
        records.insert(14, vec![sub("PNAM", &[id(99), id(15)].concat())]);
        records.insert(15, vec![sub("SNAM", &id(44))]);
        records.insert(44, named("NPCCowFootFrontSD", vec![sub("LNAM", &[1, 0, 0, 0])]));
        records.insert(5, vec![sub("RNAM", &id(2)), sub("SNDD", &id(6))]);
        records.insert(6, vec![sub("XCNT", &[0; 20]), sub("DATA", &[id(7), id(8), id(7)].concat())]);
        records.insert(7, vec![sub("DATA", &id(9)), sub("ANAM", b"FootFront\0")]);
        records.insert(8, vec![sub("DATA", &id(9)), sub("ANAM", b"FootSwim\0")]);
        records.insert(9, vec![sub("PNAM", &[id(99), id(20)].concat()), sub("PNAM", &[id(98), id(21)].concat())]);
        records.insert(20, vec![sub("SNAM", &id(41))]);
        records.insert(30, vec![sub("SNAM", &[id(50), id(31), id(0)].concat())]);
        records.insert(31, vec![sub("EFID", &id(32))]);
        records.insert(32, vec![sub("SNDD", &[id(4), id(42), id(3), id(43)].concat())]);
        records.insert(40, named("NPCTrollBreatheLPSD", vec![sub("LNAM", &[1, 8, 0, 0])]));
        records.insert(41, named("NPCTrollFootFrontSD", vec![sub("LNAM", &[1, 0, 0, 0])]));
        records.insert(43, named("MAGShoutFireBreathRelease", vec![]));
        let get = |raw: u32| records.get(&raw).cloned();
        let slots = creature_slots(&get, 1, true);
        assert_eq!(slots["Front"], ["NPCTrollFootFrontSD"]);
        assert_eq!(slots["Cast"], ["MAGShoutFireBreathRelease"]);
        assert!(!slots.contains_key("Hit"), "the looping hit sound is left out: {slots:?}");
        assert_eq!(slots.len(), 2);
    }

    #[test]
    fn stages_oblivion_folder_aliases_from_the_remaster_extraction() {
        use conv_core::plugin::{Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let roots = [temp.path().join("source")];
        let folder = roots[0].join("oblivionremastered/Sound/fx/ambient");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(folder.join("left")).unwrap();
        std::fs::write(folder.join("left/a.wav"), b"a").unwrap();
        std::fs::create_dir_all(folder.join("right")).unwrap();
        std::fs::write(folder.join("right/b.wav"), b"b").unwrap();
        let mut subs = vec![Sub { sig:*b"EDID", data:b"FolderSound\0".to_vec() }];
        for index in 0..8 { subs.push(Sub { sig:*b"ANAM", data:format!("data\\Sound\\B21Legacy\\oblivion\\fx\\ambient\\{index:02}.wav\0").into_bytes() }); }
        let plugin = conv_core::plugin::Plugin::from_records("Output.esp", &[], &[Rec { sig:*b"SNDR", form_id:0x800,
            flags:0, version_control:0, form_version:0, version2:0, subs }]).unwrap();
        let path = temp.path().join("Output.esp");
        std::fs::write(&path, plugin.bytes()).unwrap();
        let output = temp.path().join("mod");
        let plugin = Plugin::load(&path, "fo4").unwrap();
        assert_eq!(stage_legacy_sound_folders(&plugin, &output, &roots).unwrap(), (1, vec![]));
        for index in 0..8 {
            assert_eq!(source_vfs::read(output.join(format!("data/Sound/B21Legacy/oblivion/fx/ambient/{index:02}.wav"))).unwrap(), if index % 2 == 0 { b"a" } else { b"b" });
        }
    }

    #[test]
    fn non_wav_folder_audio_is_decoded_into_the_wav_slots() {
        use conv_core::plugin::{Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let roots = [temp.path().join("source")];
        let folder = roots[0].join("fnv/Sound/fx/amb/ceilingcrumble");
        std::fs::create_dir_all(&folder).unwrap();
        // No Vorbis encoder in the workspace: symphonia probes by content, so a float WAV named .ogg exercises the decode path.
        let spec = hound::WavSpec { channels: 1, sample_rate: 22050, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
        let mut writer = hound::WavWriter::create(folder.join("amb_ceilingcrumble_01.ogg"), spec).unwrap();
        for sample in [0.0f32, 0.5, -0.5, 0.25] {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        let subs = vec![
            Sub { sig:*b"EDID", data:b"FolderSound\0".to_vec() },
            Sub { sig:*b"ANAM", data:b"data\\Sound\\B21Legacy\\fnv\\fx\\amb\\ceilingcrumble\\00.wav\0".to_vec() },
        ];
        let plugin = conv_core::plugin::Plugin::from_records("Output.esp", &[], &[Rec { sig:*b"SNDR", form_id:0x800,
            flags:0, version_control:0, form_version:0, version2:0, subs }]).unwrap();
        let path = temp.path().join("Output.esp");
        std::fs::write(&path, plugin.bytes()).unwrap();
        let output = temp.path().join("mod");
        assert_eq!(stage_legacy_sound_folders(&Plugin::load(&path, "fo4").unwrap(), &output, &roots).unwrap(), (1, vec![]));
        let reader = hound::WavReader::open(output.join("data/Sound/B21Legacy/fnv/fx/amb/ceilingcrumble/00.wav")).unwrap();
        assert_eq!((reader.spec().bits_per_sample, reader.spec().sample_format, reader.spec().sample_rate), (16, hound::SampleFormat::Int, 22050));
        assert_eq!(reader.len(), 4);
    }
}
