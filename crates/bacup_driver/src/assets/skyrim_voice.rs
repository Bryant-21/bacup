//! Skyrim SE dialogue voice for `skyrimse:fo4`: every voice line of the source plugin at FO4's path.
//!
//! Skyrim names a line `Sound/Voice/<plugin>/<VoiceType>/<quest>_<topic>_<INFO 8 hex>_<n>.fuz`; FO4 reads
//! `Sound/Voice/<plugin>/<VoiceType>/<INFO 8 hex>_<n>.fuz`. Both LIPs are kind 13, but a Skyrim speech LIP has 16
//! targets where FO4's has 43 phoneme tracks: its curves move to the tracks they name
//! ([`audio_native::lip::Lip::skyrim_to_fo4`]) and the audio stays byte for byte. Any other line (creature kind-9
//! LIPs, no LIP) is copied unchanged. Loose `.xwm` (+ `.lip`) lines are packed into a FUZ the same way.
//!
//! shortcut: the target INFO id is the source one (Skyrim runs preserve source ids); pass the mapper to follow a
//! remapped INFO.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use audio_native::lip::{Lip, fuz_lip};
use rayon::prelude::*;

#[derive(Debug, Default)]
pub struct VoiceReport {
    pub remapped: usize,
    pub copied: usize,
    /// (source path, reason)
    pub failed: Vec<(String, String)>,
}

/// A source line: a FUZ, or loose audio with its LIP when it has one.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Fuz(PathBuf),
    Loose { audio: PathBuf, lip: Option<PathBuf> },
}

/// `<anything>_<INFO 8 hex>_<response>` → (INFO object id, response number).
pub fn voice_stem(stem: &str) -> Option<(u32, u32)> {
    let (rest, response) = stem.rsplit_once('_')?;
    let response: u32 = response.parse().ok()?;
    let id = rest.rsplit('_').next().filter(|id| id.len() == 8)?;
    Some((u32::from_str_radix(id, 16).ok()? & 0x00FF_FFFF, response))
}

fn child_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    source_vfs::read_dir(dir).ok()?.into_iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name)))
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// Every source voice line under `roots`, by its FO4 path relative to `Data`; the first root wins, and
/// within a folder a FUZ wins over loose files.
pub fn plan(roots: &[PathBuf], source_plugin: &str, target_plugin: &str) -> BTreeMap<PathBuf, Line> {
    let mut out = BTreeMap::new();
    for root in roots {
        let Some(plugin_dir) = child_ci(root, "Sound").and_then(|d| child_ci(&d, "Voice")).and_then(|d| child_ci(&d, source_plugin)) else { continue };
        let Ok(voice_types) = source_vfs::read_dir(&plugin_dir) else { continue };
        for voice_type in voice_types.into_iter().filter(|p| source_vfs::is_dir(&p)) {
            let Some(type_name) = voice_type.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            let Ok(mut files) = source_vfs::read_dir(&voice_type) else { continue };
            files.sort_by_key(|f| !has_ext(f, "fuz"));
            for file in files {
                let line = if has_ext(&file, "fuz") {
                    Line::Fuz(file.clone())
                } else if has_ext(&file, "xwm") {
                    let lip = file.with_extension("lip");
                    Line::Loose { audio: file.clone(), lip: source_vfs::is_file(&lip).then_some(lip) }
                } else {
                    continue;
                };
                let Some((info, response)) = file.file_stem().and_then(|s| voice_stem(&s.to_string_lossy())) else { continue };
                let target = Path::new("Sound").join("Voice").join(target_plugin).join(&type_name).join(format!("{info:08X}_{response}.fuz"));
                out.entry(target).or_insert(line);
            }
        }
    }
    out
}

fn fuz(lip: &[u8], audio: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + lip.len() + audio.len());
    out.extend_from_slice(b"FUZE");
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(lip.len() as u32).to_le_bytes());
    out.extend_from_slice(lip);
    out.extend_from_slice(audio);
    out
}

/// A line's FO4 FUZ bytes, and whether its LIP was remapped.
pub fn fo4_fuz(line: &Line) -> Result<(Vec<u8>, bool), String> {
    let read = |p: &Path| source_vfs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    match line {
        Line::Fuz(path) => {
            let bytes = read(path)?;
            let lip = fuz_lip(&bytes).ok_or("not a FUZ")?;
            Ok(match remapped_fuz(lip, &bytes[12 + lip.len()..]) {
                Some(remapped) => (remapped, true),
                None => (bytes, false),
            })
        }
        Line::Loose { audio, lip } => {
            let lip = lip.as_deref().map(read).transpose()?.unwrap_or_default();
            let audio = read(audio)?;
            Ok(match remapped_fuz(&lip, &audio) {
                Some(remapped) => (remapped, true),
                None => (fuz(&lip, &audio), false),
            })
        }
    }
}

/// A FUZ of `audio` with the LIP remapped to the FO4 layout, or `None` when the LIP does not remap. Reads the
/// source FUZ's LIP and audio in place: copying them out cost two allocations per line.
fn remapped_fuz(lip: &[u8], audio: &[u8]) -> Option<Vec<u8>> {
    Lip::parse(lip).ok().and_then(|l| l.skyrim_to_fo4()).map(|fo4| fuz(&fo4.to_bytes(), audio))
}

pub fn port_voices(roots: &[PathBuf], source_plugin: &str, output_data: &Path, target_plugin: &str, workers: usize) -> VoiceReport {
    let lines: Vec<(PathBuf, Line)> = plan(roots, source_plugin, target_plugin).into_iter().map(|(rel, line)| (output_data.join(rel), line)).collect();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(workers.max(1)).build().expect("a rayon pool");
    let results: Vec<Result<bool, (String, String)>> = pool.install(|| {
        lines
            .par_iter()
            .map(|(target, line)| {
                let fail = |e: String| (format!("{line:?}"), e);
                let (bytes, remapped) = fo4_fuz(line).map_err(fail)?;
                fs::create_dir_all(target.parent().expect("a voice path has a folder")).map_err(|e| fail(e.to_string()))?;
                fs::write(target, bytes).map_err(|e| fail(e.to_string()))?;
                Ok(remapped)
            })
            .collect()
    });
    let mut report = VoiceReport::default();
    for result in results {
        match result {
            Ok(true) => report.remapped += 1,
            Ok(false) => report.copied += 1,
            Err(failure) => report.failed.push(failure),
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_native::lip::{MODIFIER_CHANNELS, SKYRIM_TARGETS, TARGETED_KIND};

    #[test]
    fn skyrim_voice_lines_land_at_fo4_paths_with_fo4_lips_and_the_same_audio() {
        assert_eq!(voice_stem("MQ101__0003A4C7_1"), Some((0x3A4C7, 1)));
        assert_eq!(voice_stem("DialogueGe_DialogueGenericHello_000D8B4C_2"), Some((0xD8B4C, 2)));
        assert_eq!(voice_stem("NotAVoiceLine"), None);
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sound").join("VOICE").join("skyrim.esm").join("MaleNord");
        fs::create_dir_all(&dir).unwrap();
        let channels = SKYRIM_TARGETS as usize + MODIFIER_CHANNELS;
        let skyrim_lip = Lip { kind: TARGETED_KIND, first_frame: 0, targets: SKYRIM_TARGETS, frames: 3, weights: vec![0.5; 3 * channels] }.to_bytes();
        fs::write(dir.join("MQ101__0003A4C7_1.fuz"), fuz(&skyrim_lip, b"RIFFxwm")).unwrap();
        fs::write(dir.join("MQ101__0003A4C8_1.fuz"), fuz(&[], b"RIFFnolip")).unwrap();
        fs::write(dir.join("MQ101__0003A4C9_1.xwm"), b"RIFFloose").unwrap();
        let out = tempfile::tempdir().unwrap();
        let report = port_voices(&[root.path().to_path_buf()], "Skyrim.esm", out.path(), "Skyrim.esm", 2);
        assert_eq!((report.remapped, report.copied, report.failed.len()), (1, 2, 0));
        let target = |id: &str| source_vfs::read(out.path().join("Sound").join("Voice").join("Skyrim.esm").join("MaleNord").join(format!("{id}_1.fuz"))).unwrap();
        let remapped = target("0003A4C7");
        assert!(Lip::parse(fuz_lip(&remapped).unwrap()).unwrap().is_fo4_layout());
        assert!(remapped.ends_with(b"RIFFxwm"));
        assert_eq!(target("0003A4C8"), fuz(&[], b"RIFFnolip"));
        assert_eq!(target("0003A4C9"), fuz(&[], b"RIFFloose"));
    }
}
