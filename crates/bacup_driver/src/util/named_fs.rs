//! `std::fs` calls whose errors name the file. A bare "The system cannot find the file specified. (os error 2)" that
//! ends a run hours in tells neither the player nor us anything. The error kind is kept.

use std::fs::{self, File, Metadata, ReadDir};
use std::io;
use std::path::Path;

fn named<T>(path: &Path, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

fn between<T>(from: &Path, to: &Path, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{} -> {}: {error}", from.display(), to.display())))
}

pub fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    named(path.as_ref(), fs::read(&path))
}

pub fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    named(path.as_ref(), fs::read_to_string(&path))
}

pub fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> io::Result<()> {
    named(path.as_ref(), fs::write(&path, contents))
}

pub fn open(path: impl AsRef<Path>) -> io::Result<File> {
    named(path.as_ref(), File::open(&path))
}

pub fn create(path: impl AsRef<Path>) -> io::Result<File> {
    named(path.as_ref(), File::create(&path))
}

pub fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    named(path.as_ref(), fs::create_dir_all(&path))
}

pub fn read_dir(path: impl AsRef<Path>) -> io::Result<ReadDir> {
    named(path.as_ref(), fs::read_dir(&path))
}

pub fn metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
    named(path.as_ref(), fs::metadata(&path))
}

pub fn remove_file(path: impl AsRef<Path>) -> io::Result<()> {
    named(path.as_ref(), fs::remove_file(&path))
}

pub fn remove_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    named(path.as_ref(), fs::remove_dir_all(&path))
}

pub fn copy(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<u64> {
    between(from.as_ref(), to.as_ref(), fs::copy(&from, &to))
}

pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    between(from.as_ref(), to.as_ref(), fs::rename(&from, &to))
}

/// The same for files that may sit in a mounted archive.
pub mod source {
    use super::*;

    pub fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        named(path.as_ref(), source_vfs::read(&path))
    }

    pub fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
        named(path.as_ref(), source_vfs::read_to_string(&path))
    }

    pub fn open(path: impl AsRef<Path>) -> io::Result<source_vfs::SourceFile> {
        named(path.as_ref(), source_vfs::open(&path))
    }

    pub fn copy(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<u64> {
        between(from.as_ref(), to.as_ref(), source_vfs::copy(&from, &to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_is_named_and_keeps_its_kind() {
        let temp = tempfile::tempdir().unwrap();
        let gone = temp.path().join("gone.nif");
        for error in [read(&gone).unwrap_err(), rename(&gone, temp.path().join("to")).unwrap_err()] {
            assert_eq!(error.kind(), io::ErrorKind::NotFound);
            assert!(error.to_string().contains("gone.nif") && error.to_string().contains("os error 2"), "{error}");
        }
    }
}
