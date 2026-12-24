use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::BuildError;

pub const XSE_PLUGIN_DIRS: &[(&str, &str)] = &[
    ("fo4", "F4SE"),
    ("skyrimse", "SKSE"),
    ("starfield", "SFSE"),
    ("fnv", "NVSE"),
    ("fo3", "FOSE"),
];

pub fn xse_plugin_dir_for(game: &str) -> Option<&'static str> {
    XSE_PLUGIN_DIRS
        .iter()
        .find(|(id, _)| *id == game)
        .map(|(_, dir)| *dir)
}

/// Auxiliary loose-asset roots an XSE/UI mod ships beside its `<XSE>/` tree. `Plugins` holds F4FS `.recx`
/// files, which F4FS reads only loose from `Data/Plugins/`.
pub const AUX_LOOSE_DIRS: &[&str] = &["PrismaUI_F4", "F4FS", "Plugins"];

/// Loose Data trees mirrored on the no-esp path only; the esp path packs them.
pub const XSE_LOOSE_DATA_DIRS: &[&str] = &["Meshes", "Textures", "Materials", "MCM"];

pub const ALWAYS_LOOSE_NAME: &str = "deploy_always_loose.json";

/// `(Data-relative target, mod-relative source)` pairs from `deploy_always_loose.json`, in file order.
pub fn always_loose_files(mod_dir: &Path) -> Result<Vec<(PathBuf, PathBuf)>, BuildError> {
    let listing = mod_dir.join(ALWAYS_LOOSE_NAME);
    if !source_vfs::is_file(&listing) {
        return Ok(Vec::new());
    }
    let text = source_vfs::read_to_string(&listing).map_err(|source| BuildError::Io {
        path: listing.clone(),
        source,
    })?;
    let document: serde_json::Value = serde_json::from_str(&text)
        .map_err(|err| BuildError::Message(format!("{}: {err}", listing.display())))?;
    let root = lexical_normalize(mod_dir);
    let mut files = Vec::new();
    let Some(entries) = document.get("files").and_then(|files| files.as_object()) else {
        return Ok(files);
    };
    for (target, source) in entries {
        let Some(source) = source.as_str() else {
            return Err(BuildError::Message(format!(
                "{}: always-loose source for {} is not a string",
                listing.display(),
                py_repr(target)
            )));
        };
        let relative = PathBuf::from(target.replace('\\', "/"));
        let resolved = lexical_normalize(&mod_dir.join(source));
        let unsafe_target = relative.as_os_str().is_empty()
            || relative.is_absolute()
            || relative.components().any(|part| part == Component::ParentDir);
        if unsafe_target || !path_starts_with(&resolved, &root) {
            return Err(BuildError::Message(format!(
                "{}: unsafe always-loose entry {} -> {}",
                listing.display(),
                py_repr(target),
                py_repr(source)
            )));
        }
        files.push((relative, resolved));
    }
    Ok(files)
}

/// `(absolute source, Scripts/-relative destination)` for every compiled `.pex`, sorted by casefolded
/// destination. `data/Scripts` fresh output overrides `Scripts/` staging; `Source/` folders are skipped.
pub fn compiled_script_files(mod_dir: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut scripts: BTreeMap<String, (PathBuf, PathBuf)> = BTreeMap::new();
    for root in [mod_dir.join("Scripts"), mod_dir.join("data").join("Scripts")] {
        if !source_vfs::is_dir(&root) {
            continue;
        }
        let mut paths: Vec<PathBuf> = walkdir::WalkDir::new(&root)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| entry.into_path())
            .collect();
        paths.sort();
        for path in paths {
            let Ok(relative) = path.strip_prefix(&root) else {
                continue;
            };
            let is_pex = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pex"));
            if !is_pex || is_under_source_dir(relative) {
                continue;
            }
            let destination = Path::new("Scripts").join(relative);
            scripts.insert(casefold(&destination), (path, destination));
        }
    }
    scripts.into_values().collect()
}

fn is_under_source_dir(relative: &Path) -> bool {
    let parts: Vec<_> = relative.components().collect();
    parts[..parts.len().saturating_sub(1)]
        .iter()
        .any(|part| part.as_os_str().to_string_lossy().eq_ignore_ascii_case("source"))
}

/// Python `repr()` of a str, so messages match Python's wording.
fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => out.extend(['\\', c]),
            c if (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)) => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

fn casefold(path: &Path) -> String {
    path.to_string_lossy().to_lowercase().replace('\\', "/")
}

pub(crate) fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Python's non-strict `Path.resolve()`: canonicalise the longest existing ancestor, append the rest.
pub(crate) fn resolve(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut tail = Vec::new();
    let mut head = absolute.as_path();
    loop {
        if let Ok(real) = fs::canonicalize(head) {
            let real = PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"));
            return tail.iter().rev().fold(real, |acc, part| acc.join(part));
        }
        match (head.parent(), head.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                head = parent;
            }
            _ => return absolute,
        }
    }
}

/// Component-wise prefix test; ASCII case-insensitive on Windows like `WindowsPath`.
pub(crate) fn path_starts_with(path: &Path, root: &Path) -> bool {
    let mut parts = path.components();
    root.components().all(|expected| {
        parts.next().is_some_and(|actual| {
            if cfg!(windows) {
                actual.as_os_str().to_string_lossy().eq_ignore_ascii_case(&expected.as_os_str().to_string_lossy())
            } else {
                actual == expected
            }
        })
    })
}

pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    path_starts_with(a, b) && a.components().count() == b.components().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, relative: &str, body: &[u8]) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    #[test]
    fn always_loose_files_are_listed_in_file_order() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            ALWAYS_LOOSE_NAME,
            br#"{"files": {"Interface/a.swf": "src/a.swf", "Movies/b.bk2": "src/sub/../b.bk2"}}"#,
        );
        let files = always_loose_files(dir.path()).unwrap();
        let targets: Vec<_> = files.iter().map(|(target, _)| target.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(targets, ["Interface/a.swf", "Movies/b.bk2"]);
        assert_eq!(files[1].1, dir.path().join("src").join("b.bk2"));
    }

    #[test]
    fn always_loose_files_rejects_unsafe_entries() {
        for body in [
            br#"{"files": {"../escape.swf": "a.swf"}}"#.as_slice(),
            br#"{"files": {"C:/abs.swf": "a.swf"}}"#.as_slice(),
            br#"{"files": {"ok.swf": "../outside.swf"}}"#.as_slice(),
            br#"{"files": {"ok.swf": 5}}"#.as_slice(),
        ] {
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), ALWAYS_LOOSE_NAME, body);
            assert!(always_loose_files(dir.path()).is_err(), "{}", String::from_utf8_lossy(body));
        }
    }

    #[test]
    fn compiled_scripts_prefer_data_scripts_and_skip_source_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "Scripts/B21/Controller.pex", b"old staging");
        write(root, "data/Scripts/B21/Controller.pex", b"new compiled script");
        write(root, "data/Scripts/B21/ArchiveOnly.pex", b"archive only");
        write(root, "data/Scripts/Source/Import.pex", b"import only");
        write(root, "data/Scripts/B21/notes.psc", b"source text");

        let scripts = compiled_script_files(root);
        let destinations: Vec<_> = scripts
            .iter()
            .map(|(_, destination)| destination.to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(destinations, ["Scripts/B21/ArchiveOnly.pex", "Scripts/B21/Controller.pex"]);
        assert_eq!(
            source_vfs::read(&scripts[1].0).unwrap(),
            b"new compiled script"
        );
    }
}
