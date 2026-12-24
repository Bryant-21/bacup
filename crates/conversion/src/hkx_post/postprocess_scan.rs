use std::path::{Path, PathBuf};

pub(crate) fn mesh_roots_for_mod_path(mod_path: &Path) -> Vec<PathBuf> {
    [
        mod_path.join("data").join("Meshes"),
        mod_path.join("meshes"),
    ]
    .into_iter()
    .filter(|path| source_vfs::is_dir(&path))
    .collect()
}

pub(crate) fn contains_ascii_case_insensitive(data: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && data.windows(needle.len()).any(|window| {
            window
                .iter()
                .zip(needle)
                .all(|(actual, expected)| actual.eq_ignore_ascii_case(expected))
        })
}

pub(crate) fn contains_animation_class(data: &[u8]) -> bool {
    contains_ascii_case_insensitive(data, b"hkaSplineCompressedAnimation")
        || contains_ascii_case_insensitive(data, b"hkaInterleavedUncompressedAnimation")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_only_generated_precombine_geometry_at_mesh_root() {
        let temp = tempfile::tempdir().unwrap();
        let meshes = temp.path().join("MeShEs");
        std::fs::create_dir_all(meshes.join("pReCoMbInEd")).unwrap();
        std::fs::create_dir_all(meshes.join("Actors/Meshes/PreCombined")).unwrap();
        std::fs::write(meshes.join("other.hkx"), []).unwrap();
        let entries: Vec<_> = read_asset_dir(&meshes, &meshes)
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(entries.len(), 2);
        assert!(
            entries
                .iter()
                .any(|entry| entry.file_name() == "Actors" && entry_is_dir(entry))
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.file_name() == "other.hkx" && !entry_is_dir(entry))
        );
        assert_eq!(
            read_asset_dir(&meshes.join("Actors/Meshes"), &meshes)
                .unwrap()
                .count(),
            1
        );
    }
}
use std::fs::DirEntry;

#[derive(Default)]
pub(crate) struct BehaviorNamesCache {
    entries: std::collections::HashMap<
        std::path::PathBuf,
        havok_native::behavior_clip_names::BehaviorNames,
    >,
    pub hits: usize,
}

impl BehaviorNamesCache {
    fn key(path: &Path) -> std::path::PathBuf {
        if cfg!(windows) {
            std::path::PathBuf::from(path.to_string_lossy().replace('\\', "/").to_lowercase())
        } else {
            path.to_path_buf()
        }
    }

    /// Parses, in parallel, every file a later `clips_in` of these directories reads.
    pub fn prefill_clips_in<'a>(&mut self, directories: impl IntoIterator<Item = &'a Path>) {
        use rayon::prelude::*;
        let mut seen = std::collections::HashSet::new();
        let paths: Vec<_> = directories
            .into_iter()
            .flat_map(hkx_files_in)
            .filter(|path| {
                !self.entries.contains_key(&Self::key(path)) && seen.insert(Self::key(path))
            })
            .collect();
        let names: Vec<_> = paths
            .par_iter()
            .map(|path| havok_native::behavior_clip_names::read_behavior_names(path))
            .collect();
        for (path, names) in paths.iter().zip(names) {
            self.entries.insert(Self::key(path), names);
        }
    }

    pub fn get(&mut self, path: &Path) -> &havok_native::behavior_clip_names::BehaviorNames {
        match self.entries.entry(Self::key(path)) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                self.hits += 1;
                entry.into_mut()
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(havok_native::behavior_clip_names::read_behavior_names(path))
            }
        }
    }

    pub fn clips_in(&mut self, directory: &Path) -> std::collections::HashSet<String> {
        let mut names = std::collections::HashSet::new();
        for path in hkx_files_in(directory) {
            names.extend(self.get(&path).clips.iter().cloned());
        }
        names
    }

    pub fn files(&self) -> usize {
        self.entries.len()
    }
}

fn hkx_files_in(directory: &Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("hkx"))
        })
        .collect()
}

/// Each item must touch only files no other item reads or writes.
pub(crate) fn count_par<T: Sync>(items: &[T], changed: impl Fn(&T) -> bool + Sync) -> u32 {
    use rayon::prelude::*;
    items.par_iter().filter(|item| changed(item)).count() as u32
}

pub(crate) fn read_asset_dir(
    dir: &Path,
    scan_root: &Path,
) -> std::io::Result<impl Iterator<Item = std::io::Result<DirEntry>>> {
    let mesh_root = dir == scan_root
        && dir
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("meshes"));
    Ok(std::fs::read_dir(dir)?.filter(move |entry| {
        // Engine-generated precombine geometry contains no animation assets.
        !mesh_root
            || !entry.as_ref().is_ok_and(|entry| {
                entry.file_name().eq_ignore_ascii_case("precombined") && entry_is_dir(entry)
            })
    }))
}

pub(crate) fn entry_is_dir(entry: &DirEntry) -> bool {
    entry
        .file_type()
        .map(|kind| {
            if kind.is_symlink() {
                source_vfs::is_dir(entry.path())
            } else {
                kind.is_dir()
            }
        })
        .unwrap_or_else(|_| source_vfs::is_dir(&entry.path()))
}
