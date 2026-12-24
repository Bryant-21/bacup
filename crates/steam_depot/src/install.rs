//! A whole depot manifest installed into a folder: a bounded number of parallel chunk fetches, each written at its file
//! offset (no file is held in memory), resumable after a cancel or a crash.
//!
//! State lives in `<dest>/.bacup_steam/`:
//! - `depot_<depot>.state`: `<manifest> incomplete` while installing, `<manifest> complete` once every file verified.
//! - `depot_<depot>_<manifest>.chunks`: an `<offset>\t<path>` line per chunk written (`reset\t<path>` when a file is
//!   recreated), so a resume fetches only the rest of a half-written file. The file's SHA-1 has the final word: a
//!   journal line that outran its data only costs a refetch.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{StreamExt, TryStreamExt, stream};
use steam_cdn::{CDNClient, DepotManifest};
use steam_vent::Connection;
use tokio::sync::Semaphore;

use crate::download::{cdn, fetch_manifest, hex};
use crate::{Error, Expected, Result, verify_file};

pub const STATE_DIR: &str = ".bacup_steam";
const CONCURRENT_REQUESTS: usize = 8;
const CONCURRENT_FILES: usize = 4;
const ATTEMPTS: u32 = 6;
/// Room left over on the drive for the state files and file-system overhead.
const HEADROOM: u64 = 1 << 30;
const FLAG_DIRECTORY: u32 = 0x40;
const FLAG_SYMLINK: u32 = 0x200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallChunk {
    /// Hex chunk id, as the CDN names it.
    pub id: String,
    pub offset: u64,
    /// Decompressed size.
    pub size: u32,
}

/// One manifest entry: a file, a directory or a symlink (`flags` are Steam's `EDepotFileFlag`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallFile {
    /// Relative, `/`-separated.
    pub path: String,
    pub size: u64,
    /// Lowercase hex SHA-1 of the whole file.
    pub sha1: String,
    pub flags: u32,
    pub chunks: Vec<InstallChunk>,
}

impl InstallFile {
    fn is_regular(&self) -> bool {
        self.flags & (FLAG_DIRECTORY | FLAG_SYMLINK) == 0
    }
}

pub fn manifest_files(manifest: &DepotManifest) -> Vec<InstallFile> {
    manifest
        .files()
        .iter()
        .map(|file| InstallFile {
            path: file.full_path(),
            size: file.size(),
            sha1: hex(&file.sha_content()),
            flags: file.flags(),
            chunks: file
                .chunks()
                .iter()
                .map(|chunk| InstallChunk { id: chunk.id(), offset: chunk.offset(), size: chunk.original_size() })
                .collect(),
        })
        .collect()
}

pub trait ChunkSource: Sync {
    fn fetch(&self, chunk: &InstallChunk) -> impl Future<Output = Result<Vec<u8>>> + Send;
}

struct Cdn<'a> {
    client: &'a CDNClient,
    depot: u32,
    key: [u8; 32],
}

impl ChunkSource for Cdn<'_> {
    fn fetch(&self, chunk: &InstallChunk) -> impl Future<Output = Result<Vec<u8>>> + Send {
        let request = self.client.get_chunk(self.depot, self.key, chunk.id.clone());
        async move { request.await.map_err(cdn) }
    }
}

/// Bytes known good (verified or written this run) of `total`, and bytes fetched from the network this run (for
/// speed), and what is being worked on. Shared with a UI thread that polls it.
#[derive(Debug, Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub fetched: AtomicU64,
    pub depot: AtomicU32,
    pub file: Mutex<String>,
}

impl Progress {
    pub fn current_file(&self) -> String {
        self.file.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    fn start_file(&self, path: &str) {
        path.clone_into(&mut self.file.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
    }
}

/// `<manifest>, complete?` from `dest`'s state file for `depot`.
pub fn depot_state(dest: &Path, depot: u32) -> Option<(u64, bool)> {
    let text = std::fs::read_to_string(state_path(dest, depot)).ok()?;
    let (manifest, status) = text.trim().split_once(' ')?;
    Some((manifest.parse().ok()?, status == "complete"))
}

fn state_path(dest: &Path, depot: u32) -> PathBuf {
    dest.join(STATE_DIR).join(format!("depot_{depot}.state"))
}

fn journal_path(dest: &Path, depot: u32, manifest: u64) -> PathBuf {
    dest.join(STATE_DIR).join(format!("depot_{depot}_{manifest}.chunks"))
}

/// Downloads every file of `depot`'s `manifest` into `dest`, resuming whatever an earlier run left there.
/// Fails with [`Error::DiskSpace`] before fetching anything when the drive cannot hold what is still missing.
pub async fn download_depot(
    connection: Connection,
    app: u32,
    depot: u32,
    manifest: u64,
    dest: &Path,
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<()> {
    let client = CDNClient::discover(Arc::new(connection)).await.map_err(cdn)?;
    let (listing, key) = fetch_manifest(&client, app, depot, manifest).await?;
    let files = manifest_files(&listing);
    progress.total.store(total_bytes(&files), Ordering::Relaxed);
    check_space(&[&files], dest)?;
    install_depot(&client, depot, manifest, &files, key, dest, progress, cancel).await
}

pub fn total_bytes(files: &[InstallFile]) -> u64 {
    files.iter().filter(|file| file.is_regular()).map(|file| file.size).sum()
}

pub(crate) fn check_space(depots: &[&[InstallFile]], dest: &Path) -> Result<()> {
    let required = depots.iter().map(|files| required_bytes(files, dest)).sum();
    ensure_free_space(required, available_space(dest)?)
}

/// Bytes still to be written: each regular file's size less what of it is already on disk.
pub fn required_bytes(files: &[InstallFile], dest: &Path) -> u64 {
    files
        .iter()
        .filter(|file| file.is_regular())
        .map(|file| {
            let existing = safe_join(dest, &file.path).ok().and_then(|path| std::fs::metadata(path).ok()).map_or(0, |m| m.len());
            file.size.saturating_sub(existing)
        })
        .sum()
}

pub fn ensure_free_space(required: u64, available: u64) -> Result<()> {
    if required.saturating_add(HEADROOM) > available {
        return Err(Error::DiskSpace { required, available });
    }
    Ok(())
}

/// Free bytes for the current user on the drive holding `path` (or its nearest existing ancestor).
pub fn available_space(path: &Path) -> Result<u64> {
    let mut existing = path;
    while !existing.exists() {
        existing = existing.parent().ok_or_else(|| Error::Steam(format!("{} has no existing parent", path.display())))?;
    }
    Ok(free_bytes(existing)?)
}

#[cfg(windows)]
fn free_bytes(path: &Path) -> std::io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut available = 0u64;
    // SAFETY: `wide` is NUL-terminated, `available` is a live local and the other outputs may be null.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, std::ptr::null_mut(), std::ptr::null_mut()) };
    if ok == 0 { Err(std::io::Error::last_os_error()) } else { Ok(available) }
}

#[cfg(not(windows))]
fn free_bytes(_path: &Path) -> std::io::Result<u64> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// Installs `files` unless the state file already says this manifest is complete; marks it complete at the end.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn install_depot(
    client: &CDNClient,
    depot: u32,
    manifest: u64,
    files: &[InstallFile],
    key: [u8; 32],
    dest: &Path,
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<()> {
    if depot_state(dest, depot) == Some((manifest, true)) {
        progress.done.fetch_add(total_bytes(files), Ordering::Relaxed);
        return Ok(());
    }
    std::fs::create_dir_all(dest.join(STATE_DIR))?;
    std::fs::write(state_path(dest, depot), format!("{manifest} incomplete"))?;
    progress.depot.store(depot, Ordering::Relaxed);
    let journal = journal_path(dest, depot, manifest);
    install_files(files, dest, &journal, &Cdn { client, depot, key }, progress, cancel).await?;
    std::fs::write(state_path(dest, depot), format!("{manifest} complete"))?;
    let _ = std::fs::remove_file(journal);
    Ok(())
}

/// `relative` under `dest`, refusing anything that would land outside it.
fn safe_join(dest: &Path, relative: &str) -> Result<PathBuf> {
    let relative = Path::new(relative);
    let inside = relative.components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if !inside || relative.as_os_str().is_empty() {
        return Err(Error::Steam(format!("manifest path {} leaves the install folder", relative.display())));
    }
    Ok(dest.join(relative))
}

/// Chunk offsets already written per file, read from the journal; appends new ones.
struct Journal {
    out: Mutex<std::fs::File>,
    written: HashMap<String, HashSet<u64>>,
}

impl Journal {
    fn open(path: &Path) -> Result<Self> {
        let mut written: HashMap<String, HashSet<u64>> = HashMap::new();
        if let Ok(file) = std::fs::File::open(path) {
            for line in std::io::BufReader::new(file).lines() {
                let line = line?;
                let Some((offset, file)) = line.split_once('\t') else { continue };
                if offset == "reset" {
                    written.remove(file);
                } else if let Ok(offset) = offset.parse() {
                    written.entry(file.to_owned()).or_default().insert(offset);
                }
            }
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(path)?);
        Ok(Self { out, written })
    }

    fn record(&self, offset: &str, path: &str) -> Result<()> {
        let mut out = self.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(writeln!(out, "{offset}\t{path}")?)
    }
}

struct Run<'a, S> {
    dest: &'a Path,
    journal: Journal,
    source: &'a S,
    requests: Semaphore,
    progress: &'a Progress,
    cancel: &'a AtomicBool,
}

/// Installs `files` under `dest` from `source`, skipping files whose SHA-1 already matches and refetching only the
/// chunks `journal` does not list for a half-written file.
pub async fn install_files<S: ChunkSource>(
    files: &[InstallFile],
    dest: &Path,
    journal: &Path,
    source: &S,
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<()> {
    for file in files {
        safe_join(dest, &file.path)?;
    }
    let run = Run {
        dest,
        journal: Journal::open(journal)?,
        source,
        requests: Semaphore::new(CONCURRENT_REQUESTS),
        progress,
        cancel,
    };
    stream::iter(files).map(|file| run.install(file)).buffer_unordered(CONCURRENT_FILES).try_collect().await
}

impl<S: ChunkSource> Run<'_, S> {
    async fn install(&self, file: &InstallFile) -> Result<()> {
        let path = safe_join(self.dest, &file.path)?;
        if file.flags & FLAG_DIRECTORY != 0 {
            return Ok(std::fs::create_dir_all(&path)?);
        }
        if file.flags & FLAG_SYMLINK != 0 {
            // shortcut: symlink entries are skipped (creating one needs a privilege on Windows); FO76's depots have
            // none. Copy the link target instead if a depot ever needs one.
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if file.size == 0 {
            std::fs::File::create(&path)?;
            return Ok(());
        }
        let whole_size = std::fs::metadata(&path).is_ok_and(|m| m.len() == file.size);
        // A full-size file the journal knows nothing about is presumed complete, and its SHA-1 decides.
        let have: HashSet<u64> = match (whole_size, self.journal.written.get(&file.path)) {
            (false, _) => HashSet::new(),
            (true, Some(written)) => written.clone(),
            (true, None) => file.chunks.iter().map(|chunk| chunk.offset).collect(),
        };
        let missing: Vec<&InstallChunk> = file.chunks.iter().filter(|chunk| !have.contains(&chunk.offset)).collect();
        self.progress.start_file(&file.path);
        let fetched = self.fill(file, &path, !whole_size, &missing).await?;
        if matches_manifest(&path, file).await? {
            self.progress.done.fetch_add(file.size.saturating_sub(fetched), Ordering::Relaxed);
            return Ok(());
        }
        if missing.len() == file.chunks.len() {
            return Err(mismatch(&path));
        }
        self.progress.done.fetch_sub(fetched, Ordering::Relaxed);
        let all: Vec<&InstallChunk> = file.chunks.iter().collect();
        let fetched = self.fill(file, &path, true, &all).await?;
        if !matches_manifest(&path, file).await? {
            return Err(mismatch(&path));
        }
        self.progress.done.fetch_add(file.size.saturating_sub(fetched), Ordering::Relaxed);
        Ok(())
    }

    /// Writes `chunks` into `path` (recreated at full size when `fresh`); returns the bytes written.
    async fn fill(&self, file: &InstallFile, path: &Path, fresh: bool, chunks: &[&InstallChunk]) -> Result<u64> {
        let handle = if fresh {
            self.journal.record("reset", &file.path)?;
            let handle = std::fs::File::create(path)?;
            handle.set_len(file.size)?;
            handle
        } else {
            std::fs::OpenOptions::new().write(true).open(path)?
        };
        let handle = Arc::new(handle);
        let written = AtomicU64::new(0);
        stream::iter(chunks)
            .map(|chunk| {
                let (handle, written) = (handle.clone(), &written);
                async move {
                    let _permit = self.requests.acquire().await.expect("the semaphore is never closed");
                    let data = self.fetch(chunk).await?;
                    let size = data.len() as u64;
                    let offset = chunk.offset;
                    tokio::task::spawn_blocking(move || write_at(&handle, &data, offset))
                        .await
                        .map_err(|error| Error::Steam(format!("chunk writer stopped: {error}")))??;
                    self.journal.record(&offset.to_string(), &file.path)?;
                    written.fetch_add(size, Ordering::Relaxed);
                    self.progress.done.fetch_add(size, Ordering::Relaxed);
                    self.progress.fetched.fetch_add(size, Ordering::Relaxed);
                    Ok::<_, Error>(())
                }
            })
            .buffer_unordered(CONCURRENT_REQUESTS)
            .try_collect::<()>()
            .await?;
        handle.sync_all()?;
        Ok(written.into_inner())
    }

    /// One chunk, retried with backoff: a 100 GB download meets dropped connections.
    async fn fetch(&self, chunk: &InstallChunk) -> Result<Vec<u8>> {
        let mut attempt = 0;
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let error = match self.source.fetch(chunk).await {
                Ok(data) if data.len() == chunk.size as usize => return Ok(data),
                Ok(data) => Error::Mismatch(format!("chunk {} is {} bytes, expected {}", chunk.id, data.len(), chunk.size)),
                Err(error) => error,
            };
            attempt += 1;
            if attempt >= ATTEMPTS {
                return Err(error);
            }
            tokio::time::sleep(Duration::from_millis(500 << attempt)).await;
        }
    }
}

async fn matches_manifest(path: &Path, file: &InstallFile) -> Result<bool> {
    let (path, size, sha1) = (path.to_owned(), file.size, file.sha1.clone());
    tokio::task::spawn_blocking(move || match verify_file(&path, Expected { size, sha1: &sha1 }) {
        Ok(()) => Ok(true),
        Err(Error::Mismatch(_)) => Ok(false),
        Err(error) => Err(error),
    })
    .await
    .map_err(|error| Error::Steam(format!("verifier stopped: {error}")))?
}

fn mismatch(path: &Path) -> Error {
    Error::Mismatch(format!("{} does not match its manifest after a full download", path.display()))
}

#[cfg(windows)]
fn write_at(file: &std::fs::File, mut data: &[u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !data.is_empty() {
        let written = file.seek_write(data, offset)?;
        if written == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        data = &data[written..];
        offset += written as u64;
    }
    Ok(())
}

#[cfg(unix)]
fn write_at(file: &std::fs::File, data: &[u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, data, offset)
}

#[cfg(test)]
mod tests {
    use sha1::{Digest, Sha1};

    use super::*;

    #[derive(Default)]
    struct Fake {
        chunks: HashMap<String, Vec<u8>>,
        asked: Mutex<Vec<String>>,
    }

    impl ChunkSource for Fake {
        fn fetch(&self, chunk: &InstallChunk) -> impl Future<Output = Result<Vec<u8>>> + Send {
            self.asked.lock().unwrap().push(chunk.id.clone());
            let data = self.chunks.get(&chunk.id).cloned().ok_or_else(|| Error::Steam("no such chunk".into()));
            async move { data }
        }
    }

    impl Fake {
        fn asked(&self) -> Vec<String> {
            let mut asked = self.asked.lock().unwrap().clone();
            asked.sort();
            asked
        }
    }

    /// A file of `content` split into `chunk`-byte chunks named `<name>@<offset>`, registered with `fake`.
    fn file(fake: &mut Fake, name: &str, content: &[u8], chunk: usize) -> InstallFile {
        let chunks = content
            .chunks(chunk)
            .enumerate()
            .map(|(index, bytes)| {
                let offset = (index * chunk) as u64;
                let id = format!("{name}@{offset}");
                fake.chunks.insert(id.clone(), bytes.to_vec());
                InstallChunk { id, offset, size: bytes.len() as u32 }
            })
            .collect();
        InstallFile { path: name.into(), size: content.len() as u64, sha1: hex(&Sha1::digest(content)), flags: 0, chunks }
    }

    async fn install(files: &[InstallFile], dest: &Path, fake: &Fake) -> Result<Progress> {
        let progress = Progress::default();
        install_files(files, dest, &journal_path(dest, 1, 2), fake, &progress, &AtomicBool::new(false)).await?;
        Ok(progress)
    }

    #[tokio::test]
    async fn chunks_land_at_their_offsets_whatever_the_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = Fake::default();
        let content: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        let mut entry = file(&mut fake, "Data/Big.ba2", &content, 64);
        entry.chunks.reverse();
        let dir_entry = InstallFile { path: "Data/Video".into(), size: 0, sha1: String::new(), flags: FLAG_DIRECTORY, chunks: vec![] };
        let empty = InstallFile { path: "Empty.txt".into(), size: 0, sha1: String::new(), flags: 0, chunks: vec![] };
        let progress = install(&[entry, dir_entry, empty], dir.path(), &fake).await.unwrap();
        assert_eq!(std::fs::read(dir.path().join("Data/Big.ba2")).unwrap(), content);
        assert!(dir.path().join("Data/Video").is_dir());
        assert_eq!(std::fs::metadata(dir.path().join("Empty.txt")).unwrap().len(), 0);
        assert_eq!(progress.done.load(Ordering::Relaxed), 1000);
        assert_eq!(progress.fetched.load(Ordering::Relaxed), 1000);
    }

    #[tokio::test]
    async fn resume_skips_good_files_and_refetches_partial_or_corrupt_ones() {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = Fake::default();
        let good = file(&mut fake, "good.bin", b"0123456789", 4);
        let corrupt = file(&mut fake, "corrupt.bin", b"abcdefghij", 4);
        let short = file(&mut fake, "short.bin", b"ABCDEFGHIJ", 4);
        let partial = file(&mut fake, "partial.bin", b"klmnopqrst", 4);
        std::fs::write(dir.path().join("good.bin"), b"0123456789").unwrap();
        std::fs::write(dir.path().join("corrupt.bin"), b"abcdXXXXij").unwrap();
        std::fs::write(dir.path().join("short.bin"), b"ABCD").unwrap();
        // An interrupted earlier run wrote partial.bin's first chunk and journaled it.
        std::fs::write(dir.path().join("partial.bin"), b"klmn\0\0\0\0\0\0").unwrap();
        let journal = journal_path(dir.path(), 1, 2);
        std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
        std::fs::write(&journal, "0\tpartial.bin\n").unwrap();

        let progress = install(&[good, corrupt, short, partial], dir.path(), &fake).await.unwrap();
        for (name, content) in [("good.bin", "0123456789"), ("corrupt.bin", "abcdefghij"), ("short.bin", "ABCDEFGHIJ"), ("partial.bin", "klmnopqrst")] {
            assert_eq!(std::fs::read_to_string(dir.path().join(name)).unwrap(), content, "{name}");
        }
        assert_eq!(
            fake.asked(),
            ["corrupt.bin@0", "corrupt.bin@4", "corrupt.bin@8", "partial.bin@4", "partial.bin@8", "short.bin@0", "short.bin@4", "short.bin@8"],
            "good.bin is skipped, partial.bin fetches only its unjournaled chunks"
        );
        assert_eq!(progress.done.load(Ordering::Relaxed), 40);
        assert_eq!(progress.fetched.load(Ordering::Relaxed), 26);
    }

    #[tokio::test]
    async fn a_journal_that_lies_costs_a_full_refetch() {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = Fake::default();
        let entry = file(&mut fake, "f.bin", b"klmnopqrst", 4);
        std::fs::write(dir.path().join("f.bin"), b"\0\0\0\0\0\0\0\0\0\0").unwrap();
        let journal = journal_path(dir.path(), 1, 2);
        std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
        std::fs::write(&journal, "0\tf.bin\n").unwrap();
        let progress = install(&[entry], dir.path(), &fake).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("f.bin")).unwrap(), "klmnopqrst");
        assert_eq!(progress.done.load(Ordering::Relaxed), 10);
        let journaled = std::fs::read_to_string(&journal).unwrap();
        assert!(journaled.contains("reset\tf.bin"), "{journaled}");
    }

    #[tokio::test]
    async fn bad_chunk_data_fails_instead_of_installing_a_wrong_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = Fake::default();
        let mut entry = file(&mut fake, "f.bin", b"klmnopqrst", 4);
        entry.sha1 = "0000000000000000000000000000000000000000".into();
        assert!(matches!(install(&[entry], dir.path(), &fake).await, Err(Error::Mismatch(_))));
    }

    #[tokio::test]
    async fn cancel_stops_before_fetching() {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = Fake::default();
        let entry = file(&mut fake, "f.bin", b"klmnopqrst", 4);
        let result = install_files(&[entry], dir.path(), &journal_path(dir.path(), 1, 2), &fake, &Progress::default(), &AtomicBool::new(true)).await;
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(fake.asked().is_empty());
    }

    #[test]
    fn manifest_paths_cannot_leave_the_install_folder() {
        let dest = Path::new("C:/games/fo76");
        assert!(safe_join(dest, "Data/SeventySix - Meshes.ba2").is_ok());
        for bad in ["../evil.dll", "Data/../../evil.dll", "/abs.dll", ""] {
            assert!(safe_join(dest, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn free_space_check_counts_only_what_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let entry = |path: &str, size| InstallFile { path: path.into(), size, sha1: String::new(), flags: 0, chunks: vec![] };
        std::fs::write(dir.path().join("half.bin"), vec![0; 40]).unwrap();
        let files = [entry("half.bin", 100), entry("new.bin", 50), InstallFile { flags: FLAG_DIRECTORY, ..entry("Data", 0) }];
        assert_eq!(required_bytes(&files, dir.path()), 110);
        assert!(ensure_free_space(110, 110 + HEADROOM).is_ok());
        let error = ensure_free_space(110, 109 + HEADROOM).unwrap_err();
        assert!(matches!(error, Error::DiskSpace { required: 110, .. }), "{error}");
        assert!(available_space(&dir.path().join("not/made/yet")).unwrap() > 0);
    }

    #[test]
    fn state_file_reports_incomplete_then_complete() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(depot_state(dir.path(), 7), None);
        std::fs::create_dir_all(dir.path().join(STATE_DIR)).unwrap();
        std::fs::write(state_path(dir.path(), 7), "42 incomplete").unwrap();
        assert_eq!(depot_state(dir.path(), 7), Some((42, false)));
        std::fs::write(state_path(dir.path(), 7), "42 complete").unwrap();
        assert_eq!(depot_state(dir.path(), 7), Some((42, true)));
    }
}
