//! Without this check, a folder Windows keeps BACUP out of ends the run at its first archive.

use std::fs;
use std::path::Path;

/// `None` when a file can be made in `dir`, or in the nearest folder above it when `dir` does not exist yet.
/// `what` names the folder for the player and `fix` says what to do about it.
pub fn problem(what: &str, fix: &str, dir: &Path) -> Option<String> {
    let existing = dir.ancestors().find(|parent| parent.is_dir())?;
    let probe = existing.join(format!(".bacup-write-test-{}", std::process::id()));
    let error = fs::File::create(&probe).err();
    let _ = fs::remove_file(&probe);
    let error = error?;
    Some(format!(
        "BACUP cannot write to {what}, {}: {error}\n{fix} Windows can keep BACUP out of folders in Program Files, folders made \
         by a program that ran as administrator, and folders protected by Controlled folder access in Windows Security.",
        existing.display()
    ))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_refuses_files_is_named_and_a_good_one_stays_empty() {
        let temp = tempfile::tempdir().unwrap();
        let not_made_yet = temp.path().join("mods/SeventySix");
        assert_eq!(problem("the install folder", "Choose another.", &not_made_yet), None);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);

        let everyone_may_not_add_files = "*S-1-1-0:(WD)";
        let denied = std::process::Command::new("icacls").arg(temp.path()).args(["/deny", everyone_may_not_add_files]).output().unwrap();
        assert!(denied.status.success(), "{denied:?}");
        let text = problem("the install folder", "Choose another.", &not_made_yet).unwrap();
        assert!(text.contains(&temp.path().display().to_string()) && text.contains("os error 5"), "{text}");
        assert!(text.contains("Choose another."), "{text}");
    }
}
