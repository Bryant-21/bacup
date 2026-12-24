//! Declared rewrites for stages that edit the output tree in place (the ordered HKX post passes, AnimTextData). A metadata snapshot
//! taken before the stage is compared after it: every changed file becomes a sink rewrite (or an adoption, when no job wrote it
//! through the sink), and every deleted file leaves the sink's receipts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use regen_core::{DataPath, JobRef, Sink, SinkError};

pub struct TreeSnapshot {
    data_root: PathBuf,
    roots: Vec<String>,
    skip: Vec<String>,
    /// Data-relative path (as on disk) -> (size, mtime).
    files: BTreeMap<String, (u64, Option<SystemTime>)>,
}

#[derive(Debug, Default)]
pub struct Declared {
    /// Files rewritten or created by the stage; each gets a receipt.
    pub written: usize,
    pub removed: Vec<DataPath>,
}

impl TreeSnapshot {
    /// Every file under `data_root/<root>`, leaving out the data-relative directories in `skip`
    /// (compared case-insensitively). Missing roots are empty.
    pub fn take(data_root: &Path, roots: &[&str], skip: &[&str]) -> Self {
        let mut snapshot = Self {
            data_root: data_root.to_path_buf(),
            roots: roots.iter().map(|root| root.to_string()).collect(),
            skip: skip.iter().map(|dir| dir.to_ascii_lowercase()).collect(),
            files: BTreeMap::new(),
        };
        snapshot.files = snapshot.walk_roots();
        snapshot
    }

    fn walk_roots(&self) -> BTreeMap<String, (u64, Option<SystemTime>)> {
        let mut files = BTreeMap::new();
        for root in &self.roots {
            self.walk(&self.data_root.join(root), &mut files);
        }
        files
    }

    fn walk(&self, dir: &Path, files: &mut BTreeMap<String, (u64, Option<SystemTime>)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(&self.data_root) else { continue };
            let relative = relative.to_string_lossy().replace('\\', "/");
            if meta.is_dir() {
                if !self.skip.contains(&relative.to_ascii_lowercase()) {
                    self.walk(&path, files);
                }
            } else {
                files.insert(relative, (meta.len(), meta.modified().ok()));
            }
        }
    }

    /// Declares to `sink` what changed under the snapshot's roots since it was taken, attributed to `by`.
    pub fn declare(&self, sink: &Sink, by: JobRef) -> Result<Declared, SinkError> {
        let after = self.walk_roots();
        let mut declared = Declared::default();
        for (relative, meta) in &after {
            if self.files.get(relative) == Some(meta) {
                continue;
            }
            let at = DataPath::new(relative)?;
            match sink.receipt(&at) {
                Some(prev) => {
                    let bytes = source_vfs::read(self.data_root.join(relative))
                        .map_err(|source| SinkError::Io { path: at.clone(), source })?;
                    sink.rewrite(&at, &prev, &bytes, by)?;
                }
                None => {
                    sink.adopt(&at, by)?;
                }
            }
            declared.written += 1;
        }
        for relative in self.files.keys().filter(|relative| !after.contains_key(*relative)) {
            let at = DataPath::new(relative)?;
            sink.forget(&at);
            declared.removed.push(at);
        }
        Ok(declared)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use regen_core::{JobKey, JobKind};

    fn by(name: &str) -> JobRef {
        JobRef { kind: JobKind::HkxPass, key: JobKey::new(JobKind::HkxPass, name.as_bytes(), &[]) }
    }

    #[test]
    fn changed_files_are_rewritten_new_ones_adopted_and_deleted_ones_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let sink = Sink::loose(data.clone());
        let at = |path: &str| DataPath::new(path).unwrap();
        sink.put(&at("Meshes/a.hkx"), b"a", by("convert")).unwrap();
        sink.put(&at("Meshes/gone.hkx"), b"g", by("convert")).unwrap();
        sink.put(&at("Meshes/same.hkx"), b"s", by("convert")).unwrap();
        std::fs::create_dir_all(data.join("Textures")).unwrap();
        std::fs::write(data.join("Textures/outside.dds"), b"t").unwrap();

        std::fs::create_dir_all(data.join("Meshes/precombined")).unwrap();
        std::fs::write(data.join("Meshes/precombined/skipped.nif"), b"p").unwrap();
        let before = TreeSnapshot::take(&data, &["Meshes"], &["meshes/precombined"]);
        std::fs::write(data.join("Meshes/a.hkx"), b"a rewritten").unwrap();
        std::fs::write(data.join("Meshes/new.ssf"), b"new").unwrap();
        std::fs::remove_file(data.join("Meshes/gone.hkx")).unwrap();
        std::fs::write(data.join("Textures/outside.dds"), b"changed outside").unwrap();
        std::fs::write(data.join("Meshes/precombined/skipped.nif"), b"changed, skipped").unwrap();
        let declared = before.declare(&sink, by("post")).unwrap();

        assert_eq!(declared.written, 2);
        assert_eq!(declared.removed, vec![at("Meshes/gone.hkx")]);
        let receipts = sink.receipts();
        let paths: Vec<&str> = receipts.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, ["Meshes/a.hkx", "Meshes/new.ssf", "Meshes/same.hkx"]);
        assert_eq!(receipts[0].blake3, *blake3::hash(b"a rewritten").as_bytes());
        assert_eq!(receipts[0].by, by("post"));
        assert_eq!(receipts[1].by, by("post"));
        assert_eq!(receipts[2].by, by("convert"));
        assert_eq!(source_vfs::read(data.join("Meshes/a.hkx")).unwrap(), b"a rewritten");
    }
}
