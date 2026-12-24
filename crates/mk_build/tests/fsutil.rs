use mk_build::fsutil::{copy2_fast, move_archive, transfer_archive};
use std::fs::{self, File};

#[test]
fn copy2_fast_preserves_contents_and_mtime() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dest) = (dir.path().join("a.ba2"), dir.path().join("b.ba2"));
    fs::write(&src, b"data").unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400);
    File::options().write(true).open(&src).unwrap().set_modified(old).unwrap();
    copy2_fast(&src, &dest).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"data");
    assert_eq!(fs::metadata(&dest).unwrap().modified().unwrap(), old);
}

#[test]
fn move_archive_replaces_destination_and_removes_backup() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dest) = (dir.path().join("source.ba2"), dir.path().join("dest.ba2"));
    fs::write(&src, b"main").unwrap();
    fs::write(&dest, b"old").unwrap();
    move_archive(&src, &dest).unwrap();
    assert!(!src.exists());
    assert_eq!(fs::read(&dest).unwrap(), b"main");
    assert!(!dir.path().join("dest.ba2.old").exists());
}

#[test]
fn transfer_archive_modes() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dest) = (dir.path().join("a.ba2"), dir.path().join("b.ba2"));
    fs::write(&src, b"x").unwrap();
    transfer_archive(&src, &dest, "copy").unwrap();
    assert!(src.exists() && dest.exists());
    fs::remove_file(&dest).unwrap();
    transfer_archive(&src, &dest, "move").unwrap();
    assert!(!src.exists() && dest.exists());
    let err = transfer_archive(&src, &dest, "link").unwrap_err();
    assert!(err.to_string().contains("unsupported archive_transfer_mode: link"));
}
