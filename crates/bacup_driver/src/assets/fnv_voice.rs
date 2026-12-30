//! Consumes FNV dialogue-voice manifests with the FO4 release audio pipeline. The native converter writes intent
//! only; this module finds the source OGG, decodes it, and packs XWM + LIP into the FUZ. The LIP beside the OGG is
//! remapped to FO4's tracks (`Lip::fnv_to_fo4`); a line without one gets a `lipgen` LIP.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Serialize;
use serde_json::Value;
use thiserror::Error;

use super::py_repr;

pub const VOICE_MANIFEST_VERSION: i64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceStatus {
    Written,
    AlreadyExists,
    SourceUnavailable,
    SourceAmbiguous,
    DecodeFailed,
    TranscriptUnavailable,
    LipFailed,
    FuzFailed,
}

impl VoiceStatus {
    pub fn is_success(self) -> bool {
        matches!(self, Self::Written | Self::AlreadyExists)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnvVoiceManifestEntry {
    pub origin_plugin: String,
    pub source_root: String,
    pub source_voice_type: String,
    /// The INFO id in the origin plugin's voice file names.
    pub source_info_form_id: String,
    pub source_candidates: Vec<String>,
    pub target_plugin: String,
    pub target_voice_type_edid: String,
    /// The target INFO id, which names the FUZ.
    pub info_form_id: String,
    pub response_index: usize,
    pub target_path: String,
    pub transcript: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FnvVoiceResult {
    pub info_form_id: String,
    pub response_index: usize,
    pub target_path: String,
    pub status: VoiceStatus,
    pub detail: String,
    pub source_path: Option<String>,
}

#[derive(Debug, Error)]
pub enum FnvVoiceError {
    #[error("{0}")]
    Value(String),
    #[error("FNV voice processing failed for {} required response(s)", .0.iter().filter(|r| !r.status.is_success()).count())]
    Processing(Vec<FnvVoiceResult>),
}

fn value_error<T>(message: impl Into<String>) -> Result<T, FnvVoiceError> {
    Err(FnvVoiceError::Value(message.into()))
}

fn required_string(payload: &Value, field: &str) -> Result<String, FnvVoiceError> {
    match payload.get(field).and_then(Value::as_str) {
        Some(text) if !text.is_empty() => Ok(text.to_string()),
        _ => value_error(format!("voice manifest requires non-empty {field}")),
    }
}

fn normalize_info_form_id(value: &str) -> String {
    let text = value.trim();
    let digits = text.strip_prefix("0x").unwrap_or(text);
    let digits = digits.strip_prefix("0X").unwrap_or(digits);
    match u64::from_str_radix(digits, 16) {
        Ok(id) => format!("{id:08X}"),
        Err(_) => text.to_uppercase(),
    }
}

fn canonical_source_candidates(origin_plugin: &str, source_voice_type: &str, info_form_id: &str, response_index: usize) -> Vec<String> {
    let prefix = format!("Sound/Voice/{origin_plugin}/{source_voice_type}/{info_form_id}");
    let numbered = format!("{prefix}_{}.ogg", response_index + 1);
    if response_index == 0 { vec![numbered, format!("{prefix}.ogg")] } else { vec![numbered] }
}

pub fn target_voice_relative_path(target_plugin: &str, target_voice_type_edid: &str, info_form_id: &str, response_index: usize) -> Result<String, FnvVoiceError> {
    if target_plugin.is_empty() || target_voice_type_edid.is_empty() {
        return value_error("target plugin and target voice type EDID are required");
    }
    Ok(format!("Sound/Voice/{target_plugin}/{target_voice_type_edid}/{}_{}.fuz", normalize_info_form_id(info_form_id), response_index + 1))
}

impl FnvVoiceManifestEntry {
    pub fn from_json(payload: &Value) -> Result<Self, FnvVoiceError> {
        let candidates: Vec<String> = match payload.get("source_candidates").and_then(Value::as_array) {
            Some(items) if items.iter().all(Value::is_string) => items.iter().filter_map(Value::as_str).map(str::to_string).collect(),
            _ => return value_error("voice manifest entry requires string source_candidates"),
        };
        let response_index = match payload.get("response_index") {
            Some(value) if value.is_u64() => value.as_u64().unwrap() as usize,
            _ => return value_error("voice manifest requires non-negative integer response_index"),
        };
        let transcript = match payload.get("transcript") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => return value_error("voice manifest transcript must be a string or null"),
        };
        let entry = Self {
            origin_plugin: required_string(payload, "origin_plugin")?,
            source_root: required_string(payload, "source_root")?,
            source_voice_type: required_string(payload, "source_voice_type")?,
            source_info_form_id: normalize_info_form_id(&required_string(payload, "source_info_form_id")?),
            source_candidates: candidates,
            target_plugin: required_string(payload, "target_plugin")?,
            target_voice_type_edid: required_string(payload, "target_voice_type_edid")?,
            info_form_id: normalize_info_form_id(&required_string(payload, "info_form_id")?),
            response_index,
            target_path: required_string(payload, "target_path")?,
            transcript,
        };
        let expected = target_voice_relative_path(&entry.target_plugin, &entry.target_voice_type_edid, &entry.info_form_id, entry.response_index)?;
        if entry.target_path != expected {
            return value_error(format!("voice manifest target_path must be {}, got {}", py_repr(&expected), py_repr(&entry.target_path)));
        }
        let expected_sources = canonical_source_candidates(&entry.origin_plugin, &entry.source_voice_type, &entry.source_info_form_id, entry.response_index);
        let fold = |items: &[String]| items.iter().map(|s| s.to_lowercase()).collect::<Vec<_>>();
        if fold(&entry.source_candidates) != fold(&expected_sources) {
            return value_error("voice manifest source_candidates are not canonical INFO response paths");
        }
        Ok(entry)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnvVoiceManifest {
    pub entries: Vec<FnvVoiceManifestEntry>,
}

impl FnvVoiceManifest {
    pub fn load(manifest_path: &Path) -> Result<Self, FnvVoiceError> {
        let text = source_vfs::read_to_string(manifest_path).map_err(|e| FnvVoiceError::Value(format!("{}: {e}", manifest_path.display())))?;
        let payload: Value = serde_json::from_str(&text).map_err(|e| FnvVoiceError::Value(e.to_string()))?;
        if payload.get("version").and_then(Value::as_i64) != Some(VOICE_MANIFEST_VERSION) || !payload.is_object() {
            return value_error(format!("unsupported FNV voice manifest: {}", manifest_path.display()));
        }
        let Some(entries) = payload.get("entries").and_then(Value::as_array) else {
            return value_error("voice manifest requires an entries array");
        };
        Ok(Self { entries: entries.iter().map(FnvVoiceManifestEntry::from_json).collect::<Result<_, _>>()? })
    }
}

/// Manifest provenance key -> extracted Data roots, in the caller's order.
pub type SourceRoots = [(String, Vec<PathBuf>)];

fn resolve(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => resolved,
    }
}

/// A voice folder's OGG files keyed by lowercase name and by their `_<info>_<response>.ogg` tail.
type VoiceDirFiles = HashMap<String, Vec<PathBuf>>;
/// What one manifest pass looks up again for line after line: voice folder listings, canonical paths (each a file
/// open on Windows) and whether a voice folder exists. The source roots do not change during a pass.
#[derive(Default)]
struct DirectoryCache {
    listings: HashMap<PathBuf, VoiceDirFiles>,
    resolved: HashMap<PathBuf, PathBuf>,
    is_dir: HashMap<PathBuf, bool>,
}

fn list_voice_dir(dir: &Path) -> VoiceDirFiles {
    let mut files = VoiceDirFiles::new();
    let extension = |path: &Path| path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut paths: Vec<PathBuf> = source_vfs::read_dir(dir).unwrap_or_default();
    // A mod's WAV (an FNV mod authoring leftover or its only copy) counts only where no compressed line has its name.
    paths.sort_by_key(|path| extension(path) == "wav");
    for path in paths {
        let extension = extension(&path);
        if !source_vfs::is_file(&path) || !matches!(extension.as_str(), "ogg" | "mp3" | "opus" | "wav") {
            continue;
        }
        // Oblivion's lines are MP3 (2006) or Ogg Opus (remastered): one stands for the OGG of the same name.
        let name = path.with_extension("ogg").file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if extension == "wav" && files.contains_key(&name) {
            continue;
        }
        let parts: Vec<&str> = name.rsplitn(3, '_').collect();
        if let [response, info, _prefix] = parts.as_slice() {
            files.entry(format!("_{info}_{response}")).or_default().push(path.clone());
        }
        files.entry(name).or_default().push(path);
    }
    files
}

fn find_source_voice_detail(entry: &FnvVoiceManifestEntry, source_roots: &SourceRoots, cache: Option<&mut DirectoryCache>) -> (Option<PathBuf>, Option<String>) {
    let roots = source_roots.iter().find(|(key, _)| key.to_lowercase() == entry.source_root.to_lowercase()).map(|(_, roots)| roots.as_slice()).unwrap_or_default();
    if roots.is_empty() {
        return (None, Some("no source root is registered for this provenance key".into()));
    }
    let canonical = canonical_source_candidates(&entry.origin_plugin, &entry.source_voice_type, &entry.source_info_form_id, entry.response_index);
    let file_name = |candidate: &str| candidate.rsplit('/').next().unwrap_or(candidate).to_lowercase();
    let mut keys: Vec<String> = canonical.iter().map(|c| file_name(c)).collect();
    keys.push(format!("_{}", file_name(&canonical[0])));
    let numbered_parent = canonical[0].rsplit_once('/').map_or("", |(parent, _)| parent);
    let mut matches: HashSet<PathBuf> = HashSet::new();
    let mut uncached = DirectoryCache::default();
    let DirectoryCache { listings, resolved, is_dir } = cache.unwrap_or(&mut uncached);
    let mut canonical = |path: &Path| resolved.entry(path.to_path_buf()).or_insert_with(|| resolve(path)).clone();
    // Roots are in precedence order: the first that has the line wins, so a copy in a later root is no ambiguity.
    for root in roots {
        let resolved_root = canonical(root);
        let voice_dir = canonical(&numbered_parent.split('/').fold(resolved_root.clone(), |path, part| path.join(part)));
        if !voice_dir.starts_with(&resolved_root) || !*is_dir.entry(voice_dir.clone()).or_insert_with(|| source_vfs::is_dir(&voice_dir)) {
            continue;
        }
        let files = listings.entry(voice_dir.clone()).or_insert_with(|| list_voice_dir(&voice_dir));
        matches.extend(keys.iter().filter_map(|key| files.get(key)).flatten().map(|path| canonical(path)));
        if !matches.is_empty() {
            break;
        }
    }
    match matches.len() {
        1 => (matches.into_iter().next(), None),
        0 => (None, Some("no canonical or uniquely prefixed source OGG exists".into())),
        count => (None, Some(format!("{count} source OGG files match the INFO response suffix"))),
    }
}

/// An extracted FNV OGG for the entry, without guessing another response's audio.
pub fn find_source_voice(entry: &FnvVoiceManifestEntry, source_roots: &SourceRoots) -> Option<PathBuf> {
    find_source_voice_detail(entry, source_roots, None).0
}

fn result(entry: &FnvVoiceManifestEntry, status: VoiceStatus, detail: impl Into<String>, source_path: Option<&Path>) -> FnvVoiceResult {
    FnvVoiceResult {
        info_form_id: entry.info_form_id.clone(),
        response_index: entry.response_index,
        target_path: entry.target_path.clone(),
        status,
        detail: detail.into(),
        source_path: source_path.map(|p| p.display().to_string()),
    }
}

fn validate_manifest_targets(manifest: &FnvVoiceManifest, target_plugin: &str) -> Result<(), FnvVoiceError> {
    let mut seen = HashSet::new();
    for entry in &manifest.entries {
        if entry.target_plugin.to_lowercase() != target_plugin.to_lowercase() {
            return value_error(format!("voice manifest INFO {} targets {}, not requested plugin {}", entry.info_form_id, py_repr(&entry.target_plugin), py_repr(target_plugin)));
        }
        if !seen.insert(entry.target_path.replace('\\', "/").to_lowercase()) {
            return value_error(format!("duplicate FNV voice manifest target path: {}", entry.target_path));
        }
    }
    Ok(())
}

fn output_path(output_root: &Path, relative_path: &str) -> Result<PathBuf, FnvVoiceError> {
    if relative_path.starts_with('/') || relative_path.split('/').any(|part| part == "..") {
        return value_error(format!("unsafe voice output path: {}", py_repr(relative_path)));
    }
    let target = resolve(&relative_path.split('/').filter(|part| !part.is_empty()).fold(output_root.to_path_buf(), |path, part| path.join(part)));
    if !target.starts_with(output_root) {
        return value_error(format!("voice output escapes target data directory: {}", py_repr(relative_path)));
    }
    Ok(target)
}

/// A FUZ whose LIP is in the FO4 layout; an older audio-only or foreign-LIP FUZ is regenerated.
fn is_valid_fuz(path: &Path) -> bool {
    fuz_lip_prefix(path).is_ok_and(|bytes| {
        audio_native::lip::fuz_lip(&bytes).and_then(|lip| audio_native::lip::Lip::parse(lip).ok()).is_some_and(|lip| lip.is_fo4_layout())
    })
}

fn fuz_lip_prefix(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut file = crate::util::named_fs::source::open(path)?;
    let mut prefix = vec![0u8; 12];
    file.read_exact(&mut prefix)?;
    let lip_size = u32::from_le_bytes(prefix[8..12].try_into().unwrap());
    file.take(u64::from(lip_size)).read_to_end(&mut prefix)?;
    Ok(prefix)
}

pub(super) struct PendingVoice {
    pub(super) index: usize,
    pub(super) entry: FnvVoiceManifestEntry,
    pub(super) target_path: PathBuf,
    pub(super) source_path: PathBuf,
    pub(super) invalid_existing: bool,
}

/// Writes the source at its own rate for the XWM encode; returns it mixed to mono, with its rate, for the LIP.
#[cfg(test)]
pub(super) fn write_voice_wav(source: &Path, full_rate: &Path) -> Result<(Vec<f32>, u32), String> {
    let audio = audio_native::decode::decode_audio_file(source)?;
    audio_native::decode::write_wav_i16(&audio, full_rate)?;
    Ok((audio.mono(), audio.sample_rate))
}

pub(super) fn source_lip(source: &Path) -> Option<audio_native::lip::Lip> {
    let bytes = source_vfs::read(source.with_extension("lip")).ok()?;
    audio_native::lip::Lip::parse(&bytes).ok()?.fnv_to_fo4()
}

pub(super) fn generate_voice(item: &PendingVoice, resample: &audio_native::dsp::ResampleMemo) -> FnvVoiceResult {
    use audio_native::lip::fuz_lip;

    let (entry, source_path) = (&item.entry, item.source_path.as_path());
    let failed = |detail: String| result(entry, VoiceStatus::FuzFailed, detail, Some(source_path));
    let Some(parent) = item.target_path.parent() else { return failed("target has no parent".into()) };
    if let Err(error) = std::fs::create_dir_all(parent) {
        return failed(error.to_string());
    }
    let audio = match audio_native::decode::decode_audio_file(source_path) {
        Ok(audio) => audio,
        Err(detail) => return result(entry, VoiceStatus::DecodeFailed, detail, Some(source_path)),
    };
    let (lip, how) = match source_lip(source_path) {
        Some(remapped) => (remapped.to_bytes(), "remapped source LIP"),
        None => {
            let transcript = entry.transcript.as_deref().unwrap_or_default();
            let generated = lipgen::Generator::shared().generate(&audio.mono(), audio.sample_rate, transcript);
            if !generated.is_fo4_layout() {
                return result(entry, VoiceStatus::LipFailed, format!("lipgen wrote a kind {} LIP with {} targets, not the FO4 layout", generated.kind, generated.targets), Some(source_path));
            }
            (generated.to_bytes(), "generated FO4 LIP (lipgen)")
        }
    };
    let pcm = audio_native::xwma::Pcm {
        sample_rate: audio.sample_rate,
        channels: audio.channels,
        // Match write_wav_i16's floor and saturation before the former WAV read.
        samples: audio.samples.iter().map(|&sample| (f64::from(sample) * 32768.0).floor().clamp(-32768.0, 32767.0) as i16).collect(),
    };
    drop(audio);
    let xwm = match audio_native::xwma::encode_with(&pcm, Some(32_000), Some(resample)) {
        Ok(bytes) => bytes,
        Err(error) => {
            log::error!("XWM encode failed for {}: {error}", source_path.display());
            return failed("XWM/FUZ encoding did not produce a FUZ".into());
        }
    };
    drop(pcm);
    let fuz = audio_native::lip::build_fuz(&lip, &xwm);
    drop(xwm);
    if fuz_lip(&fuz) != Some(&lip[..]) {
        return failed("packed FUZ does not carry the generated LIP".into());
    }
    let mut temp = match tempfile::Builder::new().prefix("fnv_voice_").tempfile_in(parent) {
        Ok(file) => file,
        Err(error) => return failed(error.to_string()),
    };
    use std::io::Write;
    if let Err(error) = temp.write_all(&fuz) {
        return failed(error.to_string());
    }
    if let Err(error) = temp.persist(&item.target_path) {
        return failed(error.to_string());
    }
    let mut detail = format!("{how} + XWM");
    if item.invalid_existing {
        detail.push_str("; replaced invalid existing FUZ");
    }
    result(entry, VoiceStatus::Written, detail, Some(source_path))
}

pub struct ProcessOptions<'a> {
    pub source_roots: &'a SourceRoots,
    pub output_mod_dir: &'a Path,
    pub target_plugin: &'a str,
    pub strict: bool,
    pub workers: usize,
}

/// Generates FO4 dialogue FUZ files and returns a status for every entry. `source_roots` maps manifest
/// provenance keys to extracted Data roots: each FNV, DLC and FO3 root is supplied under the key emitted in
/// `source_root`, and a line never falls back to another plugin's voice folder.
pub fn process_voice_manifest(manifest_path: &Path, options: &ProcessOptions<'_>) -> Result<Vec<FnvVoiceResult>, FnvVoiceError> {
    process_voice_manifest_with_progress(manifest_path, options, &|_, _, _| {})
}

/// [`process_voice_manifest`], calling `progress(done, total, target)` after each generated line.
pub fn process_voice_manifest_with_progress(
    manifest_path: &Path,
    options: &ProcessOptions<'_>,
    progress: &(dyn Fn(usize, usize, &Path) + Sync),
) -> Result<Vec<FnvVoiceResult>, FnvVoiceError> {
    let manifest = FnvVoiceManifest::load(manifest_path)?;
    validate_manifest_targets(&manifest, options.target_plugin)?;
    let mut results: Vec<Option<FnvVoiceResult>> = vec![None; manifest.entries.len()];
    let mut pending: Vec<PendingVoice> = Vec::new();
    let mut directory_cache = DirectoryCache::default();
    let output_root = resolve(&options.output_mod_dir.join("data"));
    // Each target is canonicalized (a file open on Windows) on the workers: serially, 61k lines took minutes.
    let (target_paths, existing_valid): (Vec<PathBuf>, Vec<Option<bool>>) = {
        use rayon::prelude::*;
        let check = || {
            manifest
                .entries
                .par_iter()
                .map(|entry| output_path(&output_root, &entry.target_path).map(|path| {
                    let valid = source_vfs::exists(&path).then(|| is_valid_fuz(&path));
                    (path, valid)
                }))
                .collect::<Result<Vec<_>, _>>()
        };
        mk_core::worker_pool::install(Some(options.workers), check).map_err(|error| FnvVoiceError::Value(format!("voice worker pool: {error}")))??.into_iter().unzip()
    };
    for ((index, entry), target_path) in manifest.entries.iter().enumerate().zip(target_paths) {
        let mut invalid_existing = false;
        if let Some(valid) = existing_valid[index] {
            if valid {
                results[index] = Some(result(entry, VoiceStatus::AlreadyExists, "validated FUZ already exists", None));
                continue;
            }
            invalid_existing = true;
        }
        let (source_path, discovery_error) = find_source_voice_detail(entry, options.source_roots, Some(&mut directory_cache));
        let Some(source_path) = source_path else {
            let detail = discovery_error.unwrap_or_else(|| "source discovery failed".into());
            let status = if detail.contains("source OGG files match") { VoiceStatus::SourceAmbiguous } else { VoiceStatus::SourceUnavailable };
            results[index] = Some(result(entry, status, detail, None));
            continue;
        };
        if entry.transcript.as_deref().is_none_or(|t| t.trim().is_empty()) && source_lip(&source_path).is_none() {
            results[index] = Some(result(entry, VoiceStatus::TranscriptUnavailable, "response transcript is empty", Some(&source_path)));
            continue;
        }
        pending.push(PendingVoice { index, entry: entry.clone(), target_path, source_path, invalid_existing });
    }

    if !pending.is_empty() {
        let generated: Mutex<Vec<(usize, FnvVoiceResult)>> = Mutex::new(Vec::new());
        let next = AtomicUsize::new(0);
        let resample = audio_native::dsp::ResampleMemo::default();
        let worker_count = options.workers.max(1).min(pending.len());
        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| {
                    loop {
                        let position = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = pending.get(position) else { break };
                        let outcome = generate_voice(item, &resample);
                        let done = {
                            let mut generated = generated.lock().unwrap();
                            generated.push((item.index, outcome));
                            generated.len()
                        };
                        progress(done, pending.len(), &item.target_path);
                    }
                });
            }
        });
        for (index, outcome) in generated.into_inner().unwrap() {
            results[index] = Some(outcome);
        }
    }

    let completed: Vec<FnvVoiceResult> = results.into_iter().flatten().collect();
    if completed.len() != manifest.entries.len() {
        return value_error("FNV voice processing produced incomplete result accounting");
    }
    if options.strict && completed.iter().any(|r| !r.status.is_success()) {
        return Err(FnvVoiceError::Processing(completed));
    }
    Ok(completed)
}

pub fn write_voice_processing_report(results: &[FnvVoiceResult], report_path: &Path) -> std::io::Result<()> {
    if let Some(parent) = report_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let payload = serde_json::json!({ "results": results });
    std::fs::write(report_path, serde_json::to_string_pretty(&payload).map_err(std::io::Error::other)? + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> FnvVoiceManifestEntry {
        FnvVoiceManifestEntry::from_json(&serde_json::json!({
            "origin_plugin": "Fallout3.esm", "source_root": "fo3-base", "source_voice_type": "maleadult01",
            "source_info_form_id": "0002A8C1",
            "source_candidates": ["Sound/Voice/Fallout3.esm/maleadult01/0002A8C1_1.ogg", "Sound/Voice/Fallout3.esm/maleadult01/0002A8C1.ogg"],
            "target_plugin": "Out.esm", "target_voice_type_edid": "MaleAdult01", "info_form_id": "015000AA",
            "response_index": 0, "target_path": "Sound/Voice/Out.esm/MaleAdult01/015000AA_1.fuz", "transcript": "Hi.",
        }))
        .unwrap()
    }

    #[test]
    fn source_uses_the_origin_id_and_the_first_root_that_has_it() {
        let tmp = tempfile::tempdir().unwrap();
        let roots: Vec<PathBuf> = ["fnv", "fo3"].iter().map(|name| tmp.path().join(name)).collect();
        for root in &roots {
            let dir = root.join("Sound/Voice/Fallout3.esm/maleadult01");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("q_topic_0002a8c1_1.ogg"), b"").unwrap();
            std::fs::write(dir.join("q_topic_015000aa_1.ogg"), b"").unwrap();
        }
        let source_roots = vec![("fo3-base".to_string(), roots.clone())];
        let found = find_source_voice_detail(&entry(), &source_roots, Some(&mut DirectoryCache::default()));
        let expected = resolve(&roots[0].join("Sound/Voice/Fallout3.esm/maleadult01/q_topic_0002a8c1_1.ogg"));
        assert_eq!(found.0, Some(expected), "{:?}", found.1);
    }

    #[test]
    fn a_wav_line_is_found_unless_an_ogg_has_its_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Sound/Voice/Fallout3.esm/maleadult01");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("q_topic_0002a8c1_1.wav"), b"").unwrap();
        let source_roots = vec![("fo3-base".to_string(), vec![tmp.path().to_path_buf()])];
        let found = find_source_voice_detail(&entry(), &source_roots, None);
        assert_eq!(found.0, Some(resolve(&dir.join("q_topic_0002a8c1_1.wav"))), "{:?}", found.1);
        std::fs::write(dir.join("q_topic_0002a8c1_1.ogg"), b"").unwrap();
        let found = find_source_voice_detail(&entry(), &source_roots, None);
        assert_eq!(found.0, Some(resolve(&dir.join("q_topic_0002a8c1_1.ogg"))), "{:?}", found.1);
    }

    #[test]
    fn one_cache_across_lines_finds_what_each_line_finds_alone() {
        let line = |voice_type: &str, info: &str, response: usize| {
            FnvVoiceManifestEntry::from_json(&serde_json::json!({
                "origin_plugin": "Fallout3.esm", "source_root": "fo3-base", "source_voice_type": voice_type,
                "source_info_form_id": info, "source_candidates": canonical_source_candidates("Fallout3.esm", voice_type, info, response),
                "target_plugin": "Out.esm", "target_voice_type_edid": "MaleAdult01", "info_form_id": "015000AA",
                "response_index": response, "target_path": target_voice_relative_path("Out.esm", "MaleAdult01", "015000AA", response).unwrap(), "transcript": "Hi.",
            }))
            .unwrap()
        };
        let tmp = tempfile::tempdir().unwrap();
        let roots: Vec<PathBuf> = ["dlc", "base"].iter().map(|name| tmp.path().join(name)).collect();
        let write = |root: &Path, voice_type: &str, name: &str| {
            let dir = root.join("Sound/Voice/Fallout3.esm").join(voice_type);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(name), b"").unwrap();
        };
        write(&roots[0], "maleadult01", "q_topic_0002a8c1_1.ogg");
        write(&roots[1], "maleadult01", "q_topic_0002a8c1_2.ogg");
        write(&roots[1], "femaleadult01", "q_topic_0002a8c1_1.ogg");
        write(&roots[1], "femaleadult01", "r_topic_0002a8c1_1.ogg");
        write(&roots[1], "malebadass", "q_topic_0002b000_1.wav");
        let source_roots = vec![("fo3-base".to_string(), roots)];
        let lines = [
            line("maleadult01", "0002A8C1", 0),
            line("maleadult01", "0002A8C1", 1),
            line("femaleadult01", "0002A8C1", 0),
            line("malebadass", "0002B000", 0),
            line("maleadult02", "0002A8C1", 0),
            line("maleadult01", "0002FFFF", 0),
        ];
        let mut cache = DirectoryCache::default();
        for _ in 0..2 {
            for entry in &lines {
                let cached = find_source_voice_detail(entry, &source_roots, Some(&mut cache));
                assert_eq!(cached, find_source_voice_detail(entry, &source_roots, None), "{} {}", entry.source_voice_type, entry.response_index);
            }
        }
        let found: Vec<bool> = lines.iter().map(|entry| find_source_voice_detail(entry, &source_roots, Some(&mut cache)).0.is_some()).collect();
        assert_eq!(found, [true, true, false, true, false, false], "found, found, ambiguous, WAV, no folder, no line");
    }

    /// Every OGG under `B21_LIP_ROOTS` (`;`-separated voice roots): its LIP remapped (timed), the lines
    /// left for lipgen, and lipgen vs remap time on the first `B21_LIP_SAMPLE` lines.
    #[test]
    #[ignore = "reads extracted voice files"]
    fn time_source_lip_remap() {
        let oggs: Vec<PathBuf> = std::env::var("B21_LIP_ROOTS").unwrap().split(';')
            .flat_map(|root| walkdir::WalkDir::new(root).into_iter().flatten())
            .map(|entry| entry.into_path())
            .filter(|path| path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ogg")))
            .collect();
        let start = std::time::Instant::now();
        let without: Vec<&PathBuf> = oggs.iter().filter(|ogg| source_lip(ogg).map(|lip| lip.to_bytes()).is_none()).collect();
        println!("{} OGG, {} remapped in {:.1?}, {} need lipgen: {:?}", oggs.len(), oggs.len() - without.len(), start.elapsed(), without.len(), without.iter().take(10).collect::<Vec<_>>());
        let sample: usize = std::env::var("B21_LIP_SAMPLE").ok().and_then(|n| n.parse().ok()).unwrap_or(50);
        let start = std::time::Instant::now();
        for ogg in oggs.iter().take(sample) {
            let audio = super::super::legacy_music::decode_audio_file(ogg).unwrap();
            let mono: Vec<f32> = audio.samples.chunks_exact(usize::from(audio.channels)).map(|f| f.iter().sum::<f32>() / f.len() as f32).collect();
            lipgen::Generator::shared().generate(&mono, audio.sample_rate, "Line.");
        }
        println!("decode + lipgen: {:.1?} per line", start.elapsed() / sample as u32);
    }

    /// Per-stage cost of `generate_voice` on the first `B21_VOICE_SAMPLE` OGGs under `B21_VOICE_ROOT`.
    #[test]
    #[ignore = "reads extracted voice files"]
    fn time_voice_stages() {
        use std::time::{Duration, Instant};
        let sample: usize = std::env::var("B21_VOICE_SAMPLE").ok().and_then(|n| n.parse().ok()).unwrap_or(200);
        let mut oggs: Vec<PathBuf> = walkdir::WalkDir::new(std::env::var("B21_VOICE_ROOT").unwrap())
            .into_iter()
            .flatten()
            .map(|entry| entry.into_path())
            .filter(|path| path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ogg")))
            .collect();
        oggs.sort();
        let step = (oggs.len() / sample).max(1);
        let oggs: Vec<PathBuf> = oggs.into_iter().step_by(step).take(sample).collect();
        let dir = tempfile::tempdir().unwrap();
        let mut t = [Duration::ZERO; 5];
        let mut lipgen = 0;
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut lengths: Vec<(u32, usize)> = Vec::new();
        let memo = audio_native::dsp::ResampleMemo::default();
        for ogg in &oggs {
            let wav = dir.path().join("a.wav");
            let s = Instant::now();
            let (mono, rate) = write_voice_wav(ogg, &wav).unwrap();
            t[0] += s.elapsed();
            lengths.push((rate, mono.len()));
            let s = Instant::now();
            let lip = source_lip(ogg);
            t[1] += s.elapsed();
            if lip.is_none() {
                lipgen += 1;
                let s = Instant::now();
                lipgen::Generator::shared().generate(&mono, rate, "Line of dialogue.");
                t[2] += s.elapsed();
            }
            let s = Instant::now();
            std::hint::black_box(memo.resample(&mono, rate, 44_100));
            t[4] += s.elapsed();
            let s = Instant::now();
            assert!(audio_native::release::create_xwm_shared(&wav.to_string_lossy(), &dir.path().join("a.xwm").to_string_lossy(), Some(32_000), Some(&memo)));
            t[3] += s.elapsed();
            for byte in source_vfs::read(dir.path().join("a.xwm")).unwrap() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
            }
        }
        println!("xwm bytes fnv1a {hash:#018x}");
        let mut seconds: Vec<f64> = lengths.iter().map(|&(rate, len)| len as f64 / f64::from(rate)).collect();
        seconds.sort_by(f64::total_cmp);
        let rates: std::collections::BTreeMap<u32, usize> = lengths.iter().fold(Default::default(), |mut m, &(rate, _)| {
            *m.entry(rate).or_default() += 1;
            m
        });
        println!("rates {rates:?}; seconds mean {:.2} p50 {:.2} p95 {:.2} max {:.2}", seconds.iter().sum::<f64>() / seconds.len() as f64, seconds[seconds.len() / 2], seconds[seconds.len() * 95 / 100], seconds[seconds.len() - 1]);
        let n = oggs.len() as u32;
        println!(
            "{n} lines: decode+wav {:.1?} | lip remap {:.1?} | lipgen {:.1?} ({lipgen} lines) | xwm {:.1?}, of which resample {:.1?} (per line)",
            t[0] / n, t[1] / n, t[2] / lipgen.max(1), t[3] / n, t[4] / n
        );
    }

    #[test]
    fn fuz_check_reads_only_the_lip_and_matches_a_whole_file_check() {
        use audio_native::lip::{FO4_TARGETS, LEGACY_KIND, LEGACY_TARGETS, Lip, MODIFIER_CHANNELS, TARGETED_KIND, build_fuz};
        let whole_file = |path: &Path| {
            source_vfs::read(path).is_ok_and(|bytes| {
                audio_native::lip::fuz_lip(&bytes).and_then(|lip| Lip::parse(lip).ok()).is_some_and(|lip| lip.is_fo4_layout())
            })
        };
        let lip = |kind, targets| {
            Lip { kind, first_frame: 0, targets, frames: 2, weights: vec![0.25; 2 * (targets as usize + MODIFIER_CHANNELS)] }.to_bytes()
        };
        let fo4 = build_fuz(&lip(TARGETED_KIND, FO4_TARGETS), &[7; 4096]);
        let cases: Vec<(&str, Vec<u8>, bool)> = vec![
            ("fo4.fuz", fo4.clone(), true),
            ("legacy.fuz", build_fuz(&lip(LEGACY_KIND, LEGACY_TARGETS), &[7; 64]), false),
            ("audio_only.fuz", build_fuz(&[], &[7; 64]), false),
            ("truncated_lip.fuz", fo4[..40].to_vec(), false),
            ("short.fuz", b"FUZE".to_vec(), false),
            ("not_fuz.fuz", b"RIFF0000WAVEfmt ".to_vec(), false),
        ];
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes, expected) in cases {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(is_valid_fuz(&path), expected, "{name}");
            assert_eq!(is_valid_fuz(&path), whole_file(&path), "{name}");
        }
        assert!(!is_valid_fuz(&dir.path().join("missing.fuz")));
    }
}
