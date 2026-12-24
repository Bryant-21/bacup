//! Refuses to ship a binary that names a folder of the machine it was built on.
//!
//! `__FILE__`, `std::source_location` and Rust's panic locations put source paths into DLLs and EXEs. Builds trim them
//! (tools/xmake/sccache.lua, devtools/ship/companion_mods.ps1); this is the check that they did. Vendor libraries hold
//! their own makers' paths, so only this machine's build roots count.

use std::fs;
use std::path::{Path, PathBuf};

/// Random bytes can spell a drive root; a path has at least this much readable text after it.
const MIN_TAIL: usize = 8;
const SHOWN: usize = 160;

/// The user's profile folder, and the drive `project` is on (the project folder alone when that is the system drive).
/// On a CI runner only the project folder: its profile and drive names are in vendor libraries built on the same service.
pub fn build_roots(project: &Path) -> Vec<String> {
    let project = std::path::absolute(project).unwrap_or_else(|_| project.to_path_buf()).to_string_lossy().replace('/', "\\");
    let project = project.trim_start_matches(r"\\?\").trim_end_matches('\\').to_string();
    if std::env::var_os("CI").is_some() {
        return vec![project + "\\"];
    }
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let on_system_drive = project.get(..2).is_none_or(|drive| drive.eq_ignore_ascii_case(&system));
    let mut roots = vec![if on_system_drive { project } else { project[..2].to_string() } + "\\"];
    roots.extend(std::env::var("USERPROFILE").ok().map(|home| home.trim_end_matches('\\').to_string() + "\\"));
    roots
}

/// The text at `at`, as the code unit every `step` bytes; `None` past the end or for a wide character above 0xFF.
fn unit(data: &[u8], at: usize, step: usize) -> Option<u8> {
    let byte = *data.get(at)?;
    (step == 1 || data.get(at + 1) == Some(&0)).then_some(byte)
}

/// Matches `root` at `start` whatever its case and slashes, escaped (`\\`) ones included. Returns where it ends.
fn match_root(data: &[u8], start: usize, step: usize, root: &[u8]) -> Option<usize> {
    let mut at = start;
    for &want in root {
        let got = unit(data, at, step)?;
        let same = if want == b'\\' { matches!(got, b'\\' | b'/') } else { got.eq_ignore_ascii_case(&want) };
        if !same {
            return None;
        }
        at += step;
        if got == b'\\' && unit(data, at, step) == Some(b'\\') {
            at += step;
        }
    }
    Some(at)
}

/// The first path under one of `roots` in `data`, as narrow or UTF-16 text.
pub fn find_local_path(data: &[u8], roots: &[String]) -> Option<String> {
    let colons = data.iter().enumerate().filter(|(_, byte)| **byte == b':').map(|(at, _)| at);
    for colon in colons {
        for step in [1, 2] {
            let Some(start) = colon.checked_sub(step) else { continue };
            // "api://" is no drive. Any other text may run into the path: Rust stores strings without a gap.
            let link = [1, 2].iter().all(|i| unit(data, colon + i * step, step) == Some(b'/'));
            if link && start.checked_sub(step).and_then(|before| unit(data, before, step)).is_some_and(|c| c.is_ascii_alphanumeric()) {
                continue;
            }
            for root in roots {
                let Some(end) = match_root(data, start, step, root.as_bytes()) else { continue };
                let text = |from: usize| (from..).step_by(step).map_while(|at| unit(data, at, step)).take_while(|c| (0x20..=0x7e).contains(c));
                if text(end).take(MIN_TAIL).count() == MIN_TAIL {
                    return Some(text(start).take(SHOWN).map(char::from).collect());
                }
            }
        }
    }
    None
}

/// Every DLL, EXE, PDB and PEX in `paths` (files or folders) that holds a path under `roots` is an error.
pub fn refuse_local_paths(paths: &[PathBuf], roots: &[String]) -> Result<(), String> {
    let mut found = Vec::new();
    for path in paths {
        for entry in walkdir::WalkDir::new(path).sort_by_file_name() {
            let entry = entry.map_err(|e| e.to_string())?;
            let binary = entry.path().extension().and_then(|e| e.to_str()).is_some_and(|e| ["dll", "exe", "pdb", "pex"].iter().any(|b| e.eq_ignore_ascii_case(b)));
            if !binary || !entry.file_type().is_file() {
                continue;
            }
            let data = fs::read(entry.path()).map_err(|e| format!("{}: {e}", entry.path().display()))?;
            if let Some(leak) = find_local_path(&data, roots) {
                found.push(format!("{} -> {leak}", entry.path().display()));
            }
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Local paths in {} file(s); nothing with one may ship. Rebuild what they come from (delete its build folder if it is up to date):\n  {}",
        found.len(),
        found.join("\n  ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> Vec<String> {
        vec![r"Q:\".into(), r"D:\People\builder\".into()]
    }

    fn wide(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn finds_paths_of_this_machine_in_narrow_and_wide_text() {
        for path in [
            r"Q:\worktrees\other\lib\include\F4SE/Interfaces.h",
            r"D:\People\builder\.cargo\registry\src\lib.rs",
            r"d:/people/BUILDER/.cargo/registry/src/lib.rs",
            r"D:\People\builder\CARGO~1\registry\mem.c",
            r"Q:\\worktrees\\escaped\\in\\json.cpp",
        ] {
            for text in [path.as_bytes().to_vec(), wide(path)] {
                for pad in [&b"\0\0"[..], b"\0\0\0", b"\x01\xff"] {
                    let data = [pad, &text[..], b"\0\0"].concat();
                    assert_eq!(find_local_path(&data, &roots()).as_deref(), Some(path));
                }
            }
        }
    }

    #[test]
    fn finds_a_path_right_behind_other_text() {
        let path = r"Q:\worktrees\crates\havok";
        assert_eq!(find_local_path(format!("havok{path}").as_bytes(), &roots()).as_deref(), Some(path));
        assert_eq!(find_local_path(&wide(&format!("havok{path}")), &roots()).as_deref(), Some(path));
    }

    #[test]
    fn leaves_other_makers_paths_links_and_noise_alone() {
        for text in [
            r"C:\dvs\p4\build\sw\devrel\util-log.cpp",
            r"D:\People\someone\Documents\obj\Vendor.pdb",
            r"C:\Program Files\RenderDoc\renderdoc.dll",
            r"lib\commonlibf4\include\F4SE/Interfaces.h",
            "faq://modkit21/worktrees/other",
            "Q:\\\u{1}\u{2}ab",
        ] {
            assert_eq!(find_local_path(text.as_bytes(), &roots()), None, "{text}");
            assert_eq!(find_local_path(&wide(text), &roots()), None, "{text}");
        }
    }

    #[test]
    fn names_each_binary_with_a_local_path_and_ignores_other_files() {
        let temp = tempfile::tempdir().unwrap();
        let plugins = temp.path().join("F4SE/Plugins");
        fs::create_dir_all(&plugins).unwrap();
        fs::write(plugins.join("Clean.dll"), b"lib\\include\\a.h").unwrap();
        fs::write(plugins.join("notes.txt"), br"Q:\worktrees\other\a.h").unwrap();
        let all = [temp.path().to_path_buf()];
        refuse_local_paths(&all, &roots()).unwrap();

        fs::write(plugins.join("Leaky.DLL"), br"Q:\worktrees\other\a.h").unwrap();
        fs::write(plugins.join("Leaky.pdb"), wide(r"Q:\worktrees\other\a.h")).unwrap();
        let error = refuse_local_paths(&all, &roots()).unwrap_err();
        assert!(error.contains("Leaky.DLL -> Q:\\worktrees") && error.contains("Leaky.pdb") && !error.contains("Clean"), "{error}");
    }
}
