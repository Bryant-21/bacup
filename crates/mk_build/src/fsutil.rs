use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

#[cfg(windows)]
const FAST_COPY_MIN_BYTES: u64 = 64 * 1024 * 1024;

#[cfg(windows)]
fn copy_file_no_buffering(src: &Path, dest: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::CopyFileExW;
    const COPY_FILE_NO_BUFFERING: u32 = 0x1000;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (src_wide, dest_wide) = (wide(src), wide(dest));
    // SAFETY: both buffers are NUL-terminated and outlive the call; the optional pointers are null.
    let ok = unsafe {
        CopyFileExW(
            src_wide.as_ptr(),
            dest_wide.as_ptr(),
            None,
            std::ptr::null(),
            std::ptr::null_mut(),
            COPY_FILE_NO_BUFFERING,
        )
    };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn copy_mtime(src: &Path, dest: &Path) -> io::Result<()> {
    let modified = fs::metadata(src)?.modified()?;
    File::options().write(true).open(dest)?.set_modified(modified)
}

/// `shutil.copy2` semantics (contents, permissions, mtime); files of 64 MB and up take
/// unbuffered `CopyFileExW` on Windows and fall back to the plain copy if that fails.
pub fn copy2_fast(src: &Path, dest: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if fs::metadata(src).is_ok_and(|m| m.len() >= FAST_COPY_MIN_BYTES)
        && copy_file_no_buffering(src, dest).is_ok()
        && copy_mtime(src, dest).is_ok()
    {
        return Ok(());
    }
    source_vfs::copy(src, dest)?;
    copy_mtime(src, dest)
}

fn file_sha256(path: &Path) -> io::Result<String> {
    let mut file = source_vfs::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Copy, then compare SHA-256 so a stale destination (file held open, AV, sync) is named, not chased.
pub fn verified_copy(src: &Path, dest: &Path) -> io::Result<()> {
    copy2_fast(src, dest)?;
    let src_sha = file_sha256(src)?;
    let dest_sha = file_sha256(dest)?;
    if src_sha != dest_sha {
        let src_size = fs::metadata(src)?.len();
        let dest_size = fs::metadata(dest)?.len();
        let name = dest.file_name().unwrap_or_default().to_string_lossy();
        return Err(io::Error::other(format!(
            "deploy verify failed for {name}: src ({src_size}b sha={}) != dest ({dest_size}b sha={}). \
             Common causes: CK has the file open (close CK, retry); another process wrote to {} \
             mid-copy; the destination filesystem is being mirrored/synced.",
            &src_sha[..16],
            &dest_sha[..16],
            dest.display()
        )));
    }
    Ok(())
}

fn is_cross_device(err: &io::Error) -> bool {
    // ERROR_NOT_SAME_DEVICE on Windows, EXDEV elsewhere.
    err.raw_os_error() == Some(if cfg!(windows) { 17 } else { 18 })
}

/// Replace `dest` with `src`; a failure restores the previous `dest`.
pub fn move_archive(src: &Path, dest: &Path) -> io::Result<()> {
    move_archive_with(src, dest, &|from, to| fs::rename(from, to), &copy2_fast)
}

fn move_archive_with(
    src: &Path,
    dest: &Path,
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
    copy: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let mut backup_name = dest.file_name().unwrap_or_default().to_os_string();
    backup_name.push(".old");
    let backup: PathBuf = dest.with_file_name(backup_name);
    if source_vfs::exists(&backup) {
        fs::remove_file(&backup)?;
    }
    let had_dest = source_vfs::exists(&dest);
    if had_dest {
        fs::rename(dest, &backup)?;
    }
    let moved = rename(src, dest).or_else(|err| {
        if !is_cross_device(&err) {
            return Err(err);
        }
        copy(src, dest)?;
        let (src_size, dest_size) = (fs::metadata(src)?.len(), fs::metadata(dest)?.len());
        if src_size != dest_size {
            return Err(io::Error::other(format!(
                "cross-volume archive move size mismatch: {src_size} != {dest_size}"
            )));
        }
        fs::remove_file(src)
    });
    match moved {
        Ok(()) => {
            if source_vfs::exists(&backup) {
                fs::remove_file(&backup)?;
            }
            Ok(())
        }
        Err(err) => {
            if source_vfs::exists(&dest) {
                let _ = fs::remove_file(dest);
            }
            if had_dest && source_vfs::exists(&backup) {
                let _ = fs::rename(&backup, dest);
            }
            Err(err)
        }
    }
}

/// `mode` is `"copy"` or `"move"`.
pub fn transfer_archive(src: &Path, dest: &Path, mode: &str) -> io::Result<()> {
    match mode {
        "copy" => copy2_fast(src, dest),
        "move" => move_archive(src, dest),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("unsupported archive_transfer_mode: {mode}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cross_device() -> io::Error {
        io::Error::from_raw_os_error(if cfg!(windows) { 17 } else { 18 })
    }

    #[test]
    fn cross_volume_move_falls_back_to_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dest) = (dir.path().join("source.ba2"), dir.path().join("dest.ba2"));
        fs::write(&src, b"new archive").unwrap();
        fs::write(&dest, b"old archive").unwrap();
        let copied = std::cell::RefCell::new(Vec::new());
        let rename = |from: &Path, to: &Path| {
            if from == src { Err(cross_device()) } else { fs::rename(from, to) }
        };
        let copy = |from: &Path, to: &Path| {
            copied.borrow_mut().push((from.to_path_buf(), to.to_path_buf()));
            copy2_fast(from, to)
        };
        move_archive_with(&src, &dest, &rename, &copy).unwrap();
        assert_eq!(*copied.borrow(), vec![(src.clone(), dest.clone())]);
        assert!(!src.exists());
        assert_eq!(source_vfs::read(&dest).unwrap(), b"new archive");
        assert!(!dir.path().join("dest.ba2.old").exists());
    }

    #[test]
    fn failed_cross_volume_move_restores_previous_destination() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dest) = (dir.path().join("source.ba2"), dir.path().join("dest.ba2"));
        fs::write(&src, b"second archive").unwrap();
        fs::write(&dest, b"old archive again").unwrap();
        let rename = |_: &Path, _: &Path| Err(cross_device());
        let copy = |_: &Path, to: &Path| {
            fs::write(to, b"partial")?;
            Err(io::Error::other("copy failed"))
        };
        let err = move_archive_with(&src, &dest, &rename, &copy).unwrap_err();
        assert!(err.to_string().contains("copy failed"));
        assert_eq!(source_vfs::read(&src).unwrap(), b"second archive");
        assert_eq!(source_vfs::read(&dest).unwrap(), b"old archive again");
        assert!(!dir.path().join("dest.ba2.old").exists());
    }
}
