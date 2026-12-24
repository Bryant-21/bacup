//! FO4 `[Archive]` list editor shared by regen and the mod builder. Reads are `utf-8-sig` with universal-newline
//! normalisation; writes are UTF-8 with `\n` expanded to `\r\n` on Windows.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::BuildError;

pub const ARCHIVE_SECTION: &str = "Archive";
pub const MAIN_KEY: &str = "SResourceArchiveList";
pub const ANIMATION_KEY: &str = "SResourceArchiveList2";
pub const TEXTURE_KEY: &str = "sResourceIndexFileList";
pub const MANAGED_KEYS: [&str; 3] = [MAIN_KEY, ANIMATION_KEY, TEXTURE_KEY];
const CK_REMOVED_KEYS: [&str; 2] = ["SResourceArchiveMemoryCacheList", "sResourceStartUpArchiveList"];
const CK_TEXTURE_ARCHIVES: [&str; 2] = ["CreationKit - Textures.ba2", "Fallout4 - TexturesPatch.ba2"];

/// The regen pipeline and the mod builder differ in behaviour, so each caller passes its own flavor:
/// - `_ps` archives: Regen skips only `_xbox`; Builder skips `_xbox` and `_ps` and strips `_ps` from the label base.
/// - Key routing: Regen sends Textures/LODTextures/TerrainTextures to `sResourceIndexFileList`; Builder only Textures.
/// - Plugin stem match: Regen splits the archive stem at the last " - ", Builder at the first.
/// - `reconcile`, `cleanup_ck_overrides` and `ini_state` exist only in Regen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IniFlavor {
    Regen,
    Builder,
}

impl IniFlavor {
    fn skipped_suffixes(self) -> &'static [&'static str] {
        match self {
            Self::Regen => &["_xbox"],
            Self::Builder => &["_xbox", "_ps"],
        }
    }
}

type Result<T> = std::result::Result<T, BuildError>;

fn io_err(path: &Path, source: std::io::Error) -> BuildError {
    BuildError::Io { path: path.to_path_buf(), source }
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// Python `str.splitlines(keepends=True)`.
fn splitlines_keepends(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(c);
        let breaks = match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    cur.push(chars.next().unwrap());
                }
                true
            }
            '\n' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}' => true,
            _ => false,
        };
        if breaks {
            lines.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// Missing file reads as no lines (callers that must distinguish check `is_file` first).
pub fn read_lines(path: &Path) -> Result<Vec<String>> {
    if !source_vfs::is_file(&path) {
        return Ok(Vec::new());
    }
    let bytes = source_vfs::read(path).map_err(|e| io_err(path, e))?;
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    let text = std::str::from_utf8(bytes)
        .map_err(|e| io_err(path, std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;
    Ok(splitlines_keepends(&text.replace("\r\n", "\n").replace('\r', "\n")))
}

/// Every `\n` becomes `\r\n` on Windows, like a text-mode write.
pub(crate) fn to_native_newlines(text: &str) -> String {
    if cfg!(windows) { text.replace('\n', "\r\n") } else { text.to_string() }
}

pub fn write_lines(path: &Path, lines: &[String], create_parent: bool) -> Result<()> {
    if create_parent && let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    }
    fs::write(path, to_native_newlines(&lines.concat())).map_err(|e| io_err(path, e))
}

pub fn section_bounds(lines: &[String], section: &str) -> Option<(usize, usize)> {
    let header = format!("[{}]", lower(section));
    let start = lines.iter().position(|l| lower(l.trim()) == header)?;
    let end = lines
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, l)| {
            let s = l.trim();
            s.starts_with('[') && s.ends_with(']')
        })
        .map_or(lines.len(), |(i, _)| i);
    Some((start, end))
}

pub fn ensure_section(lines: &mut Vec<String>, section: &str) -> (usize, usize) {
    if let Some(b) = section_bounds(lines, section) {
        return b;
    }
    if let Some(last) = lines.last_mut()
        && !last.ends_with(['\n', '\r'])
    {
        last.push('\n');
    }
    if lines.last().is_some_and(|l| !l.trim().is_empty()) {
        lines.push("\n".into());
    }
    lines.push(format!("[{section}]\n"));
    (lines.len() - 1, lines.len())
}

fn key_value(line: &str) -> Option<(String, String)> {
    let s = line.trim();
    if s.is_empty() || s.starts_with(['#', ';']) {
        return None;
    }
    let (k, v) = line.split_once('=')?;
    Some((k.trim().to_string(), v.trim().to_string()))
}

pub fn line_newline(line: &str) -> &'static str {
    if line.ends_with("\r\n") {
        "\r\n"
    } else if line.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

/// Inserts `line` at `index`, first terminating the line before it when that is the file's last line and it has no
/// newline, so the new key never lands on the end of the previous one.
pub fn insert_line(lines: &mut Vec<String>, index: usize, line: String) {
    if index > 0
        && let Some(previous) = lines.get_mut(index - 1)
        && !previous.ends_with(['\n', '\r'])
    {
        previous.push('\n');
    }
    lines.insert(index, line);
}

fn list_values(value: &str) -> Vec<String> {
    value.split(',').map(str::trim).filter(|p| !p.is_empty()).map(String::from).collect()
}

/// `(line index, key as written, values)` of the first line for `key` inside `(start, end)`.
pub fn find_key_line(
    lines: &[String],
    start: usize,
    end: usize,
    key: &str,
) -> Option<(usize, String, Vec<String>)> {
    let want = lower(key);
    (start + 1..end).find_map(|i| {
        let (k, v) = key_value(&lines[i])?;
        (lower(&k) == want).then(|| (i, k, list_values(&v)))
    })
}

/// Returns `(changed, new end)`.
pub fn remove_keys(lines: &mut Vec<String>, start: usize, mut end: usize, keys: &[&str]) -> (bool, usize) {
    let keys: Vec<String> = keys.iter().map(|k| lower(k)).collect();
    let mut changed = false;
    let mut i = start + 1;
    while i < end {
        match key_value(&lines[i]) {
            Some((k, _)) if keys.contains(&lower(&k)) => {
                lines.remove(i);
                end -= 1;
                changed = true;
            }
            _ => i += 1,
        }
    }
    (changed, end)
}

fn remove_archive_values(lines: &mut [String], start: usize, end: usize, key: &str, names: &[&str]) -> bool {
    let Some((i, line_key, existing)) = find_key_line(lines, start, end, key) else {
        return false;
    };
    let removed: Vec<String> = names.iter().map(|n| lower(n)).collect();
    let kept: Vec<String> = existing.iter().filter(|v| !removed.contains(&lower(v))).cloned().collect();
    if kept == existing {
        return false;
    }
    lines[i] = format!("{line_key}={}{}", kept.join(", "), line_newline(&lines[i]));
    true
}

fn path_name(s: &str) -> &str {
    s.rsplit(['/', '\\']).next().unwrap_or(s)
}

fn split_suffix(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

fn stem(s: &str) -> &str {
    split_suffix(path_name(s)).0
}

fn is_ba2(s: &str) -> bool {
    split_suffix(path_name(s)).1.eq_ignore_ascii_case(".ba2")
}

fn label_base(archive: &str, flavor: IniFlavor) -> String {
    let mut stem = stem(archive);
    if let Some(suffix) = flavor.skipped_suffixes().iter().find(|s| lower(stem).ends_with(**s)) {
        stem = &stem[..stem.len() - suffix.len()];
    }
    match stem.rsplit_once(" - ") {
        Some((_, label)) => label.trim_end_matches(|c: char| c.is_ascii_digit()).to_string(),
        None => String::new(),
    }
}

pub fn archive_key_for(archive_name: &str, flavor: IniFlavor) -> Option<&'static str> {
    if !is_ba2(archive_name) {
        return None;
    }
    let base = label_base(path_name(archive_name), flavor);
    if base.is_empty() {
        return None;
    }
    Some(match (base.as_str(), flavor) {
        ("Textures", _) | ("LODTextures" | "TerrainTextures", IniFlavor::Regen) => TEXTURE_KEY,
        ("Animations", _) => ANIMATION_KEY,
        _ => MAIN_KEY,
    })
}

/// Basenames, first spelling wins, case-insensitive dedupe.
pub fn unique_archive_names<S: AsRef<str>>(names: &[S]) -> Vec<String> {
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for n in names {
        let name = path_name(n.as_ref());
        let key = lower(name);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(name.to_string());
    }
    out
}

/// Archives per managed key, non-empty groups only, in `MANAGED_KEYS` order. Skipped suffixes depend on the flavor.
pub fn group_by_key<S: AsRef<str>>(names: &[S], flavor: IniFlavor) -> Vec<(&'static str, Vec<String>)> {
    let mut grouped: Vec<(&'static str, Vec<String>)> = MANAGED_KEYS.iter().map(|k| (*k, Vec::new())).collect();
    for name in unique_archive_names(names) {
        if flavor.skipped_suffixes().iter().any(|s| lower(stem(&name)).ends_with(s)) {
            continue;
        }
        if let Some(key) = archive_key_for(&name, flavor) {
            grouped.iter_mut().find(|(k, _)| *k == key).unwrap().1.push(name);
        }
    }
    grouped.retain(|(_, v)| !v.is_empty());
    grouped
}

fn values_by_key(ini: &Path, keys: &[&'static str]) -> Result<Vec<(&'static str, Vec<String>)>> {
    let lines = read_lines(ini)?;
    let Some((start, end)) = section_bounds(&lines, ARCHIVE_SECTION) else {
        return Ok(Vec::new());
    };
    Ok(keys
        .iter()
        .filter_map(|k| {
            let (_, _, v) = find_key_line(&lines, start, end, k)?;
            (!v.is_empty()).then(|| (*k, unique_archive_names(&v)))
        })
        .collect())
}

/// Registers deployed BA2s in the game-runtime `[Archive]` lists, seeding each touched key from
/// `base_ini` first (Fallout4Custom.ini lists replace Fallout4.ini's). Idempotent; returns names added.
pub fn register_runtime_archives<S: AsRef<str>>(
    names: &[S],
    ini: &Path,
    base_ini: &Path,
    flavor: IniFlavor,
) -> Result<Vec<String>> {
    let grouped = group_by_key(names, flavor);
    if grouped.is_empty() {
        return Ok(Vec::new());
    }
    let base = values_by_key(base_ini, &MANAGED_KEYS)?;
    let mut lines = read_lines(ini)?;
    let (start, mut end) = ensure_section(&mut lines, ARCHIVE_SECTION);

    let mut added = Vec::new();
    let mut changed = false;
    for key in MANAGED_KEYS {
        let Some((_, group)) = grouped.iter().find(|(k, _)| *k == key) else { continue };
        let base_values: Vec<String> =
            base.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone()).unwrap_or_default();
        let existing_line = find_key_line(&lines, start, end, key);
        let existing: Vec<String> = existing_line.as_ref().map(|l| l.2.clone()).unwrap_or_default();
        let seen: Vec<String> = base_values.iter().chain(&existing).map(|v| lower(v)).collect();
        let missing: Vec<String> = group.iter().filter(|n| !seen.contains(&lower(n))).cloned().collect();
        let merged = unique_archive_names(&[base_values.as_slice(), existing.as_slice(), group.as_slice()].concat());
        match existing_line {
            None => {
                insert_line(&mut lines, end, format!("{key}={}\n", merged.join(", ")));
                end += 1;
            }
            Some((i, line_key, _)) => {
                if merged == existing {
                    continue;
                }
                lines[i] = format!("{line_key}={}{}", merged.join(", "), line_newline(&lines[i]));
            }
        }
        added.extend(missing);
        changed = true;
    }
    if changed {
        write_lines(ini, &lines, true)?;
    }
    Ok(unique_archive_names(&added))
}

pub fn remove_archives<S: AsRef<str>>(names: &[S], ini: &Path) -> Result<Vec<String>> {
    let names = unique_archive_names(names);
    if names.is_empty() || !source_vfs::is_file(&ini) {
        return Ok(Vec::new());
    }
    let mut lines = read_lines(ini)?;
    let Some((start, end)) = section_bounds(&lines, ARCHIVE_SECTION) else {
        return Ok(Vec::new());
    };
    let mut removed = Vec::new();
    for key in MANAGED_KEYS {
        let Some((i, line_key, existing)) = find_key_line(&lines, start, end, key) else { continue };
        let mut kept = Vec::new();
        for v in &existing {
            match names.iter().find(|n| lower(n) == lower(v)) {
                Some(n) => removed.push(n.clone()),
                None => kept.push(v.clone()),
            }
        }
        if kept.len() == existing.len() {
            continue;
        }
        lines[i] = format!("{line_key}={}{}", kept.join(", "), line_newline(&lines[i]));
    }
    if !removed.is_empty() {
        write_lines(ini, &lines, false)?;
    }
    Ok(unique_archive_names(&removed))
}

/// Archive names already listed in `ini` that belong to any of `plugin_names`.
pub fn archive_names_for_plugins<S: AsRef<str>>(
    plugin_names: &[S],
    ini: &Path,
    flavor: IniFlavor,
) -> Result<Vec<String>> {
    if !source_vfs::is_file(&ini) {
        return Ok(Vec::new());
    }
    let lines = read_lines(ini)?;
    let Some((start, end)) = section_bounds(&lines, ARCHIVE_SECTION) else {
        return Ok(Vec::new());
    };
    let plugin_stems: Vec<String> = plugin_names.iter().map(|p| lower(stem(p.as_ref()))).collect();
    let mut found = Vec::new();
    for key in MANAGED_KEYS {
        let Some((_, _, values)) = find_key_line(&lines, start, end, key) else { continue };
        for value in values {
            let archive_stem = stem(&value);
            if !is_ba2(&value) || !archive_stem.contains(" - ") {
                continue;
            }
            let plugin_stem = match flavor {
                IniFlavor::Regen => archive_stem.rsplit_once(" - "),
                IniFlavor::Builder => archive_stem.split_once(" - "),
            }
            .map(|(p, _)| lower(p))
            .unwrap_or_default();
            if plugin_stems.contains(&plugin_stem) {
                found.push(path_name(&value).to_string());
            }
        }
    }
    Ok(unique_archive_names(&found))
}

/// Regen only. Replaces the plugins' previous archive entries with `archive_names`; returns `(removed, added)`.
pub fn reconcile<S: AsRef<str>, P: AsRef<str>>(
    archive_names: &[S],
    plugin_names: &[P],
    ini: &Path,
    base_ini: &Path,
) -> Result<(Vec<String>, Vec<String>)> {
    let existing = archive_names_for_plugins(plugin_names, ini, IniFlavor::Regen)?;
    let all: Vec<&str> =
        existing.iter().map(String::as_str).chain(archive_names.iter().map(|s| s.as_ref())).collect();
    let removed = remove_archives(&unique_archive_names(&all), ini)?;
    let added = register_runtime_archives(archive_names, ini, base_ini, IniFlavor::Regen)?;
    Ok((removed, added))
}

/// Regen only. Drops the CK-only overrides (memory-cache/startup lists, stock CK texture archives). Returns whether it wrote.
pub fn cleanup_ck_overrides(ini: &Path) -> Result<bool> {
    if !source_vfs::is_file(&ini) {
        return Ok(false);
    }
    let mut lines = read_lines(ini)?;
    let Some((start, end)) = section_bounds(&lines, ARCHIVE_SECTION) else {
        return Ok(false);
    };
    let (keys_changed, end) = remove_keys(&mut lines, start, end, &CK_REMOVED_KEYS);
    let archives_changed = remove_archive_values(&mut lines, start, end, TEXTURE_KEY, &CK_TEXTURE_ARCHIVES);
    if !keys_changed && !archives_changed {
        return Ok(false);
    }
    write_lines(ini, &lines, false)?;
    Ok(true)
}

/// Turns loose files on in `[Archive]` (`bInvalidateOlderFiles=1`, empty `sResourceDataDirsFinal=`): stock
/// Starfield reads loose files only from `Strings\`, and converted `.mat`s ship loose. Returns whether it wrote.
pub fn ensure_loose_files(ini: &Path) -> Result<bool> {
    let mut lines = read_lines(ini)?;
    let before = lines.clone();
    let (start, mut end) = ensure_section(&mut lines, ARCHIVE_SECTION);
    for (key, value) in [("bInvalidateOlderFiles", "1"), ("sResourceDataDirsFinal", "")] {
        match find_key_line(&lines, start, end, key) {
            Some((i, line_key, _)) => lines[i] = format!("{line_key}={value}{}", line_newline(&lines[i])),
            None => {
                insert_line(&mut lines, end, format!("{key}={value}\n"));
                end += 1;
            }
        }
    }
    if lines == before {
        return Ok(false);
    }
    write_lines(ini, &lines, true)?;
    Ok(true)
}

/// `Documents\My Games\<game>\<file>` for the default INI paths.
fn documents(game: &str, file: &str) -> PathBuf {
    let home =
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
    home.join("Documents").join("My Games").join(game).join(file)
}

pub fn default_custom_ini() -> PathBuf {
    documents("Fallout4", "Fallout4Custom.ini")
}

pub fn default_game_ini() -> PathBuf {
    documents("Fallout4", "Fallout4.ini")
}

pub fn starfield_custom_ini() -> PathBuf {
    documents("Starfield", "StarfieldCustom.ini")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn terrain_and_lod_texture_archives_use_texture_key() {
        assert_eq!(archive_key_for("SeventySix - TerrainTextures2.ba2", IniFlavor::Regen), Some(TEXTURE_KEY));
        assert_eq!(archive_key_for("SeventySix - LODTextures.ba2", IniFlavor::Regen), Some(TEXTURE_KEY));
        assert_eq!(archive_key_for("SeventySix - LOD.ba2", IniFlavor::Regen), Some(MAIN_KEY));
        assert_eq!(archive_key_for("SeventySix - Animations1.ba2", IniFlavor::Regen), Some(ANIMATION_KEY));
        assert_eq!(archive_key_for("SeventySix.esm", IniFlavor::Regen), None);
        assert_eq!(archive_key_for("SeventySix - LODTextures.ba2", IniFlavor::Builder), Some(MAIN_KEY));
        assert_eq!(archive_key_for("A - Main_ps.ba2", IniFlavor::Builder), Some(MAIN_KEY));
    }

    #[test]
    fn xbox_archives_are_not_grouped() {
        let g = group_by_key(&["A - Main.ba2", "A - Main_xbox.ba2", "A - Textures.ba2"], IniFlavor::Regen);
        assert_eq!(g, vec![(MAIN_KEY, s(&["A - Main.ba2"])), (TEXTURE_KEY, s(&["A - Textures.ba2"]))]);
    }

    #[test]
    fn reconcile_replaces_previous_archive_names() {
        let d = tempfile::tempdir().unwrap();
        let ini = d.path().join("profiles/p/fallout4custom.ini");
        fs::create_dir_all(ini.parent().unwrap()).unwrap();
        fs::write(
            &ini,
            "[Archive]\nsResourceArchiveList=OtherMod - Main.ba2, SeventySix - Sounds.ba2\nsResourceIndexFileList=SeventySix - Textures.ba2\n",
        )
        .unwrap();
        let base = d.path().join("none.ini");
        let current = ["SeventySix - Sounds1.ba2", "SeventySix - Sounds2.ba2", "SeventySix - Textures1.ba2"];
        let (removed, added) =
            reconcile(&current, &["SeventySix.esm"], &ini, &base).unwrap();
        assert_eq!(removed.len(), 2);
        assert_eq!(added.len(), 3);
        let text = source_vfs::read_to_string(&ini).unwrap();
        assert!(!text.contains("SeventySix - Sounds.ba2") && !text.contains("SeventySix - Textures.ba2"));
        assert!(current.iter().all(|n| text.contains(n)) && text.contains("OtherMod - Main.ba2"));
    }

    #[test]
    fn seeds_from_base_and_preserves_crlf_and_bom() {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("base.ini");
        fs::write(&base, "\u{feff}[Archive]\r\nSResourceArchiveList=Vanilla.ba2\r\n").unwrap();
        let ini = d.path().join("custom.ini");
        fs::write(&ini, "[Archive]\r\nSResourceArchiveList=X.ba2\r\n").unwrap();
        let added = register_runtime_archives(&["M - Main.ba2", "M - Textures.ba2"], &ini, &base, IniFlavor::Regen).unwrap();
        assert_eq!(added, s(&["M - Main.ba2", "M - Textures.ba2"]));
        assert_eq!(
            source_vfs::read_to_string(&ini).unwrap(),
            to_native_newlines("[Archive]\nSResourceArchiveList=Vanilla.ba2, X.ba2, M - Main.ba2\nsResourceIndexFileList=M - Textures.ba2\n")
        );
        assert!(register_runtime_archives(&["M - Main.ba2"], &ini, &base, IniFlavor::Regen).unwrap().is_empty());
    }

    #[test]
    fn new_key_after_an_unterminated_last_line_starts_its_own_line() {
        let d = tempfile::tempdir().unwrap();
        let ini = d.path().join("custom.ini");
        fs::write(&ini, "[Archive]\nbInvalidateOlderFiles=1").unwrap();
        let added = register_runtime_archives(&["M - Main.ba2"], &ini, &d.path().join("nope"), IniFlavor::Regen).unwrap();
        assert_eq!(added, s(&["M - Main.ba2"]));
        assert_eq!(
            source_vfs::read_to_string(&ini).unwrap(),
            to_native_newlines("[Archive]\nbInvalidateOlderFiles=1\nSResourceArchiveList=M - Main.ba2\n")
        );

        let header_only = d.path().join("header_only.ini");
        fs::write(&header_only, "[Archive]").unwrap();
        register_runtime_archives(&["M - Main.ba2"], &header_only, &d.path().join("nope"), IniFlavor::Regen).unwrap();
        assert_eq!(
            source_vfs::read_to_string(&header_only).unwrap(),
            to_native_newlines("[Archive]\nSResourceArchiveList=M - Main.ba2\n")
        );
    }

    #[test]
    fn stem_match_direction_differs_for_dashed_plugin_names() {
        let d = tempfile::tempdir().unwrap();
        let ini = d.path().join("c.ini");
        fs::write(&ini, "[Archive]\nSResourceArchiveList=A - B - Main.ba2\n").unwrap();
        let right = archive_names_for_plugins(&["A - B.esp"], &ini, IniFlavor::Regen).unwrap();
        let left = archive_names_for_plugins(&["A - B.esp"], &ini, IniFlavor::Builder).unwrap();
        assert_eq!(right, s(&["A - B - Main.ba2"]));
        assert!(left.is_empty());
        let left = archive_names_for_plugins(&["A"], &ini, IniFlavor::Builder).unwrap();
        assert_eq!(left, s(&["A - B - Main.ba2"]));
    }

    #[test]
    fn loose_files_turn_on_once_and_keep_the_rest() {
        let d = tempfile::tempdir().unwrap();
        let ini = d.path().join("StarfieldCustom.ini");
        fs::write(&ini, "[Archive]\nbInvalidateOlderFiles=0\nsResourceDataDirsFinal=STRINGS\\\nSResourceArchiveList=A.ba2\n[Display]\nx=1\n").unwrap();
        assert!(ensure_loose_files(&ini).unwrap());
        assert_eq!(
            source_vfs::read_to_string(&ini).unwrap(),
            to_native_newlines("[Archive]\nbInvalidateOlderFiles=1\nsResourceDataDirsFinal=\nSResourceArchiveList=A.ba2\n[Display]\nx=1\n")
        );
        assert!(!ensure_loose_files(&ini).unwrap(), "already on: no write");
        let fresh = d.path().join("new/StarfieldCustom.ini");
        assert!(ensure_loose_files(&fresh).unwrap());
        assert_eq!(source_vfs::read_to_string(&fresh).unwrap(), to_native_newlines("[Archive]\nbInvalidateOlderFiles=1\nsResourceDataDirsFinal=\n"));
    }

    #[test]
    fn cleanup_removes_ck_overrides() {
        let d = tempfile::tempdir().unwrap();
        let ini = d.path().join("ck.ini");
        fs::write(
            &ini,
            "[Archive]\nSResourceArchiveMemoryCacheList=x\nsResourceIndexFileList=CreationKit - Textures.ba2, Mine - Textures.ba2\n",
        )
        .unwrap();
        assert!(cleanup_ck_overrides(&ini).unwrap());
        assert_eq!(source_vfs::read_to_string(&ini).unwrap(), to_native_newlines("[Archive]\nsResourceIndexFileList=Mine - Textures.ba2\n"));
        assert!(!cleanup_ck_overrides(&ini).unwrap());
    }
}
