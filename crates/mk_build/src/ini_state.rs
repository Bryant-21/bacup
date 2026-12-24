//! Snapshot of the managed `[Archive]` keys, taken before a regen run edits the INI and replayed after it.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::BuildError;
use crate::ini::{
    ARCHIVE_SECTION, MANAGED_KEYS, ensure_section, find_key_line, insert_line, line_newline, read_lines, remove_keys,
    section_bounds, to_native_newlines, write_lines,
};

type Result<T> = std::result::Result<T, BuildError>;

/// Escapes non-ASCII characters as `\uXXXX` (UTF-16 units), like `json.dumps` with `ensure_ascii`.
fn ascii_escaped(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0u16; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyState {
    present: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    line_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    values: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IniState {
    exists: bool,
    archive_section_exists: bool,
    keys: BTreeMap<String, KeyState>,
}

pub fn capture_state(ini: &Path) -> Result<IniState> {
    let lines = read_lines(ini)?;
    let bounds = section_bounds(&lines, ARCHIVE_SECTION);
    let keys = MANAGED_KEYS
        .iter()
        .map(|key| {
            let state = bounds
                .and_then(|(start, end)| find_key_line(&lines, start, end, key))
                .map_or_else(KeyState::default, |(_, line_key, values)| KeyState {
                    present: true,
                    line_key: Some(line_key),
                    values: Some(values),
                });
            (key.to_string(), state)
        })
        .collect();
    Ok(IniState { exists: source_vfs::is_file(&ini), archive_section_exists: bounds.is_some(), keys })
}

/// Writes the snapshot only when no state file exists yet, so a second run cannot overwrite the original.
pub fn write_state(state_path: &Path, ini: &Path) -> Result<bool> {
    if source_vfs::exists(&state_path) {
        return Ok(false);
    }
    let text = serde_json::to_string_pretty(&capture_state(ini)?)
        .map_err(|e| BuildError::Message(format!("{}: {e}", state_path.display())))?;
    if let Some(parent) = state_path.parent() {
        fs::create_dir_all(parent).map_err(|e| BuildError::Io { path: parent.to_path_buf(), source: e })?;
    }
    fs::write(state_path, to_native_newlines(&ascii_escaped(&text))).map_err(|e| BuildError::Io { path: state_path.to_path_buf(), source: e })?;
    Ok(true)
}

/// Replays the snapshot onto `ini` and deletes the state file. Returns whether `ini` changed.
pub fn restore_state(state_path: &Path, ini: &Path) -> Result<bool> {
    if !source_vfs::is_file(&state_path) {
        return Ok(false);
    }
    let io = |e| BuildError::Io { path: state_path.to_path_buf(), source: e };
    let state: IniState = serde_json::from_str(&source_vfs::read_to_string(state_path).map_err(io)?)
        .map_err(|e| BuildError::Message(format!("{}: {e}", state_path.display())))?;

    let mut lines = read_lines(ini)?;
    let mut changed = false;
    let (start, mut end) = match section_bounds(&lines, ARCHIVE_SECTION) {
        Some(bounds) => bounds,
        None if state.archive_section_exists => {
            changed = true;
            ensure_section(&mut lines, ARCHIVE_SECTION)
        }
        None => {
            fs::remove_file(state_path).map_err(io)?;
            return Ok(false);
        }
    };

    for key in MANAGED_KEYS {
        let desired = state.keys.get(key).cloned().unwrap_or_default();
        if !desired.present {
            let (removed, new_end) = remove_keys(&mut lines, start, end, &[key]);
            end = new_end;
            changed |= removed;
            continue;
        }
        let line_key = desired.line_key.filter(|k| !k.is_empty()).unwrap_or_else(|| key.to_string());
        let values = desired.values.unwrap_or_default().join(", ");
        match find_key_line(&lines, start, end, key) {
            None => {
                insert_line(&mut lines, end, format!("{line_key}={values}\n"));
                end += 1;
                changed = true;
            }
            Some((index, _, _)) => {
                let newline = match line_newline(&lines[index]) {
                    "" => "\n",
                    nl => nl,
                };
                let restored = format!("{line_key}={values}{newline}");
                if lines[index] != restored {
                    lines[index] = restored;
                    changed = true;
                }
            }
        }
    }

    if changed {
        write_lines(ini, &lines, true)?;
    }
    fs::remove_file(state_path).map_err(io)?;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ini::to_native_newlines;
    use crate::ini::{IniFlavor, register_runtime_archives, remove_archives};

    #[test]
    fn restore_removes_keys_that_were_absent_and_keeps_the_rest_byte_exact() {
        let d = tempfile::tempdir().unwrap();
        let custom = d.path().join("Fallout4Custom.ini");
        let base = d.path().join("Fallout4.ini");
        let state = d.path().join(".regen_runtime_archive_ini_state.json");
        let original = "[Archive]\nbInvalidateOlderFiles=1\nsResourceDataDirsFinal=\n\n[Grass]\nbAllowCreateGrass=1\n";
        fs::write(&custom, original).unwrap();
        fs::write(
            &base,
            "[Archive]\nSResourceArchiveList=Fallout4 - Voices.ba2, Fallout4 - Meshes.ba2\nSResourceArchiveList2=Fallout4 - Animations.ba2\nsResourceIndexFileList=Fallout4 - Textures1.ba2\n",
        )
        .unwrap();

        assert!(write_state(&state, &custom).unwrap());
        let added = register_runtime_archives(
            &["SeventySix - Main.ba2", "SeventySix - Animations.ba2", "SeventySix - Textures1.ba2"],
            &custom,
            &base,
            IniFlavor::Regen,
        )
        .unwrap();
        let removed = remove_archives(&added, &custom).unwrap();
        assert_eq!(removed, added);
        assert!(
            source_vfs::read_to_string(&custom)
                .unwrap()
                .contains("SResourceArchiveList=Fallout4 - Voices.ba2, Fallout4 - Meshes.ba2")
        );

        assert!(restore_state(&state, &custom).unwrap());
        assert_eq!(source_vfs::read_to_string(&custom).unwrap(), to_native_newlines(original));
        assert!(!state.exists());
    }

    #[test]
    fn restore_rewrites_present_keys_and_removes_new_ones() {
        let d = tempfile::tempdir().unwrap();
        let ini = d.path().join("c.ini");
        let state = d.path().join("state.json");
        fs::write(&ini, "[Archive]\r\nSResourceArchiveList=A.ba2, B.ba2\r\nsResourceIndexFileList=T.ba2\r\n").unwrap();
        assert!(write_state(&state, &ini).unwrap());

        fs::write(&ini, "[Archive]\r\nSResourceArchiveList=C.ba2\r\nSResourceArchiveList2=X.ba2\r\n").unwrap();
        assert!(restore_state(&state, &ini).unwrap());
        assert_eq!(
            source_vfs::read_to_string(&ini).unwrap(),
            to_native_newlines("[Archive]\nSResourceArchiveList=A.ba2, B.ba2\nsResourceIndexFileList=T.ba2\n")
        );
    }

    #[test]
    fn write_state_never_overwrites_an_existing_snapshot() {
        let d = tempfile::tempdir().unwrap();
        let ini = d.path().join("c.ini");
        let state = d.path().join("state.json");
        fs::write(&ini, "[Archive]\nSResourceArchiveList=A.ba2\n").unwrap();
        assert!(write_state(&state, &ini).unwrap());
        fs::write(&ini, "[Archive]\n").unwrap();
        assert!(!write_state(&state, &ini).unwrap());
        assert!(restore_state(&state, &ini).unwrap());
        assert_eq!(source_vfs::read_to_string(&ini).unwrap(), to_native_newlines("[Archive]\nSResourceArchiveList=A.ba2\n"));
    }

    #[test]
    fn restore_without_archive_section_drops_the_state_file() {
        let d = tempfile::tempdir().unwrap();
        let ini = d.path().join("c.ini");
        let state = d.path().join("state.json");
        fs::write(&ini, "[General]\n").unwrap();
        assert!(write_state(&state, &ini).unwrap());
        fs::write(&ini, "[General]\n").unwrap();
        assert!(!restore_state(&state, &ini).unwrap());
        assert!(!state.exists());
        assert_eq!(source_vfs::read_to_string(&ini).unwrap(), "[General]\n");
    }
}
