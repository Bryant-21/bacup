//! B42 Inventory descriptions a user mod ships: `Config/B42Descriptions/<Mod>/*.ini`, each a list of `EditorID=text`
//! lines (usually under `[All]`; `%q` stands for a double quote). The converter bakes them into the converted records'
//! description, since FO4 has no run-time hook that supplies one.

use std::path::{Path, PathBuf};

/// `(EditorID, description)` of every line of one ini text, in file order. Blank lines, `;`/`#` comments and `[section]`
/// headers are skipped; the sections carry no meaning for the bake.
pub fn parse(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with([';', '#', '[']))
        .filter_map(|line| {
            let (editor_id, description) = line.split_once('=')?;
            let (editor_id, description) = (editor_id.trim(), description.trim().replace("%q", "\""));
            (!editor_id.is_empty() && !description.is_empty()).then(|| (editor_id.to_owned(), description))
        })
        .collect()
}

/// Every `Config/B42Descriptions/<folder>/*.ini` under each root (folders and file names match case-insensitively), in
/// file-name then root order. A consumer keeping the last line per EditorID lets the later file win, as the plugin does.
pub fn discover(roots: &[PathBuf]) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for root in roots {
        let Some(base) = ["config", "b42descriptions"].iter().try_fold(root.clone(), |dir, name| child_dir(&dir, name)) else { continue };
        let Ok(folders) = source_vfs::read_dir(base) else { continue };
        let mut folders: Vec<PathBuf> = folders.into_iter().filter(|path| source_vfs::is_dir(path)).collect();
        folders.sort();
        for folder in folders {
            let Ok(entries) = source_vfs::read_dir(folder) else { continue };
            let mut files: Vec<PathBuf> = entries.into_iter().filter(|path| path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("ini"))).collect();
            files.sort();
            for file in files {
                let bytes = source_vfs::read(file).unwrap_or_default();
                // The legacy code page when it is not UTF-8: the ini of a mod written in Notepad.
                let (text, _) = encoding_rs::UTF_8.decode_without_bom_handling(&bytes);
                let text = if text.contains('\u{FFFD}') { conv_core::legacy_text::code_page().decode(&bytes).0.into_owned() } else { text.into_owned() };
                found.extend(parse(&text));
            }
        }
    }
    found
}

fn child_dir(parent: &Path, name: &str) -> Option<PathBuf> {
    source_vfs::read_dir(parent).ok()?.into_iter().find(|path| source_vfs::is_dir(path) && path.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn description_lines_parse_and_discovery_reads_every_mod_folder() {
        let text = "[All]\r\nAZHatchet= Robeson's Hatchet\r\n\r\n; note\r\nAZPistol= %qWe do anything.%q\r\nEmpty=\r\n";
        assert_eq!(parse(text), [("AZHatchet".to_owned(), "Robeson's Hatchet".to_owned()), ("AZPistol".to_owned(), "\"We do anything.\"".to_owned())]);

        {
            let dir = tempfile::tempdir().unwrap();
            let folder = dir.path().join("config/B42Descriptions/Mod");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("1.ini"), b"[All]\nB=it\x92s\n").unwrap();
            std::fs::write(folder.join("0.ini"), "[All]\nA=first\n").unwrap();
            std::fs::write(folder.join("notes.txt"), "C=ignored\n").unwrap();
            assert_eq!(discover(&[dir.path().to_path_buf()]), [("A".to_owned(), "first".to_owned()), ("B".to_owned(), "it\u{2019}s".to_owned())]);
        }
    }
}
