//! `.archlist` files: a JSON-like list of Data-relative paths
//! with doubled backslashes, CRLF on Windows.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use walkdir::WalkDir;

const SKIP_EXTENSIONS: [&str; 4] = ["archlist", "achlist", "esp", "ini"];

/// `Data/<dest_prefix>/<rel>` for every file under `source_dir`; `flatten` keeps only the file name.
fn collect_entries(source_dir: &Path, dest_prefix: &str, skip_xml: bool, flatten: bool, out: &mut BTreeSet<String>) {
    if !source_vfs::is_dir(&source_dir) {
        return;
    }
    for entry in WalkDir::new(source_dir).min_depth(1).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if SKIP_EXTENSIONS.contains(&ext.as_str()) || (skip_xml && ext == "xml") {
            continue;
        }
        let rel = if flatten {
            entry.file_name().to_string_lossy().into_owned()
        } else {
            let rel = path.strip_prefix(source_dir).unwrap_or(path);
            rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
        };
        let prefix = if dest_prefix.is_empty() { "Data".to_string() } else { format!("Data/{dest_prefix}") };
        out.insert(format!("{prefix}/{rel}"));
    }
}

fn write_archlist(output_file: &Path, entries: &BTreeSet<String>) -> std::io::Result<()> {
    if let Some(parent) = output_file.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut lines = vec!["[".to_string()];
    for (i, entry) in entries.iter().enumerate() {
        let escaped = entry.replace('\\', "\\\\").replace('/', "\\\\");
        let comma = if i + 1 < entries.len() { "," } else { "" };
        lines.push(format!("\t\"{escaped}\"{comma}"));
    }
    lines.push("]".to_string());
    let text = lines.join("\n") + "\n";
    fs::write(output_file, if cfg!(windows) { text.replace('\n', "\r\n") } else { text })
}

/// Every file under `directory`; `None` when it is not a directory.
pub fn create_archlist(directory: &Path, output_file: &Path) -> std::io::Result<Option<usize>> {
    if !source_vfs::is_dir(&directory) {
        return Ok(None);
    }
    let mut entries = BTreeSet::new();
    collect_entries(directory, "", false, false, &mut entries);
    write_archlist(output_file, &entries)?;
    Ok(Some(entries.len()))
}

/// The mod's deployable loose roots, mirroring `deploy_loose_assets`: `data/` under `Data/`, top-level
/// `Meshes/` without source `.xml`, and top-level `Strings/` flattened. `None` when `mod_dir` is missing.
pub fn create_loose_archlist(mod_dir: &Path, output_file: &Path) -> std::io::Result<Option<usize>> {
    if !source_vfs::is_dir(&mod_dir) {
        return Ok(None);
    }
    let mut entries = BTreeSet::new();
    collect_entries(&mod_dir.join("data"), "", false, false, &mut entries);
    collect_entries(&mod_dir.join("Meshes"), "Meshes", true, false, &mut entries);
    collect_entries(&mod_dir.join("Strings"), "Strings", false, true, &mut entries);
    write_archlist(output_file, &entries)?;
    Ok(Some(entries.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_loose_archlist_includes_deployable_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("mods").join("B21_Test");
        let write = |rel: &str| {
            let path = mod_dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "x").unwrap();
        };
        for rel in [
            "data/Scripts/B21_Test.pex",
            "data/Textures/foo.dds",
            "data/ignore.ini",
            "Meshes/Actors/body.hkx",
            "Meshes/Actors/source.xml",
            "Strings/B21_Test_English.strings",
            "B21_Test.esp",
        ] {
            write(rel);
        }
        let output = mod_dir.join("B21_Test.archlist");
        assert_eq!(create_loose_archlist(&mod_dir, &output).unwrap(), Some(4));
        let text = source_vfs::read_to_string(&output).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                "[",
                "\t\"Data\\\\Meshes\\\\Actors\\\\body.hkx\",",
                "\t\"Data\\\\Scripts\\\\B21_Test.pex\",",
                "\t\"Data\\\\Strings\\\\B21_Test_English.strings\",",
                "\t\"Data\\\\Textures\\\\foo.dds\"",
                "]",
            ]
        );
        assert_eq!(create_loose_archlist(&tmp.path().join("missing"), &output).unwrap(), None);
    }

    #[test]
    fn create_archlist_lists_every_file_and_skips_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("src/sub")).unwrap();
        fs::write(tmp.path().join("src/sub/a.nif"), "x").unwrap();
        fs::write(tmp.path().join("src/b.esp"), "x").unwrap();
        let output = tmp.path().join("out/list.achlist");
        assert_eq!(create_archlist(&tmp.path().join("src"), &output).unwrap(), Some(1));
        assert_eq!(source_vfs::read_to_string(&output).unwrap().lines().collect::<Vec<_>>(), ["[", "\t\"Data\\\\sub\\\\a.nif\"", "]"]);
    }
}
