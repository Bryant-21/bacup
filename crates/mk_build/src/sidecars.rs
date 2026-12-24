use crate::fsutil::verified_copy;
use crate::progress::Emit;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const STRING_EXTENSIONS: [&str; 3] = [".strings", ".dlstrings", ".ilstrings"];

/// `<plugin dir>/Strings/<stem>_*.{strings,dlstrings,ilstrings}`, sorted by path.
pub fn plugin_string_files(plugin: &Path) -> io::Result<Vec<PathBuf>> {
    let directory = plugin.parent().unwrap_or(Path::new("")).join("Strings");
    if !source_vfs::is_dir(&directory) {
        return Ok(Vec::new());
    }
    let prefix = format!("{}_", plugin.file_stem().unwrap_or_default().to_string_lossy().to_lowercase());
    let mut files = Vec::new();
    for entry in fs::read_dir(&directory)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        if source_vfs::is_file(&path) && name.starts_with(&prefix) && STRING_EXTENSIONS.iter().any(|ext| name.ends_with(ext)) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Language names that contain `_` themselves (the same spellings `esp::languages` accepts).
const UNDERSCORE_LANGUAGES: [&str; 4] = ["chinese_simplified", "chinese_traditional", "portuguese_brazil", "spanish_mexico"];

/// Whether lowercase `name_key` is a `<mod>_<lang>.*` or `<mod>.*` table of `mod_key`. Apart from
/// [`UNDERSCORE_LANGUAGES`], a language token has no `_`, so `<mod>_addon_en.strings` belongs to the plugin
/// `<mod>_Addon` and is not matched.
fn is_mod_string_table(name_key: &str, mod_key: &str) -> bool {
    match name_key.strip_prefix(mod_key) {
        Some(rest) => match rest.strip_prefix('_') {
            Some(language_and_ext) => {
                let language = language_and_ext.split_once('.').map_or(language_and_ext, |(language, _)| language);
                !language.contains('_') || UNDERSCORE_LANGUAGES.contains(&language)
            }
            None => rest.starts_with('.'),
        },
        None => false,
    }
}

/// Delete `Strings/<mod>_*` and `Strings/<mod>.*` tables (case-insensitive) except `keep` (lowercase names).
/// Returns the removed `Strings/<name>` paths; with `dry_run` nothing is deleted.
pub fn remove_loose_string_sidecars(
    game_data_dir: &Path,
    mod_name: &str,
    emit: Emit,
    stale: bool,
    dry_run: bool,
    keep: &HashSet<String>,
) -> io::Result<Vec<String>> {
    let strings_dir = game_data_dir.join("Strings");
    if !source_vfs::is_dir(&strings_dir) {
        return Ok(Vec::new());
    }
    let mod_key = mod_name.to_lowercase();
    let mut entries = Vec::new();
    for entry in fs::read_dir(&strings_dir)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        entries.push((name.to_lowercase(), name, path));
    }
    entries.sort();

    let mut removed = Vec::new();
    for (name_key, name, path) in entries {
        if !source_vfs::is_file(&path)
            || keep.contains(&name_key)
            || !name_key.ends_with("strings")
            || !is_mod_string_table(&name_key, &mod_key)
        {
            continue;
        }
        if !dry_run {
            fs::remove_file(&path)?;
        }
        if stale {
            emit(&format!("  Removed stale loose string: Strings/{name}"));
        } else {
            emit(&format!("Removed: Strings/{name}"));
        }
        removed.push(format!("Strings/{name}"));
    }
    Ok(removed)
}

/// Copy each precombine sidecar in `names` (see `archive_plan::precombine_sidecar_names`) from beside the
/// plugin or from `data_dir` into `target_data_dir`, and remove a deployed copy the mod no longer ships.
/// Returns the number copied.
pub fn deploy_precombine_sidecars(
    plugin: &Path,
    data_dir: &Path,
    target_data_dir: &Path,
    names: &[String],
    emit: Emit,
) -> io::Result<usize> {
    let plugin_dir = plugin.parent().unwrap_or(Path::new(""));
    let mut deployed = 0;
    for name in names {
        let source = [plugin_dir, data_dir].iter().map(|root| root.join(name)).find(|path| source_vfs::is_file(&path));
        let destination = target_data_dir.join(name);
        if let Some(source) = source {
            verified_copy(&source, &destination)?;
            deployed += 1;
            emit(&format!("  Copied: {name}"));
        } else if source_vfs::is_file(&destination) {
            fs::remove_file(&destination)?;
            emit(&format!("  Removed stale precombine sidecar: {name}"));
        }
    }
    Ok(deployed)
}
