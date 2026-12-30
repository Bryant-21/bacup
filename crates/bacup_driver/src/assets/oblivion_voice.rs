//! The record conversion indexes voice lines under its source roots
//! (`sound/voice/oblivion.esm/<race>/<m|f>/<quest>_<topic>_<INFO 8 hex>_<n>.(ogg|mp3)`) and the shared FNV voice
//! pipeline (`fnv_voice`) turns each into an FO4 FUZ. Extraction puts the 2006 MP3s (and their LIPs) in the
//! extracted source. The remastered lines (Wwise Opus in the Unreal archives) are remuxed to Ogg Opus under a
//! staged root that precedes it, so a line the remaster lacks falls back to its MP3.
//!
//! TES4 LIPs are FO3/FNV's kind 1 with 16 visemes, which `Lip::fnv_to_fo4` remaps. A remastered line keeps its
//! 2006 LIP (copied beside the `.opus`) when the two lengths agree within [`LIP_TOLERANCE_SECONDS`]; otherwise it
//! gets a `lipgen` LIP.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use mk_core::unreal_source::UnrealSource;
use rayon::prelude::*;

const CODEBOOK_EXECUTABLE: &str = "Binaries/Win64/OblivionRemastered-Win64-Shipping.exe";
const COMPLETE_MARKER: &str = ".complete.json";
/// How far a remastered line's length may stray from its 2006 LIP's and still reuse it.
pub const LIP_TOLERANCE_SECONDS: f64 = 0.25;

fn matching_lip(legacy_lip: &Path, seconds: f64) -> Option<Vec<u8>> {
    let bytes = source_vfs::read(legacy_lip).ok()?;
    let lip = audio_native::lip::Lip::parse(&bytes).ok()?;
    ((f64::from(lip.frames) / 30.0 - seconds).abs() <= LIP_TOLERANCE_SECONDS).then_some(bytes)
}

/// Stages a remastered line at `stem` (no extension): Wwise Opus remuxed to `.opus`, with the 2006 LIP beside it
/// when the lengths agree; Wwise Vorbis rebuilt with the game's codebooks as `.ogg`. Returns whether the LIP was kept.
fn stage_wem(wem: &[u8], codebooks: &Path, legacy_lip: &Path, stem: &Path) -> Result<bool, String> {
    use audio_native::wwise_vorbis::{codebooks_in, opus, wem_to_ogg};
    let write = |path: PathBuf, bytes: Vec<u8>| std::fs::write(path, bytes).map_err(|e| e.to_string());
    if !opus::is_wwise_opus(wem) {
        // shortcut: no length is read from Wwise Vorbis, so such a line gets a lipgen LIP; base-game voice is all Opus.
        write(stem.with_extension("ogg"), wem_to_ogg(wem, &*codebooks_in(codebooks)?)?)?;
        return Ok(false);
    }
    write(stem.with_extension("opus"), opus::wem_opus_to_ogg(wem)?)?;
    match opus::wem_opus_seconds(wem).and_then(|seconds| matching_lip(legacy_lip, seconds)) {
        Some(lip) => write(stem.with_extension("lip"), lip).map(|()| true),
        None => Ok(false),
    }
}

/// One remastered voice line: `Events/Voice/oblivion/<Race>/<Sex>/Play_<race>_<sex>_<stem>.uasset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceEvent {
    /// The legacy voice folder: `dark elf`.
    pub race: String,
    /// `m` or `f`.
    pub sex: String,
    /// `<quest>_<topic>_<INFO 8 hex>_<n>`, the legacy file stem.
    pub stem: String,
    pub bank: String,
}

/// The base-game line an event plays; `altvoice` recordings and other plugins' folders are not lines of it.
pub fn voice_event(path: &str) -> Option<VoiceEvent> {
    let (content, rest) = path.split_once("WwiseAudio/Events/Voice/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    let [plugin, race, sex, file] = parts.as_slice() else { return None };
    if !plugin.eq_ignore_ascii_case("oblivion") {
        return None;
    }
    let name = file.strip_suffix(".uasset")?;
    let (race, sex) = (race.to_ascii_lowercase().replace('_', " "), sex.to_ascii_lowercase());
    let prefix = format!("play_{}_{sex}_", race.replace(' ', "_"));
    let stem = name.get(prefix.len()..).filter(|_| name.to_ascii_lowercase().starts_with(&prefix))?;
    Some(VoiceEvent { race, sex, stem: stem.to_string(), bank: format!("{content}WwiseAudio/Event/English(US)/{name}.bnk") })
}

/// The media id of a voice event bank's sound (HIRC type 2) and its bytes when the bank embeds them (DIDX/DATA).
pub fn bank_media(bank: &[u8]) -> Option<(u32, Option<Vec<u8>>)> {
    let u32_at = |data: &[u8], at: usize| data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let mut chunks = BTreeMap::new();
    let mut at = 0;
    while let (Some(tag), Some(size)) = (bank.get(at..at + 4), u32_at(bank, at + 4)) {
        let body = bank.get(at + 8..at + 8 + size as usize)?;
        chunks.insert(tag.to_vec(), body);
        at += 8 + size as usize;
    }
    let hirc = chunks.get(&b"HIRC".to_vec())?;
    let mut at = 4;
    let mut source = None;
    for _ in 0..u32_at(hirc, 0)? {
        let (kind, size) = (*hirc.get(at)?, u32_at(hirc, at + 1)? as usize);
        // CAkSound: id, then AkBankSourceData (plugin u32, stream type u8, source id u32).
        if kind == 2 {
            source = Some(u32_at(hirc, at + 5 + 4 + 5)?);
            break;
        }
        at += 5 + size;
    }
    let source = source?;
    let embedded = chunks.get(&b"DIDX".to_vec()).zip(chunks.get(&b"DATA".to_vec())).and_then(|(index, data)| {
        index.chunks_exact(12).find(|row| u32_at(row, 0) == Some(source))
            .and_then(|row| data.get(u32_at(row, 4)? as usize..(u32_at(row, 4)? + u32_at(row, 8)?) as usize).map(<[u8]>::to_vec))
    });
    Some((source, embedded))
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct StageReport {
    pub events: usize,
    pub decoded: usize,
    pub lips_kept: usize,
    pub no_media: usize,
    pub failed: Vec<(String, String)>,
    pub seconds: f64,
}

/// Every base-game remastered line under `root/sound/voice/oblivion.esm/<race>/<sex>/<stem>.opus`, with the
/// LIP from `legacy_root` (the extracted 2006 voice) that still fits it, on `workers` threads. A finished root
/// keeps its report and is reused.
pub fn stage_remastered(source: &UnrealSource, legacy_root: &Path, root: &Path, workers: usize, cancel: &AtomicBool) -> Result<StageReport, String> {
    let marker = root.join(COMPLETE_MARKER);
    if let Ok(text) = source_vfs::read_to_string(&marker) {
        return serde_json::from_str(&text).map_err(|e| e.to_string());
    }
    crate::util::named_fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let work = tempfile::tempdir_in(root).map_err(|e| e.to_string())?;
    let events = list_events(source, work.path(), cancel)?;
    let report = stage_events(source, &events, legacy_root, root, work.path(), workers, cancel)?;
    crate::util::named_fs::write(&marker, serde_json::to_string(&report).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(report)
}

fn list_events(source: &UnrealSource, work: &Path, cancel: &AtomicBool) -> Result<Vec<VoiceEvent>, String> {
    let listed = source.export("inventory", "WwiseAudio/Events/Voice/", &work.join("events"), cancel)?;
    Ok(listed["payload"].as_array().into_iter().flatten().filter_map(|p| p.as_str()).filter_map(voice_event).collect())
}

fn stage_events(source: &UnrealSource, events: &[VoiceEvent], legacy_root: &Path, root: &Path, work: &Path, workers: usize, cancel: &AtomicBool) -> Result<StageReport, String> {
    let started = Instant::now();
    let codebooks = source.paks.parent().and_then(Path::parent).map(|install| install.join(CODEBOOK_EXECUTABLE))
        .filter(|path| source_vfs::is_file(&path)).ok_or("the remastered game executable (Wwise codebooks) is missing")?;
    let banks_dir = work.join("banks");
    let banks: Vec<&str> = events.iter().map(|event| event.bank.as_str()).collect();
    source.export("raw", &banks.join("|"), &banks_dir, cancel)?;
    let mut media: BTreeMap<usize, (u32, Option<Vec<u8>>)> = BTreeMap::new();
    let mut report = StageReport { events: events.len(), ..Default::default() };
    for (index, event) in events.iter().enumerate() {
        match source_vfs::read(banks_dir.join(&event.bank)).ok().and_then(|bank| bank_media(&bank)) {
            Some(found) => { media.insert(index, found); }
            None => report.no_media += 1,
        }
    }
    let content = events.first().and_then(|event| event.bank.split_once("WwiseAudio/")).map(|(content, _)| content.to_string()).unwrap_or_default();
    let media_path = |id: u32| format!("{content}WwiseAudio/Media/English(US)/{id}.wem");
    let loose: BTreeSet<String> = media.values().filter(|(_, embedded)| embedded.is_none()).map(|(id, _)| media_path(*id)).collect();
    let media_dir = work.join("media");
    source.export("raw", &loose.into_iter().collect::<Vec<_>>().join("|"), &media_dir, cancel)?;
    let pool = rayon::ThreadPoolBuilder::new().num_threads(workers.max(1)).build().map_err(|e| e.to_string())?;
    let results: Vec<Result<bool, (String, String)>> = pool.install(|| media.par_iter().map(|(index, (id, embedded))| {
        let event = &events[*index];
        let failed = |error: String| (event.stem.clone(), error);
        let wem = match embedded {
            Some(bytes) => bytes.clone(),
            None => source_vfs::read(media_dir.join(media_path(*id))).map_err(|e| failed(e.to_string()))?,
        };
        let line = Path::new("sound/voice/oblivion.esm").join(&event.race).join(&event.sex).join(&event.stem);
        let out = root.join(&line);
        std::fs::create_dir_all(out.parent().unwrap()).map_err(|e| failed(e.to_string()))?;
        stage_wem(&wem, &codebooks, &legacy_root.join(&line).with_extension("lip"), &out).map_err(failed)
    }).collect());
    for result in results {
        match result {
            Ok(kept) => {
                report.decoded += 1;
                report.lips_kept += usize::from(kept);
            }
            Err(failure) => report.failed.push(failure),
        }
    }
    report.seconds = started.elapsed().as_secs_f64();
    Ok(report)
}

/// Where a run's remastered lines are staged: beside the extracted source's Unreal index.
pub fn remastered_root(source_extracted_dir: &Path) -> PathBuf {
    source_extracted_dir.join(".bacup").join("remastered_voice")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_name_their_legacy_line_and_bank() {
        let event = voice_event("OblivionRemastered/Content/WwiseAudio/Events/Voice/oblivion/Dark_Elf/F/Play_dark_elf_f_arenadialogue_attack_0018bd5d_1.uasset").unwrap();
        assert_eq!((event.race.as_str(), event.sex.as_str(), event.stem.as_str()), ("dark elf", "f", "arenadialogue_attack_0018bd5d_1"));
        assert_eq!(event.bank, "OblivionRemastered/Content/WwiseAudio/Event/English(US)/Play_dark_elf_f_arenadialogue_attack_0018bd5d_1.bnk");
        assert!(voice_event("OblivionRemastered/Content/WwiseAudio/Events/Voice/oblivion/orc/M/altvoice/Play_orc_m_altvoice_a_b_0003a912_1.uasset").is_none());
    }

    #[test]
    fn a_bank_names_its_sound_source() {
        // BKHD, then HIRC with an attenuation and a CAkSound whose source is 779797339 (Agronak, ArenaAgronakChalNo).
        let mut hirc = 2u32.to_le_bytes().to_vec();
        hirc.extend([14u8]);
        hirc.extend(4u32.to_le_bytes());
        hirc.extend(7u32.to_le_bytes());
        hirc.extend([2u8]);
        hirc.extend(17u32.to_le_bytes());
        hirc.extend(294259849u32.to_le_bytes());
        hirc.extend(0x140001u32.to_le_bytes());
        hirc.push(0);
        hirc.extend(779797339u32.to_le_bytes());
        hirc.extend(92779u32.to_le_bytes());
        let mut bank = b"BKHD".to_vec();
        bank.extend(4u32.to_le_bytes());
        bank.extend(150u32.to_le_bytes());
        bank.extend(b"HIRC");
        bank.extend((hirc.len() as u32).to_le_bytes());
        bank.extend(hirc);
        assert_eq!(bank_media(&bank), Some((779797339, None)));
    }

    /// `MK_OBLIVION_WEM` = a remastered voice `.wem`; `MK_OBLIVION_EXE` = OblivionRemastered-Win64-Shipping.exe.
    #[test]
    fn installed_remastered_line_decodes() {
        let (Ok(wem), Ok(exe)) = (std::env::var("MK_OBLIVION_WEM"), std::env::var("MK_OBLIVION_EXE")) else {
            eprintln!("skipped: MK_OBLIVION_WEM / MK_OBLIVION_EXE are not set");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let stem = dir.path().join("line");
        assert!(!stage_wem(&source_vfs::read(wem).unwrap(), Path::new(&exe), &dir.path().join("none.lip"), &stem).unwrap());
        let (mono, rate) = super::super::fnv_voice::write_voice_wav(&stem.with_extension("opus"), &dir.path().join("line.wav")).unwrap();
        println!("decoded {} samples at {rate} Hz", mono.len());
        assert!(rate > 0 && !mono.is_empty());
    }

    fn env_path(name: &str) -> PathBuf {
        PathBuf::from(std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set")))
    }

    /// Every 2006 line under `MK_OBLIVION_LEGACY` (extracted voice BSAs): how many have a LIP and remap to FO4's layout.
    #[test]
    #[ignore = "reads extracted Oblivion voice files"]
    fn legacy_lips_remap() {
        let started = Instant::now();
        let lines: Vec<PathBuf> = walkdir::WalkDir::new(env_path("MK_OBLIVION_LEGACY")).into_iter().flatten().map(|entry| entry.into_path())
            .filter(|path| path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3"))).collect();
        let lips: Vec<PathBuf> = lines.iter().map(|line| line.with_extension("lip")).filter(|lip| source_vfs::is_file(&lip)).collect();
        let unmapped: Vec<(&PathBuf, String)> = lips.iter().filter_map(|lip| {
            let parsed = audio_native::lip::Lip::parse(&source_vfs::read(lip).ok()?);
            match parsed {
                Ok(parsed) if parsed.fnv_to_fo4().is_some() => None,
                Ok(parsed) => Some((lip, format!("kind {} with {} targets", parsed.kind, parsed.targets))),
                Err(error) => Some((lip, error)),
            }
        }).collect();
        println!("{} MP3 lines, {} with a LIP, {} remapped to FO4 in {:.1?}; not remapped: {:?}",
            lines.len(), lips.len(), lips.len() - unmapped.len(), started.elapsed(), unmapped.iter().take(5).collect::<Vec<_>>());
    }

    /// The first `MK_OBLIVION_LINES` (default 1000) remastered lines from the installed paks (`MK_OBLIVION_PAKS`,
    /// `MK_OBLIVION_USMAP`, `MK_UNREAL_EXPORTER`) staged against `MK_OBLIVION_LEGACY`, then each through the voice
    /// pipeline (WAV, LIP, XWM, FUZ), timed per step on `MK_OBLIVION_WORKERS` (default 8).
    #[test]
    #[ignore = "reads the installed Oblivion Remastered paks"]
    fn time_remastered_sample() {
        use super::super::fnv_voice::{FnvVoiceManifestEntry, PendingVoice, generate_voice};
        let source = UnrealSource { game_id: "oblivionremastered".into(), paks: env_path("MK_OBLIVION_PAKS"), usmap: env_path("MK_OBLIVION_USMAP"),
            engine: "GAME_UE5_3".into(), exporter: env_path("MK_UNREAL_EXPORTER") };
        let legacy = env_path("MK_OBLIVION_LEGACY");
        let count: usize = std::env::var("MK_OBLIVION_LINES").ok().and_then(|n| n.parse().ok()).unwrap_or(1000);
        let workers: usize = std::env::var("MK_OBLIVION_WORKERS").ok().and_then(|n| n.parse().ok()).unwrap_or(8);
        let cancel = AtomicBool::new(false);
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let mut events = list_events(&source, dir.path(), &cancel).unwrap();
        let listed = (events.len(), started.elapsed());
        events.truncate(count);
        let root = dir.path().join("staged");
        let report = stage_events(&source, &events, &legacy, &root, dir.path(), workers, &cancel).unwrap();
        println!("{} voice events listed in {:.1?}; {} staged ({} keep the 2006 LIP, {} no media, {} failed) in {:.1}s",
            listed.0, listed.1, report.decoded, report.lips_kept, report.no_media, report.failed.len(), report.seconds);
        let staged: Vec<PathBuf> = walkdir::WalkDir::new(&root).into_iter().flatten().map(|entry| entry.into_path())
            .filter(|path| path.extension().is_some_and(|e| e == "opus")).collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let results = std::sync::Mutex::new(Vec::new());
        let started = Instant::now();
        let resample = audio_native::dsp::ResampleMemo::default();
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| while let Some(path) = staged.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let entry = FnvVoiceManifestEntry {
                        origin_plugin: "Oblivion.esm".into(), source_root: "oblivion-base".into(), source_voice_type: "x".into(),
                        source_info_form_id: "0".into(), source_candidates: Vec::new(), target_plugin: "Oblivion.esm".into(),
                        target_voice_type_edid: "x".into(), info_form_id: "0".into(), response_index: 0, target_path: String::new(),
                        transcript: Some("Line.".into()),
                    };
                    let item = PendingVoice { index: 0, entry, target_path: path.with_extension("fuz"), source_path: path.clone(), invalid_existing: false };
                    let outcome = generate_voice(&item, &resample);
                    results.lock().unwrap().push((outcome.status, outcome.detail));
                });
            }
        });
        let results = results.into_inner().unwrap();
        let seconds = started.elapsed().as_secs_f64();
        let written = results.iter().filter(|(status, _)| status.is_success()).count();
        let remapped = results.iter().filter(|(_, detail)| detail.starts_with("remapped")).count();
        println!("{} lines to FUZ in {seconds:.1}s ({written} written, {remapped} with the remapped 2006 LIP, {} lipgen); failures: {:?}",
            results.len(), written - remapped, results.iter().filter(|(status, _)| !status.is_success()).take(3).collect::<Vec<_>>());
        let per_line = (report.seconds + seconds) / results.len().max(1) as f64;
        println!("projected for all {} events: {:.0} min on {workers} workers", listed.0, per_line * listed.0 as f64 / 60.0);
    }
}
