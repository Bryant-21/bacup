//! Ba2ShardWriter: append-as-complete BA2 spill streaming.
//!
//! Two `bsarchive_native::incremental::IncrementalFo4Writer` spills: DX10 for the Textures family ("fo4dds" archives)
//! and GNRL for every other family ("fo4"). Spills are keyed by format, not family: one spill can feed several shards and
//! one shard can fold several families together.
//!
//! Stream mode (`new_in_place`): the writers are the final `<mod> - Main.ba2` / `<mod> - Textures.ba2`. Only
//! `stream_prefixes` paths are added during conversion; the rest stays loose and is appended at the pack join.
//! `seal_streamed` makes both archives readable for post-wave phases, after which writes go loose until the join reseals.
//! `keep_loose` turns an in-place writer back into spill mode so the join can `publish_archive` the spill itself.

use conv_core::error::ConversionError;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use std::time::SystemTime;
use std::sync::atomic::{AtomicBool, Ordering};

use bsarchive_native::fo4::Version;
use bsarchive_native::incremental::{
    CompressionSettings, Fo4WriterKind, IncrementalFo4Writer, PreparedIncrementalFo4Batch,
};

use super::{classify_family, rejected_by_ba2};

pub struct Ba2ShardWriter {
    spill_dir: PathBuf,
    gnrl: IncrementalFo4Writer,
    dx10: IncrementalFo4Writer,
    /// Shared by single adds (they compress concurrently); exclusive for batch commit/rollback,
    /// finalize and cleanup, which need a quiet spill.
    transaction: RwLock<()>,
    stream: Option<StreamPolicy>,
    /// Spill mode: (size, mtime) of the loose file each entry was taken from, by lowercase rel. The pack join takes an
    /// entry from the spill only while its loose file still has this stamp.
    loose_stamps: Mutex<HashMap<String, LooseStamp>>,
}

type LooseStamp = (u64, SystemTime);

fn loose_stamp(path: &Path) -> Option<LooseStamp> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

fn stamp_key(rel: &str) -> String {
    rel.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase()
}

struct StreamPolicy {
    stream_prefixes: Vec<String>,
    /// Exceptions inside `stream_prefixes` that later phases read or rewrite loose.
    loose_prefixes: Vec<String>,
    sealed: AtomicBool,
}

pub struct PreparedBa2Batch {
    gnrl: PreparedIncrementalFo4Batch,
    dx10: PreparedIncrementalFo4Batch,
}

impl Ba2ShardWriter {
    pub fn new(spill_dir: PathBuf) -> Result<Self, ConversionError> {
        fs::create_dir_all(&spill_dir).map_err(|e| ConversionError::context(format!("spill dir {}: {e}", spill_dir.display()), e))?;
        // Per-format levels come from bsarchive.
        let gnrl = IncrementalFo4Writer::new(
            spill_dir.join("GNRL.spill"),
            Fo4WriterKind::Gnrl,
            CompressionSettings::for_writer_kind(Fo4WriterKind::Gnrl),
        )?;
        let dx10 = IncrementalFo4Writer::new(
            spill_dir.join("DX10.spill"),
            Fo4WriterKind::Dx10,
            CompressionSettings::for_writer_kind(Fo4WriterKind::Dx10),
        )?;
        Ok(Self {
            spill_dir,
            gnrl,
            dx10,
            transaction: RwLock::new(()),
            stream: None,
            loose_stamps: Mutex::new(HashMap::new()),
        })
    }

    pub fn new_in_place(
        gnrl_archive: PathBuf,
        dx10_archive: PathBuf,
        reserved_files: u64,
        stream_prefixes: Vec<String>,
        loose_prefixes: Vec<String>,
        og: bool,
    ) -> Result<Self, ConversionError> {
        // OG runtimes skip any archive whose header version is above 1.
        let version = if og { Version::v1 } else { Version::v8 };
        let spill_dir = gnrl_archive
            .parent()
            .ok_or_else(|| ConversionError::InvalidData(format!("archive path has no parent: {}", gnrl_archive.display())))?
            .to_path_buf();
        fs::create_dir_all(&spill_dir).map_err(|e| ConversionError::context(format!("archive dir {}: {e}", spill_dir.display()), e))?;
        let gnrl = IncrementalFo4Writer::new_in_place(
            gnrl_archive,
            Fo4WriterKind::Gnrl,
            CompressionSettings::for_writer_kind(Fo4WriterKind::Gnrl),
            reserved_files,
            version,
        )?;
        let dx10 = IncrementalFo4Writer::new_in_place(
            dx10_archive,
            Fo4WriterKind::Dx10,
            CompressionSettings::for_writer_kind(Fo4WriterKind::Dx10),
            reserved_files,
            version,
        )?;
        let lower = |prefixes: Vec<String>| -> Vec<String> {
            prefixes
                .into_iter()
                .map(|p| p.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase())
                .collect()
        };
        Ok(Self {
            spill_dir,
            gnrl,
            dx10,
            transaction: RwLock::new(()),
            stream: Some(StreamPolicy {
                stream_prefixes: lower(stream_prefixes),
                loose_prefixes: lower(loose_prefixes),
                sealed: AtomicBool::new(false),
            }),
            loose_stamps: Mutex::new(HashMap::new()),
        })
    }

    pub fn with_lz4_frames(mut self) -> Self {
        self.gnrl = self.gnrl.with_lz4_frames();
        self.dx10 = self.dx10.with_lz4_frames();
        self
    }

    pub fn keep_loose(mut self) -> Self {
        self.stream = None;
        self
    }

    pub fn is_stream_mode(&self) -> bool {
        self.stream.is_some()
    }

    pub fn note_loose(&self, rel: &str, loose: &Path) {
        if let Some(stamp) = loose_stamp(loose) {
            self.loose_stamps.lock().expect("loose stamps poisoned").insert(stamp_key(rel), stamp);
        }
    }

    /// Spill mode: the entry for `rel` still holds the bytes of the loose file at `loose` (same size and mtime), so packing needs no read.
    // shortcut: size + mtime, not content; a same-size rewrite inside one mtime tick would be
    // missed. Switch to the receipt blake3 once every writer goes through the regen_core Sink.
    pub fn is_fresh(&self, rel: &str, loose: &Path) -> bool {
        let stamp = self.loose_stamps.lock().expect("loose stamps poisoned").get(&stamp_key(rel)).copied();
        stamp.is_some() && stamp == loose_stamp(loose)
    }

    pub fn streams(&self, rel: &str) -> bool {
        let Some(policy) = &self.stream else {
            return false;
        };
        if policy.sealed.load(Ordering::Acquire) || rejected_by_ba2(rel) {
            return false;
        }
        let lower = rel.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
        policy.stream_prefixes.iter().any(|p| lower.starts_with(p.as_str()))
            && !policy.loose_prefixes.iter().any(|p| lower.starts_with(p.as_str()))
    }

    /// Last-wins.
    pub fn add_bytes_replacing(&self, rel: &str, bytes: &[u8]) -> Result<bool, ConversionError> {
        let _transaction = self.transaction.read().expect("BA2 transaction poisoned");
        (self.writer_for(rel)?.add_bytes_replacing(rel, bytes)).map_err(ConversionError::external)
    }

    /// Last-wins.
    pub fn add_file_replacing(&self, rel: &str, path: &Path) -> Result<bool, ConversionError> {
        let _transaction = self.transaction.read().expect("BA2 transaction poisoned");
        (self.writer_for(rel)?.add_file_replacing(rel, path)).map_err(ConversionError::external)
    }

    pub fn add_files_replacing(&self, files: &[(&str, &Path)]) -> Result<(), ConversionError> {
        let _transaction = self.transaction.read().expect("BA2 transaction poisoned");
        let (mut gnrl, mut dx10) = (Vec::new(), Vec::new());
        for &file in files {
            if std::ptr::eq(self.writer_for(file.0)?, &self.dx10) { dx10.push(file) } else { gnrl.push(file) }
        }
        self.gnrl.add_files_replacing(&gnrl).map_err(ConversionError::external)?;
        self.dx10.add_files_replacing(&dx10).map_err(ConversionError::external)?;
        Ok(())
    }

    pub fn seal_streamed(&self) -> Result<(), ConversionError> {
        let _transaction = self.transaction.write().expect("BA2 transaction poisoned");
        let policy = self
            .stream
            .as_ref()
            .ok_or_else(|| ConversionError::InvalidData("seal_streamed requires stream mode".to_string()))?;
        policy.sealed.store(true, Ordering::Release);
        for writer in [&self.gnrl, &self.dx10] {
            let rels = writer.rel_paths();
            let refs: Vec<&str> = rels.iter().map(String::as_str).collect();
            writer.seal(&refs)?;
        }
        Ok(())
    }

    pub fn seal_archive(
        &self,
        texture_archive: bool,
        ordered_rels: &[&str],
    ) -> Result<PathBuf, ConversionError> {
        let _transaction = self.transaction.write().expect("BA2 transaction poisoned");
        let writer = if texture_archive { &self.dx10 } else { &self.gnrl };
        writer.seal(ordered_rels)?;
        Ok(writer.spill_path().to_path_buf())
    }

    /// The only archive of its kind: make the in-place spill itself that archive; returns its
    /// unused bytes. `None`: not possible, use `finalize_archive_with`.
    pub fn publish_archive(
        &self,
        output: &Path,
        texture_archive: bool,
        ordered_rels: &[&str],
    ) -> Result<Option<u64>, ConversionError> {
        let _transaction = self.transaction.write().expect("BA2 transaction poisoned");
        let writer = if texture_archive { &self.dx10 } else { &self.gnrl };
        writer.publish(output, ordered_rels).map_err(ConversionError::external)
    }

    fn writer_for(&self, rel: &str) -> Result<&IncrementalFo4Writer, ConversionError> {
        if rejected_by_ba2(rel) {
            return Err(ConversionError::InvalidData(format!(
                "terrain sidecars are never packed (BA2 sink rejects {rel})"
            )));
        }
        Ok(if classify_family(rel) == "Textures" {
            &self.dx10
        } else {
            &self.gnrl
        })
    }

    /// First-wins; Ok(false) = already streamed.
    pub fn add_bytes(&self, rel: &str, bytes: &[u8]) -> Result<bool, ConversionError> {
        let _transaction = self.transaction.read().expect("BA2 transaction poisoned");
        (self.writer_for(rel)?.add_bytes(rel, bytes)).map_err(ConversionError::external)
    }

    /// First-wins; Ok(false) = already streamed.
    pub fn add_file(&self, rel: &str, path: &Path) -> Result<bool, ConversionError> {
        let _transaction = self.transaction.read().expect("BA2 transaction poisoned");
        (self.writer_for(rel)?.add_file(rel, path)).map_err(ConversionError::external)
    }

    pub fn prepare_bytes_batch(
        &self,
        entries: &[(&str, &[u8])],
    ) -> Result<PreparedBa2Batch, ConversionError> {
        let _transaction = self.transaction.read().expect("BA2 transaction poisoned");
        let mut gnrl = Vec::new();
        let mut dx10 = Vec::new();
        for &(rel, bytes) in entries {
            self.writer_for(rel)?;
            let entry = (rel, bytes);
            if classify_family(rel) == "Textures" {
                dx10.push(entry);
            } else {
                gnrl.push(entry);
            }
        }
        Ok(PreparedBa2Batch {
            gnrl: self.gnrl.prepare_bytes_batch(&gnrl)?,
            dx10: self.dx10.prepare_bytes_batch(&dx10)?,
        })
    }

    pub fn commit_prepared_batch(&self, batch: PreparedBa2Batch) -> Result<(), ConversionError> {
        self.commit_prepared_batch_inner(batch, false)
    }

    fn commit_prepared_batch_inner(
        &self,
        batch: PreparedBa2Batch,
        fail_after_gnrl: bool,
    ) -> Result<(), ConversionError> {
        let _transaction = self.transaction.write().expect("BA2 transaction poisoned");
        let gnrl = self.gnrl.commit_prepared_batch(batch.gnrl)?;
        if fail_after_gnrl {
            self.gnrl.rollback_committed_batch(gnrl)?;
            return Err(ConversionError::InvalidData("injected BA2 batch failure after GNRL commit".to_string()));
        }
        if let Err(error) = self.dx10.commit_prepared_batch(batch.dx10) {
            return match self.gnrl.rollback_committed_batch(gnrl) {
                Ok(()) => Err((error).into()),
                Err(rollback) => Err(ConversionError::InvalidData(format!("{error}; GNRL batch rollback failed: {rollback}"))),
            };
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn commit_prepared_batch_with_failure(
        &self,
        batch: PreparedBa2Batch,
    ) -> Result<(), ConversionError> {
        self.commit_prepared_batch_inner(batch, true)
    }

    pub fn contains(&self, rel: &str) -> bool {
        let _transaction = self.transaction.read().expect("BA2 transaction poisoned");
        if rejected_by_ba2(rel) {
            return false;
        }
        if classify_family(rel) == "Textures" {
            self.dx10.contains(rel)
        } else {
            self.gnrl.contains(rel)
        }
    }

    pub fn streamed_rel_paths(&self) -> Vec<String> {
        let _transaction = self.transaction.read().expect("BA2 transaction poisoned");
        let mut out = self.gnrl.rel_paths();
        out.extend(self.dx10.rel_paths());
        out.sort_unstable();
        out
    }

    /// (case-preserved rel, unpacked size) for every streamed entry.
    pub fn streamed_entries(&self) -> Vec<(String, u64)> {
        let _transaction = self.transaction.read().expect("BA2 transaction poisoned");
        let mut out = self.gnrl.entry_sizes();
        out.extend(self.dx10.entry_sizes());
        out
    }

    pub fn entry_count(&self) -> usize {
        let _transaction = self.transaction.read().expect("BA2 transaction poisoned");
        self.gnrl.entry_count() + self.dx10.entry_count()
    }

    pub fn finalize_archive(&self, output: &Path, texture_archive: bool, ordered_rels: &[&str]) -> Result<(), ConversionError> {
        self.finalize_archive_with(output, texture_archive, ordered_rels, false, false)
    }

    /// `og` writes a v1 header (OG runtimes skip anything above 1); `plan_order` copies payloads in record order (byte-stable archives).
    pub fn finalize_archive_with(
        &self,
        output: &Path,
        texture_archive: bool,
        ordered_rels: &[&str],
        og: bool,
        plan_order: bool,
    ) -> Result<(), ConversionError> {
        let _transaction = self.transaction.write().expect("BA2 transaction poisoned");
        let writer = if texture_archive {
            &self.dx10
        } else {
            &self.gnrl
        };
        let version = if og { Version::v1 } else { Version::v8 };
        (writer.finalize_with(output, ordered_rels, version, plan_order)).map_err(ConversionError::external)
    }

    /// Deletes the spill files (abort path; the Python side deletes partial *.ba2 outputs).
    pub fn abort(&self) {
        let _transaction = self.transaction.write().expect("BA2 transaction poisoned");
        let _ = fs::remove_file(self.gnrl.spill_path());
        let _ = fs::remove_file(self.dx10.spill_path());
    }

    /// Deletes the spill directory after a successful join. In stream mode the spills are the shipped archives and stay.
    pub fn cleanup(&self) {
        let _transaction = self.transaction.write().expect("BA2 transaction poisoned");
        if self.stream.is_some() {
            return;
        }
        let _ = fs::remove_file(self.gnrl.spill_path());
        let _ = fs::remove_file(self.dx10.spill_path());
        // An in-place writer's folder is the user's install folder.
        if !self.gnrl.is_in_place() {
            let _ = fs::remove_dir(&self.spill_dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "ba2-shard-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn routes_textures_to_dx10_and_rest_to_gnrl() {
        let tmp = tmp_dir("route");
        let w = Ba2ShardWriter::new(tmp.join("spill")).unwrap();
        let err = w.add_bytes("Textures/readme.txt", b"x").unwrap_err();
        assert!(err.to_string().contains("DDS"), "got: {err}");
        assert!(w.add_bytes("Meshes/a.nif", b"m").unwrap());
        assert!(w.add_bytes("Sound/fx/s.xwm", b"s").unwrap());
        assert!(w.add_bytes("misc/readme.txt", b"r").unwrap());
        assert_eq!(w.entry_count(), 3);
        let _ = fs::remove_dir_all(&tmp);
    }
}
