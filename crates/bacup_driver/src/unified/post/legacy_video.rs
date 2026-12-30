//! FNV and FO3 `Video/**/*.bik` cinematics. FO4's Bink 2 player loads a Bink 1 file renamed to `.bk2`, so each is
//! copied under `Video/B21Legacy/` (never a vanilla FO4 path) with the subfolder kept. Scripts reach them through
//! the PlayBink lowering, which spells the same path (`conv_core::legacy_assets::legacy_video_relative`).

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use conv_core::legacy_assets::legacy_video_relative;

/// Copies every `.bik` under each root's `Video` folder to `<mod_path>/data/Video/B21Legacy/<subfolder>/<name>.bk2`;
/// the first root holding a name wins.
pub fn copy_legacy_videos(roots: &[PathBuf], mod_path: &Path) -> io::Result<usize> {
    let mut seen = HashSet::new();
    for root in roots {
        for entry in source_vfs::walk_files(root.join("Video")) {
            let Ok(relative) = entry.strip_prefix(root) else { continue };
            let Some(target) = legacy_video_relative(&relative.to_string_lossy()) else { continue };
            if !seen.insert(target.to_ascii_lowercase()) {
                continue;
            }
            let target = mod_path.join("data/Video").join(target);
            crate::util::named_fs::create_dir_all(target.parent().unwrap_or(mod_path))?;
            crate::util::named_fs::write(target, crate::util::named_fs::source::read(&entry)?)?;
        }
    }
    Ok(seen.len())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn write(path: PathBuf, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn biks_become_bk2_under_the_legacy_root_keeping_their_subfolder() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second, out) = (dir.path().join("first"), dir.path().join("second"), dir.path().join("mod"));
        write(first.join("Video/TheFrontier/TFChapter1.bik"), b"first");
        write(first.join("Video/FNVIntro.bik"), b"intro");
        write(first.join("Video/notes.txt"), b"skip");
        write(second.join("Video/TheFrontier/TFChapter1.bik"), b"second");
        write(second.join("Video/TheFrontier/TFChapter2a.bik"), b"two");

        assert_eq!(copy_legacy_videos(&[first, second], &out).unwrap(), 3);
        let video = out.join("data/Video/B21Legacy");
        assert_eq!(source_vfs::read(video.join("TheFrontier/TFChapter1.bk2")).unwrap(), b"first");
        assert_eq!(source_vfs::read(video.join("TheFrontier/TFChapter2a.bk2")).unwrap(), b"two");
        assert_eq!(source_vfs::read(video.join("FNVIntro.bk2")).unwrap(), b"intro");
        assert!(!video.join("notes.txt").exists() && !out.join("data/Video/TheFrontier").exists());
    }
}
