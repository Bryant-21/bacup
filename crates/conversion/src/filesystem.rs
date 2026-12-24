use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn is_link_like(path: &Path, metadata: &fs::Metadata) -> io::Result<bool> {
    if metadata.file_type().is_symlink() {
        return Ok(true);
    }
    let Some(parent) = path.parent() else {
        return Ok(false);
    };
    let Some(file_name) = path.file_name() else {
        return Ok(false);
    };
    Ok(fs::canonicalize(path)? != fs::canonicalize(parent)?.join(file_name))
}

fn remove_link(path: &Path) -> io::Result<()> {
    if fs::metadata(path).is_ok_and(|target| target.is_dir()) {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

fn remove_entry(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if is_link_like(path, &metadata)? {
        remove_link(path)
    } else if !metadata.is_dir() {
        fs::remove_file(path)
    } else {
        fs::remove_dir_all(path)
    }
}

pub fn remove_path(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if is_link_like(path, &metadata)? {
        return remove_link(path);
    }

    let resolved = fs::canonicalize(path)?;
    if resolved.parent().is_none() || resolved.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to remove filesystem root: {}", resolved.display()),
        ));
    }
    if !metadata.is_dir() {
        return fs::remove_file(resolved);
    }

    let children = fs::read_dir(&resolved)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<PathBuf>>>()?;
    for child in &children {
        remove_entry(child)?;
    }
    fs::remove_dir(resolved)
}

/// Walks `root` on the caller's worker-pool size (1 outside a pool), following symlinks, and collects what `visit` keeps, in thread order
/// (sort before using the order). Every ignore filter is off: `extracted/` is gitignored. `visit` returns `Break` to stop the walk.
pub(crate) fn walk_parallel<T: Send>(
    root: &Path,
    visit: impl Fn(Result<ignore::DirEntry, ignore::Error>) -> std::ops::ControlFlow<(), Option<T>> + Sync,
) -> Vec<T> {
    struct ThreadItems<'a, T> {
        items: Vec<T>,
        sink: &'a std::sync::Mutex<Vec<T>>,
    }
    impl<T> Drop for ThreadItems<'_, T> {
        fn drop(&mut self) {
            let mut sink = self.sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            sink.append(&mut self.items);
        }
    }
    let collected = std::sync::Mutex::new(Vec::new());
    ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .parents(false)
        .follow_links(true)
        .threads(crate::worker_pool::current_worker_count())
        .build_parallel()
        .run(|| {
            let mut local = ThreadItems { items: Vec::new(), sink: &collected };
            let visit = &visit;
            Box::new(move |result| match visit(result) {
                std::ops::ControlFlow::Continue(item) => {
                    local.items.extend(item);
                    ignore::WalkState::Continue
                }
                std::ops::ControlFlow::Break(()) => ignore::WalkState::Quit,
            })
        });
    collected.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_top_level_children() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("cleanup");
        for bucket in 0..4 {
            let directory = root.join(format!("bucket-{bucket}"));
            fs::create_dir_all(&directory).unwrap();
            for file in 0..8 {
                fs::write(directory.join(format!("file-{file}.bin")), b"data").unwrap();
            }
        }

        remove_path(&root).unwrap();

        assert!(!root.exists());
    }

    #[test]
    fn refuses_to_remove_filesystem_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().ancestors().last().unwrap();
        let error = remove_path(root).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
