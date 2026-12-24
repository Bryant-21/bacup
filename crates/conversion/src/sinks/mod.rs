//! Output sinks: Ba2ShardWriter (BA2 spills, finalized at join), LooseSink (the loose tree) and TerrainSidecarSink
//! (Terrain/*.btd4, never packed), attached per run via ConversionRun.output_sink.

use conv_core::error::ConversionError;
pub mod ba2;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub use ba2::Ba2ShardWriter;
use ba2::PreparedBa2Batch;
use serde::Serialize;

/// Mirror of build/archive_plan.py::classify_archive_family; keep in lockstep (a Python cross-language test pins
/// both over the same fixture list).
pub fn classify_family(relative_path: &str) -> &'static str {
    let normalized = relative_path.replace('\\', "/");
    let normalized = normalized.trim_start_matches('/');
    let mut lower = normalized.to_ascii_lowercase();
    {
        let parts: Vec<&str> = lower.split('/').collect();
        if parts.first() == Some(&"data") {
            lower = parts[1..].join("/");
        }
    }
    let parts: Vec<&str> = if lower.is_empty() {
        Vec::new()
    } else {
        lower.split('/').collect()
    };
    let suffix = path_suffix(&lower);
    let first = parts.first().copied().unwrap_or("");

    if first == "textures" {
        return "Textures";
    }
    if first == "interface" {
        return "Interface";
    }
    if first == "materials" || matches!(suffix, ".bgsm" | ".bgem") {
        return "Materials";
    }
    if first == "strings" || matches!(suffix, ".strings" | ".dlstrings" | ".ilstrings") {
        return "Strings";
    }
    if matches!(first, "sound" | "music") || matches!(suffix, ".xwm" | ".wav") {
        return "Sounds";
    }
    if suffix == ".hkx" || parts.contains(&"animations") {
        return "Animations";
    }
    if first == "scripts" || matches!(suffix, ".pex" | ".psc") {
        return "Scripts";
    }
    if matches!(suffix, ".bto" | ".btr") {
        return "LOD";
    }
    if first == "meshes" || suffix == ".nif" {
        return "Meshes";
    }
    "Main"
}

/// pathlib `Path.suffix` semantics on the final component: the last '.' segment, empty for leading-dot-only or trailing-dot names.
fn path_suffix(lower: &str) -> &str {
    let name = lower.rsplit('/').next().unwrap_or("");
    match name.rfind('.') {
        Some(i) if i > 0 && i < name.len() - 1 => &name[i..],
        _ => "",
    }
}

/// Terrain sidecars (and anything outside data/ semantics) must never reach the BA2 sink.
fn rejected_by_ba2(rel: &str) -> bool {
    let normalized = rel.replace('\\', "/");
    let lower = normalized.trim_start_matches('/').to_ascii_lowercase();
    let mut parts = lower.split('/');
    let first = parts.next().unwrap_or("");
    let first = if first == "data" {
        parts.next().unwrap_or("")
    } else {
        first
    };
    first == "terrain" || lower.ends_with(".btd4")
}

pub struct LooseSink {
    pub enabled: bool,
    pub mod_root: PathBuf,
}

#[derive(Default)]
pub struct TerrainSidecarSink {
    /// Mod-root-relative sidecar paths (Terrain/<EDID>.btd4) registered after the terrain phase for the manifest and deploy step. Never packed.
    pub sidecars: Mutex<Vec<String>>,
}

impl TerrainSidecarSink {
    pub fn register(&self, rel: &str) {
        let mut guard = self.sidecars.lock().expect("sidecars mutex poisoned");
        if !guard.iter().any(|s| s == rel) {
            guard.push(rel.to_string());
        }
    }

    pub fn list(&self) -> Vec<String> {
        self.sidecars
            .lock()
            .expect("sidecars mutex poisoned")
            .clone()
    }
}

pub struct SinkSet {
    pub ba2: Option<Ba2ShardWriter>,
    pub loose: LooseSink,
    pub terrain: TerrainSidecarSink,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SinkBatchFileReceipt {
    pub relative_path: String,
    pub byte_len: usize,
    pub blake3: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SinkBatchReceipt {
    pub file_count: usize,
    pub loose_file_count: usize,
    pub ba2_entry_count: usize,
    pub files: Vec<SinkBatchFileReceipt>,
}

impl SinkBatchReceipt {
    pub fn canonical_json(&self) -> Result<String, ConversionError> {
        serde_json::to_string(self)
            .map_err(|error| ConversionError::context(format!("failed to serialize sink batch receipt: {error}"), error))
    }
}

struct FrozenSinkFile {
    relative_path: String,
    bytes: Vec<u8>,
}

pub struct PreparedSinkBatch<'sink> {
    sink: &'sink SinkSet,
    ba2: Option<PreparedBa2Batch>,
    receipt: SinkBatchReceipt,
}

impl PreparedSinkBatch<'_> {
    pub fn receipt(&self) -> &SinkBatchReceipt {
        &self.receipt
    }

    pub fn commit(self) -> Result<SinkBatchReceipt, ConversionError> {
        self.commit_inner(false)
    }

    fn commit_inner(self, fail_after_gnrl: bool) -> Result<SinkBatchReceipt, ConversionError> {
        if self.sink.loose.enabled {
            use rayon::prelude::*;
            self.receipt.files.par_iter().try_for_each(|file| {
                let published = self
                    .sink
                    .loose
                    .mod_root
                    .join("data")
                    .join(&file.relative_path);
                let bytes = source_vfs::read(&published).map_err(|error| {
                    format!(
                        "prepared sink batch loose file is not published at {}: {error}",
                        published.display()
                    )
                })?;
                let actual_blake3 = blake3::hash(&bytes).to_hex();
                if bytes.len() != file.byte_len || actual_blake3.as_str() != file.blake3.as_str() {
                    return Err(ConversionError::InvalidData(format!(
                        "prepared sink batch loose file changed before commit: {}",
                        published.display()
                    )));
                }
                Ok(())
            })?;
        }
        if let Some(batch) = self.ba2 {
            #[cfg(test)]
            if fail_after_gnrl {
                self.sink
                    .ba2
                    .as_ref()
                    .expect("prepared BA2 sink")
                    .commit_prepared_batch_with_failure(batch)?;
                unreachable!("injected BA2 failure must return an error");
            }
            #[cfg(not(test))]
            let _ = fail_after_gnrl;
            let ba2 = self.sink.ba2.as_ref().expect("prepared BA2 sink");
            ba2.commit_prepared_batch(batch)?;
            if self.sink.loose.enabled {
                for file in &self.receipt.files {
                    ba2.note_loose(&file.relative_path, &self.sink.loose.mod_root.join("data").join(&file.relative_path));
                }
            }
        }
        Ok(self.receipt)
    }

    #[cfg(test)]
    fn commit_with_ba2_failure(self) -> Result<SinkBatchReceipt, ConversionError> {
        self.commit_inner(true)
    }
}

impl SinkSet {
    /// The phase-side write choke point. `rel` is data-relative ("Meshes/a.nif"). Writes loose (when enabled) and
    /// appends to the BA2 spill. Either half failing is an item failure for the caller to count.
    pub fn write_asset(&self, rel: &str, bytes: &[u8]) -> Result<(), ConversionError> {
        if let Some(ba2) = self.ba2.as_ref().filter(|ba2| ba2.streams(rel)) {
            return ba2.add_bytes_replacing(rel, bytes).map(|_| ());
        }
        // Stream mode keeps non-streamed files loose only; the pack join appends them (loose wins).
        let stream_mode = self.ba2.as_ref().is_some_and(|ba2| ba2.is_stream_mode());
        let dst = self.loose.mod_root.join("data").join(rel);
        if self.loose.enabled || stream_mode {
            regen_core::sink::write_creating_parent(&dst, bytes).map_err(|e| ConversionError::context(format!("loose write: {e}"), e))?;
        }
        if let Some(ba2) = self.ba2.as_ref().filter(|_| !stream_mode) {
            // Last-wins like the loose tree, so a second write keeps the spill equal to the file.
            ba2.add_bytes_replacing(rel, bytes)?;
            if self.loose.enabled {
                ba2.note_loose(rel, &dst);
            }
        }
        Ok(())
    }

    /// Registers an already-on-disk loose output with the BA2 spill (the skip-existing / loose-artifact route).
    pub fn add_existing_file(&self, rel: &str, abs: &Path) -> Result<bool, ConversionError> {
        match &self.ba2 {
            Some(ba2) if ba2.is_stream_mode() => {
                if !ba2.streams(rel) {
                    return Ok(false);
                }
                ba2.add_file_replacing(rel, abs)?;
                std::fs::remove_file(abs)
                    .map_err(|e| ConversionError::context(format!("remove streamed loose {}: {e}", abs.display()), e))?;
                Ok(true)
            }
            Some(ba2) => {
                if ba2.is_fresh(rel, abs) {
                    return Ok(false);
                }
                let added = ba2.add_file_replacing(rel, abs)?;
                ba2.note_loose(rel, abs);
                Ok(added)
            }
            None => Ok(false),
        }
    }

    pub fn add_existing_files(&self, files: &[(&str, &Path)]) -> Result<(), ConversionError> {
        match &self.ba2 {
            Some(ba2) if ba2.is_stream_mode() => {
                let streamed: Vec<_> = files.iter().copied().filter(|(rel, _)| ba2.streams(rel)).collect();
                ba2.add_files_replacing(&streamed)?;
                for (_, abs) in streamed {
                    std::fs::remove_file(abs)
                        .map_err(|e| ConversionError::context(format!("remove streamed loose {}: {e}", abs.display()), e))?;
                }
            }
            Some(ba2) => {
                let stale: Vec<_> = files.iter().copied().filter(|(rel, abs)| !ba2.is_fresh(rel, abs)).collect();
                ba2.add_files_replacing(&stale)?;
                for (rel, abs) in stale {
                    ba2.note_loose(rel, abs);
                }
            }
            None => {}
        }
        Ok(())
    }

    pub fn has_streamed(&self, rel: &str) -> bool {
        self.ba2
            .as_ref()
            .is_some_and(|ba2| ba2.is_stream_mode() && ba2.contains(rel))
    }

    /// Stream mode: archives a pass-through source file directly (no loose copy). Ok(false) = not streamed; the
    /// caller writes loose as usual.
    pub fn stream_source_file(&self, rel: &str, source: &Path) -> Result<bool, ConversionError> {
        match &self.ba2 {
            Some(ba2) if ba2.streams(rel) => ba2.add_file_replacing(rel, source).map(|_| true),
            _ => Ok(false),
        }
    }

    /// Freezes and pre-encodes an already-produced file set without changing the loose tree or the live BA2 spill/index; the caller may promote its batch roots first.
    pub fn prepare_existing_files_batch(
        &self,
        registrations: &[(&str, &Path)],
    ) -> Result<PreparedSinkBatch<'_>, ConversionError> {
        use rayon::prelude::*;
        let mut files = Vec::with_capacity(registrations.len());
        let mut seen = std::collections::BTreeSet::new();
        for (relative_path, absolute_path) in registrations {
            let relative_path = normalize_sink_relative_path(relative_path)?;
            let key = relative_path.to_ascii_lowercase();
            if !seen.insert(key) {
                return Err(ConversionError::Conflict(format!(
                    "duplicate relative path in prepared sink batch: {relative_path}"
                )));
            }
            files.push((relative_path, *absolute_path));
        }
        files.sort_by(|left, right| left.0.bytes().map(|b| b.to_ascii_lowercase()).cmp(right.0.bytes().map(|b| b.to_ascii_lowercase())));
        let read = |absolute_path: &Path| {
            source_vfs::read(absolute_path).map_err(|error| {
                ConversionError::from(format!(
                    "read prepared sink batch file {}: {error}",
                    absolute_path.display()
                ))
            })
        };
        let receipt = |relative_path: &str, bytes: &[u8]| SinkBatchFileReceipt {
            relative_path: relative_path.to_string(),
            byte_len: bytes.len(),
            blake3: blake3::hash(bytes).to_hex().to_string(),
        };

        // Stream mode packs these loose files at the join; without a BA2 batch each file is only hashed, not kept in memory.
        let (ba2, receipt_files) = match self.ba2.as_ref().filter(|ba2| !ba2.is_stream_mode()) {
            Some(ba2) => {
                let frozen = files
                    .par_iter()
                    .map(|(relative_path, absolute_path)| {
                        Ok(FrozenSinkFile { relative_path: relative_path.clone(), bytes: read(absolute_path)? })
                    })
                    .collect::<Result<Vec<_>, ConversionError>>()?;
                let ba2_entries = frozen
                    .iter()
                    .map(|file| (file.relative_path.as_str(), file.bytes.as_slice()))
                    .collect::<Vec<_>>();
                let prepared = ba2.prepare_bytes_batch(&ba2_entries)?;
                let receipts = frozen.par_iter().map(|file| receipt(&file.relative_path, &file.bytes)).collect::<Vec<_>>();
                (Some(prepared), receipts)
            }
            None => (
                None,
                files
                    .par_iter()
                    .map(|(relative_path, absolute_path)| Ok(receipt(relative_path, &read(absolute_path)?)))
                    .collect::<Result<Vec<_>, ConversionError>>()?,
            ),
        };
        let file_count = receipt_files.len();
        let ba2_batched = ba2.is_some();
        Ok(PreparedSinkBatch {
            sink: self,
            ba2,
            receipt: SinkBatchReceipt {
                file_count,
                loose_file_count: if self.loose.enabled { file_count } else { 0 },
                ba2_entry_count: if ba2_batched { file_count } else { 0 },
                files: receipt_files,
            },
        })
    }
}

/// The run's BA2 side as `regen_core::Sink`'s archive policy: stream mode archives its stream prefixes only; spill mode
/// keeps every file loose and archives it too.
impl regen_core::ArchiveSink for SinkSet {
    fn placement(&self, at: &regen_core::DataPath) -> regen_core::Placement {
        use regen_core::Placement;
        match &self.ba2 {
            Some(ba2) if ba2.streams(at.as_str()) => Placement::Archive,
            Some(ba2) if !ba2.is_stream_mode() => Placement::Both,
            _ => Placement::Loose,
        }
    }

    // Spill mode ("Both") stamps the loose copy the sink wrote first, so the pack join does not read the file back.
    fn add_file(&self, at: &regen_core::DataPath, file: &Path) -> Result<(), regen_core::BoxError> {
        let ba2 = self.ba2.as_ref().ok_or(ConversionError::InvalidData("sink has no BA2 writer".into()))?;
        if ba2.is_stream_mode() {
            return ba2.add_file_replacing(at.as_str(), file).map(|_| ()).map_err(Into::into);
        }
        if ba2.add_file(at.as_str(), file)? {
            ba2.note_loose(at.as_str(), file);
        }
        Ok(())
    }

    fn add_bytes(&self, at: &regen_core::DataPath, bytes: &[u8]) -> Result<(), regen_core::BoxError> {
        let ba2 = self.ba2.as_ref().ok_or(ConversionError::InvalidData("sink has no BA2 writer".into()))?;
        if ba2.is_stream_mode() {
            return ba2.add_bytes_replacing(at.as_str(), bytes).map(|_| ()).map_err(Into::into);
        }
        if ba2.add_bytes(at.as_str(), bytes)? {
            ba2.note_loose(at.as_str(), &self.loose.mod_root.join("data").join(at.as_str()));
        }
        Ok(())
    }

    fn replace_bytes(&self, at: &regen_core::DataPath, bytes: &[u8]) -> Result<(), regen_core::BoxError> {
        let ba2 = self.ba2.as_ref().ok_or(ConversionError::InvalidData("sink has no BA2 writer".into()))?;
        ba2.add_bytes_replacing(at.as_str(), bytes)?;
        if !ba2.is_stream_mode() {
            ba2.note_loose(at.as_str(), &self.loose.mod_root.join("data").join(at.as_str()));
        }
        Ok(())
    }
}

fn normalize_sink_relative_path(path: &str) -> Result<String, ConversionError> {
    let trimmed = path.trim();
    let rooted = trimmed.starts_with('/') || trimmed.starts_with('\\');
    let normalized = trimmed
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string();
    if rooted
        || normalized.is_empty()
        || normalized.contains(':')
        || normalized
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return Err(ConversionError::InvalidData(format!("unsafe sink relative path: {path}")));
    }
    Ok(normalized)
}

/// A None sink is byte-for-byte the legacy create_dir_all + fs::write; Some goes through the SinkSet choke point.
pub fn sink_write_or_fs(
    sink: Option<&Arc<SinkSet>>,
    abs_dst: &Path,
    data_rel: &str,
    bytes: &[u8],
) -> Result<(), ConversionError> {
    match sink {
        None => {
            if let Some(parent) = abs_dst.parent() {
                std::fs::create_dir_all(parent).map_err(|e| ConversionError::context(format!("mkdir: {e}"), e))?;
            }
            std::fs::write(abs_dst, bytes).map_err(|e| ConversionError::context(format!("write: {e}"), e))
        }
        Some(s) => s.write_asset(data_rel, bytes),
    }
}

static NEXT_SINK_ID: AtomicU64 = AtomicU64::new(1);

pub fn sink_registry() -> &'static Mutex<HashMap<u64, Arc<SinkSet>>> {
    static SINKS: OnceLock<Mutex<HashMap<u64, Arc<SinkSet>>>> = OnceLock::new();
    SINKS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn register_sink(sink: SinkSet) -> u64 {
    let id = NEXT_SINK_ID.fetch_add(1, Ordering::Relaxed);
    sink_registry()
        .lock()
        .expect("sink registry mutex poisoned")
        .insert(id, Arc::new(sink));
    id
}

pub fn sink_handle(id: u64) -> Result<Arc<SinkSet>, ConversionError> {
    sink_registry()
        .lock()
        .expect("sink registry mutex poisoned")
        .get(&id)
        .cloned()
        .ok_or_else(|| ConversionError::InvalidData(format!("unknown sink id: {id}")))
}

pub fn drop_sink(id: u64) -> Result<(), ConversionError> {
    sink_registry()
        .lock()
        .expect("sink registry mutex poisoned")
        .remove(&id)
        .map(|_| ())
        .ok_or_else(|| ConversionError::InvalidData(format!("unknown sink id: {id}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sink_set_write_dedup_and_terrain_rejection() {
        let tmp = std::env::temp_dir().join(format!(
            "sinks-mod-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mod_root = tmp.join("mod");
        let spill_dir = tmp.join("spill");
        let sink = SinkSet {
            ba2: Some(Ba2ShardWriter::new(spill_dir.clone()).unwrap()),
            loose: LooseSink {
                enabled: true,
                mod_root: mod_root.clone(),
            },
            terrain: TerrainSidecarSink::default(),
        };

        sink.write_asset("Meshes/a.nif", b"nif bytes").unwrap();
        let loose = mod_root.join("data").join("Meshes").join("a.nif");
        assert!(loose.is_file(), "loose file missing");
        assert_eq!(source_vfs::read(&loose).unwrap(), b"nif bytes");

        let ba2 = sink.ba2.as_ref().unwrap();
        assert!(!ba2.add_bytes("Meshes/a.nif", b"other").unwrap());
        let streamed = ba2.streamed_rel_paths();
        assert_eq!(streamed, vec!["meshes/a.nif".to_string()]);

        let err = ba2.add_bytes("Terrain/APPALACHIA.btd4", b"x").unwrap_err();
        assert!(err.to_string().contains("never packed"), "got: {err}");
        let err2 = sink.write_asset("Terrain/APPALACHIA.btd4", b"x");
        assert!(err2.is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepared_existing_batch_is_invisible_until_loose_and_ba2_commit() {
        let temp = tempfile::tempdir().unwrap();
        let mod_root = temp.path().join("mod");
        let staged = temp.path().join("staged");
        std::fs::create_dir_all(&staged).unwrap();
        let body = staged.join("body.nif");
        let skeleton = staged.join("skeleton.hkx");
        std::fs::write(&body, b"body").unwrap();
        std::fs::write(&skeleton, b"skeleton").unwrap();
        let sink = SinkSet {
            ba2: Some(Ba2ShardWriter::new(temp.path().join("spill")).unwrap()),
            loose: LooseSink {
                enabled: true,
                mod_root: mod_root.clone(),
            },
            terrain: TerrainSidecarSink::default(),
        };
        let registrations = [
            ("Meshes/Actors/Wolf/body.nif", body.as_path()),
            ("Meshes/Actors/Wolf/skeleton.hkx", skeleton.as_path()),
        ];

        let prepared = sink.prepare_existing_files_batch(&registrations).unwrap();
        assert_eq!(prepared.receipt().file_count, 2);
        assert_eq!(prepared.receipt().loose_file_count, 2);
        assert_eq!(prepared.receipt().ba2_entry_count, 2);
        assert_eq!(sink.ba2.as_ref().unwrap().entry_count(), 0);
        assert!(!mod_root.join("data/Meshes/Actors/Wolf/body.nif").exists());

        for (relative, source) in registrations {
            let destination = mod_root.join("data").join(relative);
            std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
            source_vfs::copy(source, destination).unwrap();
        }
        let receipt = prepared.commit().unwrap();
        assert_eq!(receipt.file_count, 2);
        assert_eq!(
            sink.ba2.as_ref().unwrap().streamed_rel_paths(),
            vec![
                "meshes/actors/wolf/body.nif".to_string(),
                "meshes/actors/wolf/skeleton.hkx".to_string(),
            ]
        );
        assert!(receipt.canonical_json().unwrap().contains("blake3"));
    }

    #[test]
    fn prepared_batch_receipt_is_the_same_with_and_without_ba2() {
        let temp = tempfile::tempdir().unwrap();
        let staged = temp.path().join("staged");
        std::fs::create_dir_all(&staged).unwrap();
        let files = (0..40u32)
            .map(|index| {
                let path = staged.join(format!("{index}.nif"));
                std::fs::write(&path, format!("payload {index}").repeat(index as usize + 1)).unwrap();
                (format!("Meshes/Actors/Z{}/{index}.nif", 40 - index), path)
            })
            .collect::<Vec<_>>();
        let registrations = files.iter().map(|(relative, path)| (relative.as_str(), path.as_path())).collect::<Vec<_>>();
        let sink = |ba2: Option<Ba2ShardWriter>| SinkSet {
            ba2,
            loose: LooseSink { enabled: true, mod_root: temp.path().join("mod") },
            terrain: TerrainSidecarSink::default(),
        };
        let with_ba2 = sink(Some(Ba2ShardWriter::new(temp.path().join("spill")).unwrap()));
        let without_ba2 = sink(None);
        let encoded = with_ba2.prepare_existing_files_batch(&registrations).unwrap();
        let hashed = without_ba2.prepare_existing_files_batch(&registrations).unwrap();
        assert_eq!(encoded.receipt().files, hashed.receipt().files);
        let mut sorted = encoded.receipt().files.iter().map(|file| file.relative_path.to_ascii_lowercase()).collect::<Vec<_>>();
        let order = sorted.clone();
        sorted.sort();
        assert_eq!(order, sorted);
    }

    #[test]
    fn changed_loose_file_aborts_prepared_batch_without_ba2_entries() {
        let temp = tempfile::tempdir().unwrap();
        let mod_root = temp.path().join("mod");
        let staged = temp.path().join("body.nif");
        std::fs::write(&staged, b"staged").unwrap();
        let sink = SinkSet {
            ba2: Some(Ba2ShardWriter::new(temp.path().join("spill")).unwrap()),
            loose: LooseSink {
                enabled: true,
                mod_root: mod_root.clone(),
            },
            terrain: TerrainSidecarSink::default(),
        };
        let prepared = sink
            .prepare_existing_files_batch(&[("Meshes/Actors/Wolf/body.nif", staged.as_path())])
            .unwrap();
        let published = mod_root.join("data/Meshes/Actors/Wolf/body.nif");
        std::fs::create_dir_all(published.parent().unwrap()).unwrap();
        std::fs::write(&published, b"changed").unwrap();

        let error = prepared.commit().unwrap_err();
        assert!(error.to_string().contains("changed before commit"), "got: {error}");
        assert_eq!(sink.ba2.as_ref().unwrap().entry_count(), 0);
    }

    #[test]
    fn injected_ba2_batch_failure_restores_spill_and_index() {
        let temp = tempfile::tempdir().unwrap();
        let staged = temp.path().join("body.nif");
        std::fs::write(&staged, b"staged").unwrap();
        let sink = SinkSet {
            ba2: Some(Ba2ShardWriter::new(temp.path().join("spill")).unwrap()),
            loose: LooseSink {
                enabled: false,
                mod_root: temp.path().join("mod"),
            },
            terrain: TerrainSidecarSink::default(),
        };
        let prepared = sink
            .prepare_existing_files_batch(&[("Meshes/Actors/Wolf/body.nif", staged.as_path())])
            .unwrap();

        let error = prepared.commit_with_ba2_failure().unwrap_err();
        assert!(error.to_string().contains("injected BA2 batch failure"), "got: {error}");
        let ba2 = sink.ba2.as_ref().unwrap();
        assert_eq!(ba2.entry_count(), 0);
        assert!(ba2.streamed_rel_paths().is_empty());
        assert_eq!(
            std::fs::metadata(temp.path().join("spill/GNRL.spill"))
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn spill_mode_stamps_every_sink_write_and_sees_later_loose_rewrites() {
        use regen_core::{ArchiveSink, DataPath, JobKey, JobKind, JobRef, Sink};
        let temp = tempfile::tempdir().unwrap();
        let mod_root = temp.path().join("mod");
        let data = mod_root.join("data");
        let set = Arc::new(SinkSet {
            ba2: Some(Ba2ShardWriter::new(temp.path().join("spill")).unwrap()),
            loose: LooseSink { enabled: true, mod_root: mod_root.clone() },
            terrain: TerrainSidecarSink::default(),
        });
        let ba2 = set.ba2.as_ref().unwrap();
        let sink = Sink::new(data.clone(), Some(set.clone() as Arc<dyn ArchiveSink>));
        let by = JobRef { kind: JobKind::Sound, key: JobKey::new(JobKind::Sound, b"job", &[]) };
        let source = temp.path().join("src.xwm");
        std::fs::write(&source, b"xwm").unwrap();

        sink.put(&DataPath::new("Meshes/a.nif").unwrap(), b"nif", by).unwrap();
        sink.put_file(&DataPath::new("Sound/b.xwm").unwrap(), &source, by).unwrap();
        set.write_asset("Meshes/c.nif", b"first").unwrap();
        for rel in ["Meshes/a.nif", "Sound/b.xwm", "Meshes/c.nif"] {
            assert!(ba2.is_fresh(rel, &data.join(rel)), "{rel}: a sink write is packed from the spill");
        }
        assert!(!set.add_existing_file("Meshes/a.nif", &data.join("Meshes/a.nif")).unwrap(), "unchanged: no read");

        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(data.join("Meshes/c.nif"), b"rewritten loose").unwrap();
        assert!(!ba2.is_fresh("Meshes/c.nif", &data.join("Meshes/c.nif")), "a loose rewrite is read back");
        set.write_asset("Meshes/c.nif", b"second").unwrap();
        assert!(ba2.is_fresh("Meshes/c.nif", &data.join("Meshes/c.nif")), "a second sink write replaces the entry");
        std::fs::write(data.join("Meshes/d.nif"), b"post stage").unwrap();
        assert!(!ba2.is_fresh("Meshes/d.nif", &data.join("Meshes/d.nif")), "never added");

        let out = temp.path().join("X - Main.ba2");
        ba2.finalize_archive(&out, false, &["Meshes/c.nif"]).unwrap();
        assert_eq!(bsarchive_native::extract_one_impl(&out, "Meshes/c.nif").unwrap(), b"second");
    }

    #[test]
    fn stream_mode_routes_streamed_prefixes_to_in_place_archives() {
        use bsarchive_native::{extract_one_impl, list_archive_files};
        let temp = tempfile::tempdir().unwrap();
        let mod_root = temp.path().join("mod");
        let main = mod_root.join("X - Main.ba2");
        let textures = mod_root.join("X - Textures.ba2");
        let dds = source_vfs::read(Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../creation-lib-rs/crates/bsarchive/data/fo4_dds_test/Fence006_1K_Roughness.dds"))
        .unwrap();
        let sink = SinkSet {
            ba2: Some(
                Ba2ShardWriter::new_in_place(
                    main.clone(),
                    textures.clone(),
                    64,
                    vec!["Textures/".into(), "sound/".into()],
                    vec!["textures/actors/".into()],
                    false,
                )
                .unwrap(),
            ),
            loose: LooseSink { enabled: true, mod_root: mod_root.clone() },
            terrain: TerrainSidecarSink::default(),
        };
        let data = mod_root.join("data");
        sink.write_asset("Textures/a.dds", &dds).unwrap();
        sink.write_asset("Textures/Actors/face.dds", &dds).unwrap();
        sink.write_asset("Meshes/a.nif", b"nif").unwrap();
        let source = temp.path().join("src.xwm");
        std::fs::write(&source, b"xwm").unwrap();
        assert!(sink.stream_source_file("Sound/fx/a.xwm", &source).unwrap());
        assert!(!sink.stream_source_file("Meshes/b.nif", &source).unwrap());
        std::fs::create_dir_all(data.join("Textures")).unwrap();
        std::fs::write(data.join("Textures/b.dds"), &dds).unwrap();
        assert!(sink.add_existing_file("Textures/b.dds", &data.join("Textures/b.dds")).unwrap());

        assert!(!data.join("Textures/a.dds").exists());
        assert!(!data.join("Textures/b.dds").exists(), "registered streamed file leaves the loose tree");
        assert!(data.join("Textures/Actors/face.dds").is_file());
        assert!(data.join("Meshes/a.nif").is_file());
        assert!(!data.join("Sound").exists());

        sink.ba2.as_ref().unwrap().seal_streamed().unwrap();
        assert_eq!(list_archive_files(&textures).unwrap().len(), 2);
        assert_eq!(extract_one_impl(&main, "Sound/fx/a.xwm").unwrap(), b"xwm");
        // DX10 BA2s rebuild the DDS header on extraction, so compare the payload after the 148-byte header.
        assert_eq!(extract_one_impl(&textures, "Textures/a.dds").unwrap()[148..], dds[148..]);
        sink.write_asset("Textures/late.dds", &dds).unwrap();
        assert!(data.join("Textures/late.dds").is_file());
    }
}
