//! Deletes loose files once the BA2 holding them is open and listed, so packing needs no extra disk. Only files under
//! the output's own `data/` are deleted: those this run wrote, or with Deploy Existing every packed one.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use bsarchive_native::archive_api::ArchiveReader;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::regen::fsx::overlaps_protected;
use crate::unified::pack::{ArchiveEntry, normalize_streamed_rel};

/// Present while some of the output's assets exist only in its BA2s.
pub const DELETED_MARKER: &str = ".deleted_while_packing.json";

/// `data/` folders the deploy copies loose after packing: LODSettings, and Scripts (it refreshes loose overrides).
const KEPT_FOLDERS: [&str; 2] = ["lodsettings", "scripts"];

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeletedMarker {
    /// False until every archive of the run is done: a half-finished pack leaves the mod incomplete.
    pub complete: bool,
    /// The phases whose files the archives hold; a later full run with one of them off would lose its files.
    pub phases: Vec<String>,
    pub archives: Vec<(PathBuf, u64)>,
}

impl DeletedMarker {
    /// `None` without a marker. An unreadable one counts as an incomplete pack.
    pub fn read(mod_root: &Path) -> Option<Self> {
        let path = mod_root.join(DELETED_MARKER);
        if !path.exists() {
            return None;
        }
        Some(fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default())
    }

    fn write(&self, mod_root: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        fs::write(mod_root.join(DELETED_MARKER), bytes).map_err(|e| e.to_string())
    }

    pub fn archives_present(&self, dirs: &[&Path]) -> bool {
        self.complete
            && self.archives.iter().all(|(path, size)| {
                let name = path.file_name().unwrap_or_default();
                dirs.iter().any(|dir| fs::metadata(dir.join(name)).is_ok_and(|meta| meta.len() == *size))
            })
    }
}

#[derive(Debug, Default)]
struct State {
    cancelled: bool,
    queued: Vec<(PathBuf, Vec<ArchiveEntry>)>,
    marker: DeletedMarker,
    only_copies: HashSet<PathBuf>,
    deleted_files: u64,
    deleted_bytes: u64,
    warnings: Vec<String>,
}

#[derive(Debug)]
pub struct DeleteWhilePacking {
    mod_root: PathBuf,
    /// Files already in `data/` when the run started (path, size and time): never this run's to delete.
    before: HashSet<u64>,
    /// A step after packing still reads the loose files: archives queue until [`Self::finish`].
    wait_for_run: bool,
    workers: Option<usize>,
    state: Mutex<State>,
}

fn is_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn fingerprint(path: &Path, meta: &fs::Metadata) -> u64 {
    let mut hash = DefaultHasher::new();
    path.to_string_lossy().replace('/', "\\").to_lowercase().hash(&mut hash);
    (meta.len(), meta.modified().ok()).hash(&mut hash);
    hash.finish()
}

fn refusal(mod_root: &Path, protected: &[&Path]) -> Option<String> {
    if mod_root.ancestors().any(|dir| fs::symlink_metadata(dir).is_ok_and(|meta| is_reparse(&meta))) {
        return Some("the output folder is reached through a junction or symbolic link".into());
    }
    if overlaps_protected(mod_root, protected) || mod_root.join("Fallout4.esm").exists() {
        return Some("the output folder is a game or install folder".into());
    }
    if mod_root.join("meta.ini").exists() || mod_root.ancestors().nth(2).is_some_and(|instance| instance.join("ModOrganizer.ini").exists()) {
        return Some("the output folder is a Mod Organizer mod folder".into());
    }
    None
}

impl DeleteWhilePacking {
    /// Call before the run writes its first file. `Err` says why this run deletes nothing.
    pub fn start(mod_root: &Path, protected: &[&Path], phases: Vec<String>, wait_for_run: bool, workers: Option<usize>) -> Result<Self, String> {
        let mut delete = Self::start_existing(mod_root, protected, phases, workers)?;
        delete.wait_for_run = wait_for_run;
        delete.before = WalkDir::new(delete.mod_root.join("data"))
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_file())
            // Not `entry.metadata()`: a directory listing may hold an older size and time than the file itself.
            .filter_map(|entry| fs::symlink_metadata(entry.path()).ok().map(|meta| fingerprint(entry.path(), &meta)))
            .collect();
        Ok(delete)
    }

    /// Deploy Existing: earlier runs wrote the files, so every packed one may go.
    pub fn start_existing(mod_root: &Path, protected: &[&Path], phases: Vec<String>, workers: Option<usize>) -> Result<Self, String> {
        let mod_root = std::path::absolute(mod_root).map_err(|e| e.to_string())?;
        if let Some(reason) = refusal(&mod_root, protected) {
            return Err(reason);
        }
        let state = State { marker: DeletedMarker { phases, ..DeletedMarker::default() }, ..State::default() };
        Ok(Self { mod_root, before: HashSet::new(), wait_for_run: false, workers, state: Mutex::new(state) })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn cancel(&self) {
        let mut state = self.state();
        state.cancelled = true;
        state.queued.clear();
    }

    pub fn waits_for_run(&self) -> bool {
        self.wait_for_run
    }

    pub fn holds_only_copies(&self, archive: &Path) -> bool {
        self.state().only_copies.contains(archive)
    }

    pub fn archive_done(&self, archive: &Path, final_path: &Path) {
        let mut state = self.state();
        state.marker.archives.retain(|(path, _)| path != archive);
        let size = fs::metadata(final_path).map_or(0, |meta| meta.len());
        state.marker.archives.push((final_path.to_path_buf(), size));
        if state.only_copies.remove(archive) {
            state.only_copies.insert(final_path.to_path_buf());
            if let Err(error) = state.marker.write(&self.mod_root) {
                state.warnings.push(format!("Delete While Packing: {DELETED_MARKER} was not updated: {error}"));
            }
        }
    }

    pub fn queue(&self, archive: &Path, entries: &[ArchiveEntry]) {
        self.state().queued.push((archive.to_path_buf(), entries.to_vec()));
    }

    pub fn finish(&self) -> (String, Vec<String>) {
        let queued = std::mem::take(&mut self.state().queued);
        for (archive, entries) in queued {
            self.delete(&archive, &entries);
        }
        let mut state = self.state();
        if !state.cancelled {
            let saved = if state.deleted_files == 0 {
                clear_marker(&self.mod_root).map_err(|e| e.to_string())
            } else {
                state.marker.complete = true;
                state.marker.write(&self.mod_root)
            };
            if let Err(error) = saved {
                state.warnings.push(format!("Delete While Packing: {DELETED_MARKER} was not updated: {error}"));
            }
        }
        let summary = format!(
            "Delete While Packing: deleted {} packed loose file(s), {:.1} GiB",
            state.deleted_files,
            state.deleted_bytes as f64 / (1u64 << 30) as f64
        );
        (summary, std::mem::take(&mut state.warnings))
    }

    fn warn(&self, message: String) {
        log::warn!("{message}");
        self.state().warnings.push(message);
    }

    /// Deletes only once `archive` is seen to hold the files. Never fails the run.
    pub fn delete(&self, archive: &Path, entries: &[ArchiveEntry]) {
        let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Ok(archive_size) = fs::metadata(archive).map(|meta| meta.len()) else {
            self.warn(format!("Delete While Packing: {name} is missing; its loose files are kept"));
            return;
        };
        {
            let mut state = self.state();
            if state.cancelled {
                return;
            }
            // Every archive of the run belongs in the marker: a redeploy needs the whole set.
            state.marker.archives.retain(|(path, _)| path != archive);
            state.marker.archives.push((archive.to_path_buf(), archive_size));
        }
        let verified = mk_core::worker_pool::install(self.workers, || verify(archive, entries))
            .unwrap_or_else(|error| Err(error.to_string()));
        let (verified, unlike) = match verified {
            Ok(verified) => verified,
            Err(error) => {
                self.warn(format!("Delete While Packing: {name} could not be verified ({error}); its loose files are kept"));
                return;
            }
        };
        let kept = match self.kept_files() {
            Ok(kept) => kept,
            Err(error) => {
                self.warn(format!("Delete While Packing: the files to keep loose are unknown ({error}); the loose files of {name} are kept"));
                return;
            }
        };
        let mut plain_dirs = HashMap::new();
        let doomed: Vec<&ArchiveEntry> =
            verified.into_iter().filter(|entry| !kept.contains(&entry.source_path) && self.may_delete(&entry.source_path, &mut plain_dirs)).collect();
        if unlike > 0 {
            self.warn(format!("Delete While Packing: {unlike} texture(s) packed into {name} with another size are kept loose"));
        }
        if doomed.is_empty() {
            return;
        }
        // Before the first delete: a crash part-way must not leave a tree that looks whole.
        if let Err(error) = self.state().marker.write(&self.mod_root) {
            self.warn(format!("Delete While Packing: {DELETED_MARKER} could not be written ({error}); the loose files of {name} are kept"));
            return;
        }
        self.state().only_copies.insert(archive.to_path_buf());
        let results = mk_core::worker_pool::install(self.workers, || {
            doomed.par_iter().map(|entry| fs::remove_file(&entry.source_path).map(|()| entry.size)).collect::<Vec<_>>()
        })
        .unwrap_or_default();
        let (mut files, mut bytes, mut failed, mut first) = (0u64, 0u64, 0usize, None);
        for (entry, result) in doomed.iter().zip(results) {
            match result {
                Ok(size) => {
                    files += 1;
                    bytes += size;
                }
                Err(error) => {
                    failed += 1;
                    first.get_or_insert_with(|| format!("{}: {error}", entry.source_path.display()));
                }
            }
        }
        if let Some(first) = first {
            self.warn(format!("Delete While Packing: {failed} loose file(s) of {name} could not be deleted; first: {first}"));
        }
        let mut state = self.state();
        state.deleted_files += files;
        state.deleted_bytes += bytes;
    }

    fn kept_files(&self) -> Result<HashSet<PathBuf>, String> {
        let startup = crate::tales_ui::menu_presentation::deploy::startup_assets(&self.mod_root).map_err(|e| e.to_string())?;
        Ok(startup.into_iter().map(|(_, source)| source.components().collect()).collect())
    }

    /// A plain file under the output's own `data/` that is not from before the run, not reached through a link, and not read by a later step.
    fn may_delete(&self, path: &Path, plain_dirs: &mut HashMap<PathBuf, bool>) -> bool {
        let data = self.mod_root.join("data");
        let Ok(inside) = path.strip_prefix(&data) else { return false };
        let mut parts = inside.components();
        if inside.components().any(|part| !matches!(part, Component::Normal(_))) {
            return false;
        }
        let top = parts.next().map(Component::as_os_str).unwrap_or(OsStr::new(""));
        if KEPT_FOLDERS.iter().any(|kept| top.eq_ignore_ascii_case(kept)) {
            return false;
        }
        let Some(parent) = path.parent() else { return false };
        if !self.plain_dir(parent, plain_dirs) {
            return false;
        }
        fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && !is_reparse(&meta) && !self.before.contains(&fingerprint(path, &meta)))
    }

    fn plain_dir(&self, dir: &Path, known: &mut HashMap<PathBuf, bool>) -> bool {
        if dir == self.mod_root {
            return true;
        }
        if let Some(plain) = known.get(dir) {
            return *plain;
        }
        let plain = fs::symlink_metadata(dir).is_ok_and(|meta| !is_reparse(&meta))
            && dir.parent().is_some_and(|parent| self.plain_dir(parent, known));
        known.insert(dir.to_path_buf(), plain);
        plain
    }
}

/// Unpacks what a half-finished pack deleted back into `data/`. False when the output was not left half-packed.
pub fn restore_interrupted_pack(mod_root: &Path, workers: usize) -> Result<bool, String> {
    let Some(marker) = DeletedMarker::read(mod_root).filter(|marker| !marker.complete && !marker.archives.is_empty()) else {
        return Ok(false);
    };
    let data = mod_root.join("data");
    if let Some((missing, _)) = marker.archives.iter().find(|(path, _)| !path.is_file()) {
        return Err(format!("packing was interrupted and {} is missing; run a full conversion", missing.display()));
    }
    for (archive, _) in &marker.archives {
        bsarchive_native::archive_api::extract_archive_impl(archive, &data, workers, None)
            .map_err(|error| format!("packing was interrupted and {} cannot be unpacked ({error}); run a full conversion", archive.display()))?;
    }
    clear_marker(mod_root).map_err(|e| e.to_string())?;
    Ok(true)
}

/// After a full run rebuilt everything.
pub fn clear_marker(mod_root: &Path) -> std::io::Result<()> {
    match fs::remove_file(mod_root.join(DELETED_MARKER)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The entries `archive` holds at their loose size, and how many textures it holds at another size (the packer
/// re-encodes a DDS the BA2 layout cannot store as is). Any other difference fails the archive.
fn verify<'e>(archive: &Path, entries: &'e [ArchiveEntry]) -> Result<(Vec<&'e ArchiveEntry>, usize), String> {
    let reader = ArchiveReader::open(archive)?;
    let listed: HashMap<String, u64> =
        reader.list_files_with_sizes().into_iter().map(|(name, size)| (normalize_streamed_rel(&name), size)).collect();
    let checked: Vec<Option<&ArchiveEntry>> = entries
        .par_iter()
        .map(|entry| {
            let rel = normalize_streamed_rel(&entry.relative_path);
            let packed = *listed.get(&rel).ok_or_else(|| format!("{rel} is not in it"))?;
            let Ok(meta) = fs::metadata(&entry.source_path) else { return Ok(None) };
            if meta.len() != entry.size {
                return Err(format!("{rel} changed while it was packed"));
            }
            if packed == entry.size {
                return Ok(Some(entry));
            }
            let packed_header = reader.read_head(&rel, DDS_PREFIX)?;
            match (dds_header_len(&packed_header), dds_file_header_len(&entry.source_path)) {
                // A BA2 texture stores no DDS header, so only the pixel bytes are comparable.
                (Some(packed_len), Some(loose_len)) if packed.checked_sub(packed_len) == entry.size.checked_sub(loose_len) => Ok(Some(entry)),
                (Some(_), Some(_)) => Ok(None),
                _ => Err(format!("{rel} is {packed} bytes in it and {} loose", entry.size)),
            }
        })
        .collect::<Result<_, String>>()?;
    let unlike = checked.iter().zip(entries).filter(|(ok, entry)| ok.is_none() && entry.source_path.exists()).count();
    Ok((checked.into_iter().flatten().collect(), unlike))
}

const DDS_PREFIX: usize = 148;

fn dds_header_len(head: &[u8]) -> Option<u64> {
    (head.len() >= 128 && head.starts_with(b"DDS ")).then(|| if &head[84..88] == b"DX10" { 148 } else { 128 })
}

fn dds_file_header_len(path: &Path) -> Option<u64> {
    let mut head = [0u8; 128];
    fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    dds_header_len(&head)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::unified::pack::{FinalizeConfig, finalize_sinks, inventory_packable_entries};
    use conversion_native::api::sinks::{SinkConfig, create_sink, drop_sink};

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("out").join("mods").join("Mod");
        fs::create_dir_all(&root).unwrap();
        (tmp, root)
    }

    fn fill(root: &Path) {
        let data = root.join("data");
        write(&data.join("Meshes/a.nif"), &b"nif ".repeat(500));
        write(&data.join("Sound/fx/s.xwm"), &[7; 4096]);
        write(&data.join("Scripts/p.pex"), b"pex");
        write(&data.join("LODSettings/w.lod"), b"lod");
        write(&data.join("Video/intro.bk2"), b"bk2");
        fs::create_dir_all(data.join("Textures")).unwrap();
        let rgba = [128u8, 64, 32, 255].repeat(16 * 16);
        for name in ["dx10", "legacy"] {
            let path = data.join(format!("Textures/{name}.dds"));
            directxtex_native::write_dds_rgba_image(&path, 16, 16, &rgba, "BC1_UNORM", true).unwrap();
        }
        write(&root.join("Strings/Mod_en.STRINGS"), &[0; 64]);
        write(&root.join("Terrain/W.btd4"), b"terrain");
        write(&root.join("Mod.esm"), b"plugin");
    }

    fn start(root: &Path, wait: bool) -> Arc<DeleteWhilePacking> {
        Arc::new(DeleteWhilePacking::start(root, &[], vec!["meshes".into()], wait, Some(2)).unwrap())
    }

    fn pack(root: &Path, cfg: &FinalizeConfig) -> Result<(), String> {
        let sink = create_sink(SinkConfig {
            mod_root: root.to_path_buf(),
            emit_loose: true,
            enable_ba2: false,
            spill_dir: None,
            stream_archives: None,
            lz4_frames: false,
            asset_cache: regen_core::CacheMode::Off,
        })
        .unwrap();
        let result = finalize_sinks(sink, root, "Mod", cfg, &mut |_| true);
        drop_sink(sink).unwrap();
        result.map(drop).map_err(|e| e.to_string())
    }

    fn config(delete: Option<&Arc<DeleteWhilePacking>>) -> FinalizeConfig {
        FinalizeConfig { direct_pack_all: true, expanded_archives: false, og: true, delete_while_packing: delete.cloned(), ..FinalizeConfig::default() }
    }

    fn files(root: &Path) -> Vec<String> {
        let mut files: Vec<String> = WalkDir::new(root)
            .into_iter()
            .map(Result::unwrap)
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
            .filter(|rel| !rel.ends_with(".ba2"))
            .collect();
        files.sort();
        files
    }

    fn contents(root: &Path) -> Vec<(String, Vec<u8>)> {
        let mut all = Vec::new();
        for name in ["Mod - Main.ba2", "Mod - Textures.ba2"] {
            let reader = ArchiveReader::open(&root.join(name)).unwrap();
            all.extend(reader.list_files().into_iter().map(|file| (file.clone(), reader.read_file(&file).unwrap())));
        }
        all.sort();
        all
    }

    const KEPT: [&str; 6] =
        ["Mod.esm", "Strings/Mod_en.STRINGS", "Terrain/W.btd4", "data/LODSettings/w.lod", "data/Scripts/p.pex", "data/Video/intro.bk2"];

    #[test]
    fn off_deletes_nothing_and_on_deletes_packed_files_with_the_same_archives() {
        let (_tmp, plain) = fixture();
        fill(&plain);
        let before = files(&plain);
        pack(&plain, &config(None)).unwrap();
        assert_eq!(files(&plain), before);

        for wait in [false, true] {
            for (lz4, faster, level) in [(false, false, None), (false, false, Some(9)), (true, false, None), (false, true, None)] {
                let (_tmp, root) = fixture();
                let delete = start(&root, wait);
                fill(&root);
                let cfg = FinalizeConfig { ba2_lz4: lz4, ba2_faster_archives: faster, ba2_compression_level: level, ..config(Some(&delete)) };
                pack(&root, &cfg).unwrap();
                if wait {
                    assert_eq!(files(&root), before, "a later step still reads the loose files");
                }
                let (summary, warnings) = delete.finish();
                assert!(warnings.is_empty(), "{warnings:?}");
                assert!(summary.contains("deleted 4 packed loose file(s)"), "{summary}");
                let mut kept: Vec<&str> = vec![DELETED_MARKER];
                kept.extend(KEPT);
                assert_eq!(files(&root), kept);
                assert_eq!(contents(&root), contents(&plain));
                let marker = DeletedMarker::read(&root).unwrap();
                assert!(marker.archives_present(&[&root]) && !marker.archives_present(&[&root.join("data")]));
                assert_eq!(marker.archives.len(), 2);
            }
        }
    }

    #[test]
    fn files_from_before_the_run_are_kept() {
        let (_tmp, root) = fixture();
        fill(&root);
        let delete = start(&root, false);
        write(&root.join("data/Meshes/new.nif"), b"new");
        pack(&root, &config(Some(&delete))).unwrap();
        delete.finish();
        assert!(!root.join("data/Meshes/new.nif").exists());
        assert!(root.join("data/Meshes/a.nif").exists() && root.join("data/Textures/dx10.dds").exists());
    }

    #[test]
    fn an_existing_output_deletes_every_packed_file() {
        let (_tmp, root) = fixture();
        fill(&root);
        let delete = Arc::new(DeleteWhilePacking::start_existing(&root, &[], Vec::new(), Some(2)).unwrap());
        pack(&root, &config(Some(&delete))).unwrap();
        assert!(delete.finish().0.contains("deleted 4 packed loose file(s)"));
        let mut kept: Vec<&str> = vec![DELETED_MARKER];
        kept.extend(KEPT);
        assert_eq!(files(&root), kept);
        assert!(DeletedMarker::read(&root).unwrap().archives_present(&[&root]));
    }

    #[test]
    fn an_archive_that_fails_verification_deletes_nothing() {
        let (_tmp, root) = fixture();
        let delete = start(&root, false);
        fill(&root);
        let before = files(&root);
        pack(&root, &config(None)).unwrap();
        let main = root.join("Mod - Main.ba2");
        let entries: Vec<ArchiveEntry> = inventory_packable_entries(&root).unwrap().into_iter().filter(|e| !e.relative_path.ends_with(".dds")).collect();

        let mut missing = entries.clone();
        write(&root.join("data/Meshes/unpacked.nif"), b"x");
        missing.push(ArchiveEntry { relative_path: "Meshes/unpacked.nif".into(), source_path: root.join("data/Meshes/unpacked.nif"), size: 1 });
        delete.delete(&main, &missing);
        fs::remove_file(root.join("data/Meshes/unpacked.nif")).unwrap();

        let whole = fs::read(&main).unwrap();
        fs::write(&main, &whole[..whole.len() / 2]).unwrap();
        delete.delete(&main, &entries);
        delete.delete(&root.join("absent.ba2"), &entries);
        fs::write(&main, &whole).unwrap();

        let nif = root.join("data/Meshes/a.nif");
        let loose = fs::read(&nif).unwrap();
        fs::write(&nif, b"rewritten").unwrap();
        let resized: Vec<ArchiveEntry> = inventory_packable_entries(&root).unwrap().into_iter().filter(|e| !e.relative_path.ends_with(".dds")).collect();
        delete.delete(&main, &resized);
        fs::write(&nif, loose).unwrap();

        assert_eq!(files(&root), before);
        assert_eq!(delete.finish().1.len(), 4);
        assert!(DeletedMarker::read(&root).is_none());
    }

    #[test]
    fn a_cancelled_run_deletes_nothing_more() {
        let (_tmp, root) = fixture();
        let delete = start(&root, false);
        fill(&root);
        let before = files(&root);
        delete.cancel();
        pack(&root, &config(Some(&delete))).unwrap();
        delete.finish();
        assert_eq!(files(&root), before);
    }

    #[test]
    fn an_interrupted_pack_keeps_its_archives_and_restores_the_files() {
        let (_tmp, root) = fixture();
        let delete = start(&root, false);
        fill(&root);
        let before = files(&root);
        let nif = fs::read(root.join("data/Meshes/a.nif")).unwrap();
        // Textures pack after Main and this one cannot.
        write(&root.join("data/Textures/broken.dds"), b"not a dds");
        assert!(pack(&root, &config(Some(&delete))).is_err());
        assert!(!root.join("data/Meshes/a.nif").exists());
        assert!(root.join("data/Textures/dx10.dds").exists());
        assert!(root.join("Mod - Main.ba2").exists());
        assert!(!DeletedMarker::read(&root).unwrap().archives_present(&[&root]));

        assert!(restore_interrupted_pack(&root, 2).unwrap());
        fs::remove_file(root.join("data/Textures/broken.dds")).unwrap();
        assert_eq!(fs::read(root.join("data/Meshes/a.nif")).unwrap(), nif);
        let lower = |names: Vec<String>| names.into_iter().map(|n| n.to_lowercase()).collect::<HashSet<_>>();
        assert!(lower(files(&root)).is_superset(&lower(before)));
        assert!(!restore_interrupted_pack(&root, 2).unwrap());
    }

    #[test]
    fn a_locked_file_is_a_warning() {
        let (_tmp, root) = fixture();
        let delete = start(&root, false);
        fill(&root);
        let nif = root.join("data/Meshes/a.nif");
        #[cfg(windows)]
        let _lock = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new().read(true).share_mode(1).open(&nif).unwrap()
        };
        pack(&root, &config(Some(&delete))).unwrap();
        let (_, warnings) = delete.finish();
        if cfg!(windows) {
            assert!(nif.exists() && warnings.len() == 1 && warnings[0].contains("a.nif"), "{warnings:?}");
        }
        assert!(!root.join("data/Sound/fx/s.xwm").exists());
    }

    #[test]
    fn install_folders_and_paths_outside_the_output_are_refused() {
        let (tmp, root) = fixture();
        let refused = |protected: &[&Path]| DeleteWhilePacking::start(&root, protected, Vec::new(), false, None).is_err();
        assert!(!refused(&[]));
        assert!(refused(&[&root]) && refused(&[&root.join("data")]) && refused(&[tmp.path()]));
        for file in ["meta.ini", "Fallout4.esm", "../../ModOrganizer.ini"] {
            write(&root.join(file), b"");
            assert!(refused(&[]), "{file}");
            fs::remove_file(root.join(file)).unwrap();
        }

        let delete = start(&root, false);
        write(&tmp.path().join("other/data/x.nif"), b"x");
        write(&root.join("F4SE/x.dll"), b"x");
        write(&root.join("data/ours.nif"), b"x");
        let may = |path: PathBuf| delete.may_delete(&path, &mut HashMap::new());
        assert!(may(root.join("data/ours.nif")));
        assert!(!may(tmp.path().join("other/data/x.nif")) && !may(root.join("F4SE/x.dll")));
        assert!(!may(root.join("data/../F4SE/x.dll")) && !may(root.join("data/Scripts/x.pex")));
    }

    #[cfg(windows)]
    #[test]
    fn files_behind_a_junction_are_refused() {
        let (tmp, root) = fixture();
        let junction = |link: &Path, target: &Path| {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
            assert!(made.status.success(), "{made:?}");
        };
        let elsewhere = tmp.path().join("elsewhere");
        let delete = start(&root, false);
        fill(&root);
        write(&elsewhere.join("linked.nif"), b"linked");
        junction(&root.join("data").join("Meshes").join("link"), &elsewhere);
        pack(&root, &config(Some(&delete))).unwrap();
        delete.finish();
        assert!(elsewhere.join("linked.nif").exists());
        assert!(!root.join("data/Meshes/a.nif").exists());

        let through = tmp.path().join("through");
        junction(&through, root.parent().unwrap());
        assert!(DeleteWhilePacking::start(&through.join("Mod"), &[], Vec::new(), false, None).unwrap_err().contains("junction"));
    }
}
