use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::error::BuildError;
use crate::fsutil::copy2_fast;
use crate::layout::{path_starts_with, resolve, same_path};
use crate::loose_manifest::{
    LooseCopyJob, collect_claimed_dirs, copy_loose_jobs, file_stat, infer_source_for_new, manifest_path,
    map_entry_to_source, now_isoformat, read_manifest, source_roots, write_manifest,
};
use crate::progress::Emit;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ImportSummary {
    pub changed: usize,
    pub new: usize,
    pub missing: usize,
}

fn msg<T>(text: impl Into<String>) -> Result<T, BuildError> {
    Err(BuildError::Message(text.into()))
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> BuildError + '_ {
    move |source| BuildError::Io { path: path.to_path_buf(), source }
}

/// `None` when `path` is not under `root`.
fn relative_to(path: &Path, root: &Path) -> Option<PathBuf> {
    path_starts_with(path, root).then(|| path.components().skip(root.components().count()).collect())
}

fn posix(path: &Path) -> String {
    path.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

fn join_posix(prefix: &str, rest: &str) -> String {
    match (prefix.is_empty(), rest.is_empty()) {
        (true, true) => ".".to_string(),
        (true, false) => rest.to_string(),
        (false, true) => prefix.to_string(),
        (false, false) => format!("{prefix}/{rest}"),
    }
}

fn entry_rel(entry: &Value) -> &str {
    entry.get("rel").and_then(Value::as_str).unwrap_or_default()
}

fn required_rel(entry: &Value) -> Result<&str, BuildError> {
    match entry.get("rel").and_then(Value::as_str) {
        Some(rel) => Ok(rel),
        None => msg("loose manifest entry has no 'rel'"),
    }
}

fn manifest_files(manifest: &Value) -> &[Value] {
    manifest.get("files").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn rels_of(files: &[Value]) -> Vec<String> {
    files.iter().map(|e| entry_rel(e).to_string()).collect()
}

fn mod_dir_for(project_root: &Path, mod_name: &str) -> PathBuf {
    project_root.join("mods").join(mod_name)
}

fn is_empty_manifest(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(o) => o.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

fn read_nonempty_manifest(mod_dir: &Path) -> Option<Value> {
    read_manifest(mod_dir).filter(|m| !is_empty_manifest(m))
}

/// Explicit override, else the manifest's recorded Data dir; it must exist.
fn target_dir(game_data_dir: Option<&Path>, manifest: &Value) -> Result<PathBuf, BuildError> {
    let target = match game_data_dir {
        Some(dir) => dir.to_path_buf(),
        None => PathBuf::from(manifest.get("game_data_dir").and_then(Value::as_str).unwrap_or_default()),
    };
    if source_vfs::is_dir(&target) {
        Ok(target)
    } else {
        msg(format!("game_data_dir not found: {}", target.display()))
    }
}

fn set_files_and_claims(manifest: &mut Value, files: Vec<Value>, mod_name: &str) {
    let claimed = collect_claimed_dirs(&rels_of(&files), mod_name);
    let object = manifest.as_object_mut().expect("manifest is a JSON object");
    object.insert("files".into(), Value::Array(files));
    object.insert("claimed_dirs".into(), json!(claimed));
}

pub fn deploy_loose_file(
    mod_name: &str,
    asset_path: &Path,
    game: &str,
    game_data_dir: &Path,
    project_root: &Path,
    emit: Emit,
) -> Result<PathBuf, BuildError> {
    let mod_dir = resolve(&mod_dir_for(project_root, mod_name));
    if !source_vfs::is_dir(&mod_dir) {
        return msg(format!("Mod directory not found: {}", mod_dir.display()));
    }
    let source = resolve(&if asset_path.is_absolute() { asset_path.to_path_buf() } else { mod_dir.join(asset_path) });
    if !source_vfs::exists(&source) {
        return msg(format!("Loose asset not found: {}", source.display()));
    }

    let roots = source_roots();
    let Some((source_root_name, source_rel, destination_rel)) = roots.iter().find_map(|(root_name, prefix)| {
        let relative = relative_to(&source, &resolve(&mod_dir.join(root_name)))?;
        let rel = posix(&relative);
        Some((*root_name, rel.clone(), if prefix.is_empty() { rel } else { join_posix(prefix, &rel) }))
    }) else {
        let names: Vec<&str> = roots.iter().map(|(name, _)| *name).collect();
        return msg(format!("Loose asset must be under one of the mod roots: {}", names.join(", ")));
    };

    let target_root = resolve(game_data_dir);
    let destination = resolve(&target_root.join(&destination_rel));
    if relative_to(&destination, &target_root).is_none() {
        return msg("Loose asset destination escapes the game Data directory");
    }

    let mut manifest = read_nonempty_manifest(&mod_dir).unwrap_or_else(|| {
        json!({"mod_name": mod_name, "game": game, "game_data_dir": target_root.display().to_string(),
               "plugin": "", "files": [], "claimed_dirs": []})
    });
    if let Some(recorded) = manifest.get("game_data_dir").and_then(Value::as_str) {
        let recorded = resolve(Path::new(recorded));
        if !same_path(&recorded, &target_root) {
            return msg(format!(
                "Existing loose manifest targets {}, not {}",
                recorded.display(),
                target_root.display()
            ));
        }
    }

    let mut jobs = Vec::new();
    if source_vfs::is_dir(&source) {
        for entry in WalkDir::new(&source).sort_by_file_name().into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.into_path();
            let Some(relative) = relative_to(&path, &source).map(|r| posix(&r)) else { continue };
            if relative_to(&resolve(&path), &source).is_none() {
                return msg(format!("{} is not in the subpath of {}", path.display(), source.display()));
            }
            jobs.push(LooseCopyJob {
                dest: destination.join(&relative),
                source: path,
                rel: join_posix(&destination_rel, &relative),
                src_root: source_root_name.to_string(),
                src_rel: join_posix(&source_rel, &relative),
            });
        }
    } else {
        jobs.push(LooseCopyJob {
            source: source.clone(),
            dest: destination.clone(),
            rel: destination_rel.clone(),
            src_root: source_root_name.to_string(),
            src_rel: source_rel,
        });
    }
    let entries = copy_loose_jobs(&jobs, 0)?;
    let replaced: BTreeSet<String> = entries.iter().map(|e| entry_rel(e).to_lowercase()).collect();

    let mut files: Vec<Value> =
        manifest_files(&manifest).iter().filter(|e| !replaced.contains(&entry_rel(e).to_lowercase())).cloned().collect();
    files.extend(entries.iter().cloned());
    files.sort_by_key(|e| entry_rel(e).to_lowercase());
    set_files_and_claims(&mut manifest, files, mod_name);
    let object = manifest.as_object_mut().expect("manifest is a JSON object");
    object.insert("mod_name".into(), json!(mod_name));
    object.insert("game".into(), json!(game));
    object.insert("game_data_dir".into(), json!(target_root.display().to_string()));
    object.insert("deployed_at".into(), json!(now_isoformat()));
    write_manifest(&mod_dir, &manifest)?;

    emit(&format!("Deployed {} loose file(s): {} -> {}", entries.len(), destination_rel, destination.display()));
    Ok(destination)
}

/// Deletes the entries' files under `target`, then (unless dry run) prunes emptied directories up to `target`.
fn remove_entries(target: &Path, entries: &[&Value], dry_run: bool, emit: Emit) -> Result<Vec<String>, BuildError> {
    let mut removed = Vec::new();
    let mut dirs_touched: BTreeSet<PathBuf> = BTreeSet::new();
    for entry in entries {
        let rel = required_rel(entry)?;
        let file = target.join(rel);
        if !source_vfs::is_file(&file) {
            continue;
        }
        match if dry_run { Ok(()) } else { fs::remove_file(&file) } {
            Ok(()) => {
                removed.push(rel.to_string());
                if let Some(parent) = file.parent() {
                    dirs_touched.insert(parent.to_path_buf());
                }
                emit(&format!("  Removed: {rel}"));
            }
            Err(e) => emit(&format!("  FAILED: {rel}: {e}")),
        }
    }
    if dry_run {
        return Ok(removed);
    }
    let mut dirs: Vec<PathBuf> = dirs_touched.into_iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for dir in dirs {
        let mut current = dir;
        while current != target && source_vfs::is_dir(&current) && fs::read_dir(&current).is_ok_and(|mut d| d.next().is_none()) {
            if fs::remove_dir(&current).is_err() {
                break;
            }
            match current.parent() {
                Some(parent) => current = parent.to_path_buf(),
                None => break,
            }
        }
    }
    Ok(removed)
}

/// Removes every file in the mod's loose manifest from Data; the manifest is deleted unless `preserve_manifest`.
pub fn undeploy_loose_assets(
    mod_name: &str,
    game_data_dir: Option<&Path>,
    project_root: &Path,
    dry_run: bool,
    preserve_manifest: bool,
    emit: Emit,
) -> Result<Vec<String>, BuildError> {
    let mod_dir = mod_dir_for(project_root, mod_name);
    let Some(manifest) = read_nonempty_manifest(&mod_dir) else {
        emit(&format!("No loose manifest for {mod_name} \u{2014} nothing to undeploy"));
        return Ok(Vec::new());
    };
    let target = target_dir(game_data_dir, &manifest)?;
    let entries: Vec<&Value> = manifest_files(&manifest).iter().collect();
    let removed = remove_entries(&target, &entries, dry_run, emit)?;
    if dry_run {
        return Ok(removed);
    }
    if !preserve_manifest {
        let _ = fs::remove_file(manifest_path(&mod_dir));
    }
    emit(&format!("=== Loose undeploy complete === ({} file(s) removed)", removed.len()));
    Ok(removed)
}

/// Data-relative path an asset deploys to, from the path alone (the mod copy may already be gone).
fn loose_destination_rel(mod_dir: &Path, asset_path: &Path) -> Result<String, BuildError> {
    let requested = if asset_path.is_absolute() {
        let (resolved, root) = (resolve(asset_path), resolve(mod_dir));
        match relative_to(&resolved, &root) {
            Some(relative) => relative,
            None => return msg(format!("'{}' is not in the subpath of '{}'", resolved.display(), root.display())),
        }
    } else {
        asset_path.to_path_buf()
    };
    let parts: Vec<String> = requested
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let roots = source_roots();
    if let Some(first) = parts.first()
        && let Some((_, prefix)) = roots.iter().find(|(name, _)| name.to_lowercase() == first.to_lowercase())
    {
        return Ok(join_posix(prefix, &parts[1..].join("/")));
    }
    let names: Vec<&str> = roots.iter().map(|(name, _)| *name).collect();
    msg(format!("Loose asset must be under one of the mod roots: {}", names.join(", ")))
}

/// Inverse of [`deploy_loose_file`]: removes one tracked asset (file or directory) and its manifest entries.
pub fn undeploy_loose_file(
    mod_name: &str,
    asset_path: &Path,
    game_data_dir: Option<&Path>,
    project_root: &Path,
    dry_run: bool,
    emit: Emit,
) -> Result<Vec<String>, BuildError> {
    let mod_dir = mod_dir_for(project_root, mod_name);
    let Some(mut manifest) = read_nonempty_manifest(&mod_dir) else {
        emit(&format!("No loose manifest for {mod_name} \u{2014} nothing to undeploy"));
        return Ok(Vec::new());
    };
    let target = target_dir(game_data_dir, &manifest)?;

    let destination_rel = loose_destination_rel(&mod_dir, asset_path)?.to_lowercase();
    let entries = manifest_files(&manifest).to_vec();
    let selected: Vec<&Value> = entries
        .iter()
        .filter(|e| {
            let rel = entry_rel(e).to_lowercase();
            rel == destination_rel || rel.starts_with(&format!("{destination_rel}/"))
        })
        .collect();
    if selected.is_empty() {
        emit(&format!("Not tracked in {mod_name}'s loose manifest: {}", asset_path.display()));
        return Ok(Vec::new());
    }

    let removed = remove_entries(&target, &selected, dry_run, emit)?;
    if dry_run {
        return Ok(removed);
    }

    let dropped: BTreeSet<String> = selected.iter().map(|e| entry_rel(e).to_lowercase()).collect();
    let files: Vec<Value> = entries.iter().filter(|e| !dropped.contains(&entry_rel(e).to_lowercase())).cloned().collect();
    if files.is_empty() {
        let _ = fs::remove_file(manifest_path(&mod_dir));
    } else {
        set_files_and_claims(&mut manifest, files, mod_name);
        write_manifest(&mod_dir, &manifest)?;
    }
    emit(&format!("=== Loose undeploy complete === ({} file(s) removed)", removed.len()));
    Ok(removed)
}

/// Pulls loose asset changes from Data back into the mod: updates changed tracked files, adopts new files
/// under claimed directories, and rewrites the manifest.
pub fn import_loose_assets(
    mod_name: &str,
    game_data_dir: Option<&Path>,
    project_root: &Path,
    emit: Emit,
) -> Result<ImportSummary, BuildError> {
    let mod_dir = mod_dir_for(project_root, mod_name);
    let Some(mut manifest) = read_nonempty_manifest(&mod_dir) else {
        return msg(format!("No loose manifest for {mod_name} \u{2014} deploy loose assets first"));
    };
    let target = target_dir(game_data_dir, &manifest)?;

    let mut entries_by_rel: BTreeMap<String, Value> = BTreeMap::new();
    for entry in manifest_files(&manifest) {
        entries_by_rel.insert(required_rel(entry)?.replace('\\', "/"), entry.clone());
    }

    let mut summary = ImportSummary::default();

    for (rel, entry) in entries_by_rel.iter_mut() {
        let game_file = target.join(rel.as_str());
        if !source_vfs::is_file(&game_file) {
            summary.missing += 1;
            emit(&format!("  MISSING in game: {rel}"));
            continue;
        }
        let (mtime, size) = file_stat(&game_file)?;
        if entry.get("mtime").and_then(Value::as_f64) != Some(mtime) || entry.get("size").and_then(Value::as_u64) != Some(size) {
            let dest = map_entry_to_source(&mod_dir, entry);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(io_err(parent))?;
            }
            copy2_fast(&game_file, &dest).map_err(io_err(&dest))?;
            entry["mtime"] = json!(mtime);
            entry["size"] = json!(size);
            summary.changed += 1;
            emit(&format!("  Updated: {rel}"));
        }
    }

    let claimed: Vec<String> = manifest
        .get("claimed_dirs")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    for claim in claimed {
        let claim_dir = target.join(&claim);
        if !source_vfs::is_dir(&claim_dir) {
            continue;
        }
        for item in WalkDir::new(&claim_dir).into_iter().filter_map(Result::ok) {
            if !item.file_type().is_file() {
                continue;
            }
            let game_file = item.into_path();
            let rel = posix(&relative_to(&game_file, &target).unwrap_or_default());
            if entries_by_rel.contains_key(&rel) {
                continue;
            }
            let (src_root, src_rel) = infer_source_for_new(&mod_dir, &rel);
            let dest = mod_dir.join(&src_root).join(&src_rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(io_err(parent))?;
            }
            copy2_fast(&game_file, &dest).map_err(io_err(&dest))?;
            let (mtime, size) = file_stat(&game_file)?;
            entries_by_rel.insert(
                rel.clone(),
                json!({"rel": rel, "src_root": src_root, "src_rel": src_rel, "mtime": mtime, "size": size}),
            );
            summary.new += 1;
            emit(&format!("  New: {rel}"));
        }
    }

    set_files_and_claims(&mut manifest, entries_by_rel.into_values().collect(), mod_name);
    manifest
        .as_object_mut()
        .expect("manifest is a JSON object")
        .insert("imported_at".into(), json!(now_isoformat()));
    write_manifest(&mod_dir, &manifest)?;

    emit(&format!(
        "=== Loose import complete: {} changed, {} new, {} missing ===",
        summary.changed, summary.new, summary.missing
    ));
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, body: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    fn manifest_rels(mod_dir: &Path) -> Vec<String> {
        rels_of(manifest_files(&read_manifest(mod_dir).unwrap()))
    }

    fn deploy(root: &Path, asset: &str, data: &Path) -> Result<PathBuf, BuildError> {
        deploy_loose_file("B21_Test", Path::new(asset), "fo4", data, root, &mut |_| {})
    }

    fn undeploy_file(root: &Path, asset: &str, dry_run: bool, lines: &mut Vec<String>) -> Vec<String> {
        undeploy_loose_file("B21_Test", Path::new(asset), None, root, dry_run, &mut |l| lines.push(l.to_string())).unwrap()
    }

    #[test]
    fn deploy_file_tracks_only_that_asset_and_redeploys_in_place() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mod_dir = root.join("mods/B21_Test");
        let data = root.join("Game/Data");
        fs::create_dir_all(&data).unwrap();
        let source = mod_dir.join("data/Meshes/Props/test.nif");
        write(&source, b"first");
        write(&mod_dir.join("data/Meshes/Props/unrelated.nif"), b"x");

        let deployed = deploy(root, source.to_str().unwrap(), &data).unwrap();
        assert_eq!(deployed, resolve(&data).join("Meshes").join("Props").join("test.nif"));
        assert_eq!(source_vfs::read(&deployed).unwrap(), b"first");
        assert!(!data.join("Meshes/Props/unrelated.nif").exists());
        assert_eq!(manifest_rels(&mod_dir), ["Meshes/Props/test.nif"]);

        fs::write(&source, b"second").unwrap();
        deploy(root, "data/Meshes/Props/test.nif", &data).unwrap();
        assert_eq!(source_vfs::read(&deployed).unwrap(), b"second");
        assert_eq!(manifest_rels(&mod_dir).len(), 1);

        let outside = root.join("outside.nif");
        write(&outside, b"o");
        let err = deploy(root, outside.to_str().unwrap(), &data).unwrap_err();
        assert!(err.to_string().contains("must be under"), "{err}");
    }

    #[test]
    fn deploy_directory_keeps_unrelated_manifest_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mod_dir = root.join("mods/B21_Test");
        let data = root.join("Game/Data");
        write(&mod_dir.join("data/Meshes/Icons/first.nif"), b"first");
        write(&mod_dir.join("data/Meshes/Icons/nested/second.nif"), b"second");
        write(&mod_dir.join("data/Scripts/pending.pex"), b"staged");
        fs::create_dir_all(&data).unwrap();
        let seeded = json!({"game_data_dir": resolve(&data).display().to_string(),
                            "files": [{"rel": "Textures/existing.dds"}], "claimed_dirs": []});
        write_manifest(&mod_dir, &seeded).unwrap();

        for _ in 0..2 {
            let out = deploy(root, "data/Meshes/Icons", &data).unwrap();
            assert_eq!(source_vfs::read(out.join("nested/second.nif")).unwrap(), b"second");
        }
        assert!(!data.join("Scripts/pending.pex").exists());
        assert_eq!(
            manifest_rels(&mod_dir),
            ["Meshes/Icons/first.nif", "Meshes/Icons/nested/second.nif", "Textures/existing.dds"]
        );
    }

    #[test]
    fn deploy_rejects_a_manifest_for_another_data_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(&root.join("mods/B21_Test/data/a.txt"), b"a");
        let (one, two) = (root.join("one"), root.join("two"));
        fs::create_dir_all(&one).unwrap();
        fs::create_dir_all(&two).unwrap();
        deploy(root, "data/a.txt", &one).unwrap();
        let err = deploy(root, "data/a.txt", &two).unwrap_err();
        assert!(err.to_string().starts_with("Existing loose manifest targets"), "{err}");
    }

    #[test]
    fn undeploy_file_resolves_from_path_alone_and_drops_an_empty_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mod_dir = root.join("mods/B21_Test");
        let data = root.join("Game/Data");
        fs::create_dir_all(&data).unwrap();
        let target = mod_dir.join("data/Meshes/Props/test.nif");
        write(&target, b"nif");
        write(&mod_dir.join("data/Scripts/Keep.pex"), b"pex");
        deploy(root, "data/Meshes/Props/test.nif", &data).unwrap();
        deploy(root, "data/Scripts/Keep.pex", &data).unwrap();
        fs::remove_file(&target).unwrap();

        let mut lines = Vec::new();
        assert_eq!(undeploy_file(root, "data/Meshes/Props/test.nif", true, &mut lines), ["Meshes/Props/test.nif"]);
        assert!(data.join("Meshes/Props/test.nif").is_file());

        assert_eq!(undeploy_file(root, "data/Meshes/Props/test.nif", false, &mut lines), ["Meshes/Props/test.nif"]);
        assert!(!data.join("Meshes").exists());
        assert_eq!(source_vfs::read(data.join("Scripts/Keep.pex")).unwrap(), b"pex");
        assert_eq!(manifest_rels(&mod_dir), ["Scripts/Keep.pex"]);

        assert!(undeploy_file(root, "data/Meshes/Props/test.nif", false, &mut lines).is_empty());
        assert!(lines.last().unwrap().starts_with("Not tracked in B21_Test's loose manifest"));

        undeploy_file(root, "data/Scripts", false, &mut lines);
        assert!(!manifest_path(&mod_dir).exists());
    }

    #[test]
    fn undeploy_assets_honours_preserve_manifest_and_missing_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mod_dir = root.join("mods/B21_Test");
        let data = root.join("Game/Data");
        fs::create_dir_all(&data).unwrap();
        let mut lines = Vec::new();
        assert!(undeploy_loose_assets("B21_Test", None, root, false, false, &mut |l| lines.push(l.to_string())).unwrap().is_empty());
        assert_eq!(lines, ["No loose manifest for B21_Test \u{2014} nothing to undeploy"]);

        write(&mod_dir.join("data/a/b.txt"), b"b");
        deploy(root, "data/a", &data).unwrap();
        let removed = undeploy_loose_assets("B21_Test", None, root, false, true, &mut |_| {}).unwrap();
        assert_eq!(removed, ["a/b.txt"]);
        assert!(!data.join("a").exists());
        assert!(data.is_dir());
        assert!(manifest_path(&mod_dir).is_file());
        undeploy_loose_assets("B21_Test", None, root, false, false, &mut |_| {}).unwrap();
        assert!(!manifest_path(&mod_dir).exists());
    }

    #[test]
    fn import_pulls_changes_and_new_files_under_claimed_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mod_dir = root.join("mods/B21_Test");
        let data = root.join("Game/Data");
        fs::create_dir_all(&data).unwrap();
        write(&mod_dir.join("data/Meshes/B21_Test/a.nif"), b"a");
        write(&mod_dir.join("data/Meshes/B21_Test/gone.nif"), b"g");
        deploy(root, "data/Meshes/B21_Test", &data).unwrap();

        write(&data.join("Meshes/B21_Test/a.nif"), b"changed in game");
        write(&data.join("Meshes/B21_Test/new.nif"), b"ck made");
        fs::remove_file(data.join("Meshes/B21_Test/gone.nif")).unwrap();

        let summary = import_loose_assets("B21_Test", None, root, &mut |_| {}).unwrap();
        assert_eq!(summary, ImportSummary { changed: 1, new: 1, missing: 1 });
        assert_eq!(source_vfs::read(mod_dir.join("data/Meshes/B21_Test/a.nif")).unwrap(), b"changed in game");
        assert_eq!(source_vfs::read(mod_dir.join("data/Meshes/B21_Test/new.nif")).unwrap(), b"ck made");
        assert_eq!(
            manifest_rels(&mod_dir),
            ["Meshes/B21_Test/a.nif", "Meshes/B21_Test/gone.nif", "Meshes/B21_Test/new.nif"]
        );
        assert!(read_manifest(&mod_dir).unwrap().get("imported_at").is_some());

        let again = import_loose_assets("B21_Test", None, root, &mut |_| {}).unwrap();
        assert_eq!(again, ImportSummary { changed: 0, new: 0, missing: 1 });

        let err = import_loose_assets("Nope", None, root, &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("deploy loose assets first"));
    }
}
