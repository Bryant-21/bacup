//! A conversion's output holds about 1.75M files, so deleting it takes long enough to look like a hang: a run deletes
//! on several threads and reports each batch; the app's own reset moves the folder aside and deletes it in the background.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const REMOVING: &str = ".bacup-removing-";

/// Moves `dir` aside and deletes it in the background. A folder that cannot be renamed (a file in it is open) is
/// deleted here instead. Folders an earlier delete left behind (the app closed mid-way) are deleted too.
pub fn remove_dir_in_background(dir: &Path) -> io::Result<()> {
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else { return fs::remove_dir_all(dir) };
    let prefix = format!("{}{REMOVING}", name.to_string_lossy());
    let leftovers = fs::read_dir(parent).into_iter().flatten().flatten().map(|entry| entry.path());
    let mut aside: Vec<PathBuf> = leftovers.filter(|path| path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix))).collect();
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let moved = parent.join(format!("{prefix}{stamp}"));
    match fs::rename(dir, &moved) {
        Ok(()) => aside.push(moved),
        Err(_) => fs::remove_dir_all(dir)?,
    }
    if !aside.is_empty() {
        std::thread::spawn(move || aside.iter().for_each(|path| drop(fs::remove_dir_all(path))));
    }
    Ok(())
}

/// Deletes `dir` on 8 threads, calling `progress(deleted, total)` with file counts after each batch.
pub fn remove_dir_with_progress(dir: &Path, progress: &mut dyn FnMut(u64, u64)) -> io::Result<()> {
    use rayon::prelude::*;
    let files = || walkdir::WalkDir::new(dir).into_iter().flatten().filter(|entry| !entry.file_type().is_dir());
    let total = files().count() as u64;
    let pool = rayon::ThreadPoolBuilder::new().num_threads(8).build().map_err(io::Error::other)?;
    let mut deleted = 0;
    progress(deleted, total);
    let mut batch: Vec<PathBuf> = Vec::with_capacity(BATCH);
    let mut entries = files().map(walkdir::DirEntry::into_path).peekable();
    while entries.peek().is_some() {
        batch.clear();
        batch.extend(entries.by_ref().take(BATCH));
        // A file that will not go (read-only, open) is left to the remove_dir_all below, which reports it.
        pool.install(|| batch.par_iter().for_each(|file| drop(fs::remove_file(file))));
        deleted += batch.len() as u64;
        progress(deleted.min(total), total);
    }
    match fs::remove_dir_all(dir) {
        // Something else deleted it meanwhile, or the drive reports an emptied folder as missing.
        Err(error) if error.kind() == io::ErrorKind::NotFound => remove_what_is_left(dir),
        result => result,
    }
}

fn remove_what_is_left(dir: &Path) -> io::Result<()> {
    for entry in walkdir::WalkDir::new(dir).contents_first(true).into_iter().flatten() {
        let removed = if entry.file_type().is_dir() { fs::remove_dir(entry.path()) } else { fs::remove_file(entry.path()) };
        removed.or_else(|error| if error.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(error) })?;
    }
    Ok(())
}

const BATCH: usize = 2048;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_progress_delete_counts_every_file_and_removes_the_folder() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("SeventySix");
        for index in 0..(BATCH + 5) {
            let file = output.join(format!("data/{}/{index}.nif", index % 7));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, b"x").unwrap();
        }
        let mut seen = Vec::new();
        remove_dir_with_progress(&output, &mut |done, total| seen.push((done, total))).unwrap();
        assert!(!output.exists());
        let total = BATCH as u64 + 5;
        assert_eq!(seen, [(0, total), (BATCH as u64, total), (total, total)]);
    }

    #[test]
    fn a_folder_that_vanishes_during_the_delete_counts_as_deleted() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("FNV");
        fs::create_dir_all(output.join("data/meshes")).unwrap();
        fs::write(output.join("data/meshes/a.nif"), b"x").unwrap();
        remove_dir_with_progress(&output, &mut |done, total| {
            if done == total {
                fs::remove_dir_all(&output).unwrap();
            }
        })
        .unwrap();

        fs::create_dir_all(output.join("data/meshes")).unwrap();
        fs::write(output.join("data/meshes/a.nif"), b"x").unwrap();
        remove_what_is_left(&output).unwrap();
        assert!(!output.exists());
    }

    #[test]
    fn the_folder_is_gone_at_once_and_its_moved_copy_and_older_leftovers_are_deleted_later() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("SeventySix");
        fs::create_dir_all(output.join("data/meshes")).unwrap();
        fs::write(output.join("data/meshes/a.nif"), b"x").unwrap();
        let leftover = temp.path().join(format!("SeventySix{REMOVING}1"));
        fs::create_dir_all(&leftover).unwrap();
        let other = temp.path().join("Other");
        fs::create_dir_all(&other).unwrap();

        remove_dir_in_background(&output).unwrap();
        assert!(!output.exists());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while fs::read_dir(temp.path()).unwrap().count() > 1 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let left: Vec<_> = fs::read_dir(temp.path()).unwrap().flatten().map(|entry| entry.path()).collect();
        assert_eq!(left, [other]);
    }
}
