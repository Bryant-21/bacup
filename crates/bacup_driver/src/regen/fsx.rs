use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use mk_build::fsutil::copy2_fast;

use crate::unified::sources::resolve_lenient;

/// Whether `output_root` is, is inside, or contains a protected path. Paths are resolved first; Windows compares case-insensitively.
pub fn overlaps_protected(output_root: &Path, protected: &[&Path]) -> bool {
    let output = comparable(&resolve_lenient(output_root));
    protected.iter().any(|path| {
        let protected = comparable(&resolve_lenient(path));
        output.starts_with(&protected) || protected.starts_with(&output)
    })
}

fn comparable(path: &Path) -> Vec<String> {
    path.components()
        .map(|part| {
            let text = part.as_os_str().to_string_lossy();
            if cfg!(windows) { text.to_lowercase() } else { text.into_owned() }
        })
        .collect()
}

pub fn casefold_child_dirs(parent: &Path, name: &str) -> io::Result<Vec<PathBuf>> {
    if !source_vfs::is_dir(&parent) {
        return Ok(Vec::new());
    }
    let folded = name.to_lowercase();
    let mut found = Vec::new();
    for entry in crate::util::named_fs::read_dir(parent)? {
        let path = entry?.path();
        if source_vfs::is_dir(&path) && path.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == folded) {
            found.push(path);
        }
    }
    Ok(found)
}

/// Hard-links multi-GB sidecars when possible; falls back to a `copy2` copy.
pub fn link_or_copy(src: &Path, dst: &Path) -> io::Result<()> {
    fs::hard_link(src, dst).or_else(|_| copy2_fast(src, dst))
}

/// Restores a cached file. A BTD4 is re-linked, because BTD4 writes replace by rename and a later
/// run must never mutate the cache copy.
pub fn restore_cached_file(src: &Path, dst: &Path) -> io::Result<()> {
    let is_btd4 = src.extension().is_some_and(|ext| ext.to_string_lossy().to_lowercase() == "btd4");
    if !is_btd4 {
        return copy2_fast(src, dst);
    }
    match fs::remove_file(dst) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    link_or_copy(src, dst)
}
