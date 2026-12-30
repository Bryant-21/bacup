//! A user mod's loose `config/**` (JIP INI data its scripts read through FileExists / GetINI*). Fusion:JIP resolves
//! those paths under `Data\config\` from loose files only, so each is copied to `data/config/` and listed always-loose.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The folders whose files ship loose under `data/<this name>/`; a root's folder of the same name in any case matches.
/// `KEYWORDS` holds the KEYWORDS framework's tag INIs (also `Keywords/` in Nova Arizona), which its `gr_` script reads
/// through `GetFilesInFolder "KEYWORDS"` and `GetINISection ... "..\KEYWORDS\x.ini"`, both resolving under `Data\`.
const SHIPPED_FOLDERS: [&str; 2] = ["config", "KEYWORDS"];

/// Copies every file under each root's `config` and `KEYWORDS` folders to `<mod_path>/data/<folder>/<same relative
/// path>`; the first root holding a path wins.
pub fn copy_legacy_config(roots: &[PathBuf], mod_path: &Path) -> io::Result<usize> {
    let mut seen = HashSet::new();
    for root in roots {
        for folder in SHIPPED_FOLDERS {
            // The folder's case varies by mod (`Config` in The Frontier, `Keywords` in Nova Arizona).
            let Some(source) = fs::read_dir(root).into_iter().flatten().flatten().find(|entry| entry.file_name().eq_ignore_ascii_case(folder) && source_vfs::is_dir(&entry.path())).map(|entry| entry.path()) else { continue };
            for entry in walkdir::WalkDir::new(&source).into_iter().flatten().filter(|entry| entry.file_type().is_file()) {
                let Ok(relative) = entry.path().strip_prefix(&source) else { continue };
                if !seen.insert(format!("{folder}/{}", relative.to_string_lossy().to_ascii_lowercase())) {
                    continue;
                }
                let target = mod_path.join("data").join(folder).join(relative);
                crate::util::named_fs::create_dir_all(target.parent().unwrap_or(mod_path))?;
                crate::util::named_fs::source::copy(entry.path(), target)?;
            }
        }
    }
    Ok(seen.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: PathBuf, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn config_files_land_under_data_config_first_root_wins() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second, out) = (dir.path().join("first"), dir.path().join("second"), dir.path().join("mod"));
        write(first.join("Config/TheFrontier/TFDC/TFDCBuggy.ini"), b"first");
        write(second.join("config/TheFrontier/TFDC/TFDCBuggy.ini"), b"second");
        write(second.join("config/TheFrontier/TFDC/TFDCVanA.ini"), b"van");
        write(second.join("Textures/x.dds"), b"skip");

        assert_eq!(copy_legacy_config(&[first, second], &out).unwrap(), 2);
        let config = out.join("data/config/TheFrontier/TFDC");
        assert_eq!(source_vfs::read(config.join("TFDCBuggy.ini")).unwrap(), b"first");
        assert_eq!(source_vfs::read(config.join("TFDCVanA.ini")).unwrap(), b"van");
        assert!(!out.join("data/Textures").exists());
    }

    #[test]
    fn keyword_inis_land_under_data_keywords_whatever_the_folders_case() {
        let dir = tempfile::tempdir().unwrap();
        let (framework, nova, out) = (dir.path().join("framework"), dir.path().join("nova"), dir.path().join("mod"));
        write(framework.join("KEYWORDS/baseModButtonsNV.ini"), b"framework");
        write(nova.join("Keywords/AZ.ini"), b"nova");
        write(nova.join("Keywords/baseModButtonsNV.ini"), b"nova");

        assert_eq!(copy_legacy_config(&[framework, nova], &out).unwrap(), 2);
        assert_eq!(source_vfs::read(out.join("data/KEYWORDS/baseModButtonsNV.ini")).unwrap(), b"framework");
        assert_eq!(source_vfs::read(out.join("data/KEYWORDS/AZ.ini")).unwrap(), b"nova");
    }
}
