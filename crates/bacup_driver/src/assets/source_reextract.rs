//! Restores FO76 UI sources missing from the extracted tree by re-reading the game's BA2s. Users delete or lose
//! extracted files; every UI converter reads its SWFs (and the `interface/` tables beside them) from that tree.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReextractResult {
    pub restored: Vec<String>,
    /// Archive name or member path -> reason, in insertion order.
    pub failed: Vec<(String, String)>,
}

fn is_ui_source(member: &str) -> bool {
    let lowered = member.to_lowercase();
    lowered.starts_with("interface/") || lowered.ends_with(".swf")
}

fn is_curve_table(member: &str) -> bool {
    member.to_lowercase().starts_with("misc/curvetables/")
}

/// Newest `(archive, member)` per casefolded path, in first-seen order like a Python dict.
type NewestMembers = Vec<(PathBuf, String)>;

fn members_by_archive(archive_dirs: &[PathBuf], wanted: fn(&str) -> bool) -> (NewestMembers, Vec<(String, String)>) {
    let mut newest = NewestMembers::new();
    let mut position: HashMap<String, usize> = HashMap::new();
    let mut unreadable = Vec::new();
    for data_dir in archive_dirs.iter().filter(|dir| source_vfs::is_dir(&dir)) {
        // find_archives returns setup's extraction order, so a later archive's copy wins,
        // matching what the original extraction left on disk.
        for archive in mk_index::extraction::find_archives(data_dir, "ba2") {
            let stem = archive.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            if stem.contains("textures") {
                continue;
            }
            let members = match bsarchive_native::archive_api::list_archive_files(&archive) {
                Ok(members) => members,
                Err(error) => {
                    let name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    unreadable.push((name, error));
                    continue;
                }
            };
            for member in members {
                let rel = member.replace('\\', "/");
                if wanted(&rel) {
                    match position.get(&rel.to_lowercase()) {
                        Some(&index) => newest[index] = (archive.clone(), member),
                        None => {
                            position.insert(rel.to_lowercase(), newest.len());
                            newest.push((archive.clone(), member));
                        }
                    }
                }
            }
        }
    }
    (newest, unreadable)
}

fn restore_missing(extracted_root: &Path, archive_dirs: &[PathBuf], wanted: fn(&str) -> bool) -> ReextractResult {
    let mut result = ReextractResult::default();
    let (members, unreadable) = members_by_archive(archive_dirs, wanted);
    for (archive_name, reason) in unreadable {
        result.failed.push((archive_name, format!("could not read archive: {reason}")));
    }
    for (archive, member) in members {
        let rel = member.replace('\\', "/");
        let destination = rel.split('/').fold(extracted_root.to_path_buf(), |path, part| path.join(part));
        // An empty file is what an interrupted extraction leaves; treat it as missing.
        if source_vfs::len(&destination).is_ok_and(|len| len > 0) {
            continue;
        }
        let archive_name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let written = bsarchive_native::archive_api::extract_one_impl(&archive, &member)
            .map_err(|_| format!("not found in {archive_name}"))
            .and_then(|payload| {
                if let Some(parent) = destination.parent() {
                    crate::util::named_fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(&destination, payload).map_err(|e| e.to_string())
            });
        match written {
            Ok(()) => result.restored.push(rel),
            Err(error) => result.failed.push((rel, format!("{archive_name}: {error}"))),
        }
    }
    result
}

pub fn restore_missing_ui_sources(extracted_root: &Path, archive_dirs: &[PathBuf]) -> ReextractResult {
    restore_missing(extracted_root, archive_dirs, is_ui_source)
}

/// Record phases (perk packs, casino, pets...) read curve JSON from the extracted tree.
pub fn restore_missing_curve_tables(extracted_root: &Path, archive_dirs: &[PathBuf]) -> ReextractResult {
    restore_missing(extracted_root, archive_dirs, is_curve_table)
}
