use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use bsarchive_native::mod_pack::is_generated_archive_name;
use mk_build::archive_plan::{discover_mod_archives, precombine_sidecar_names as plugin_sidecar_names};
use mk_build::fsutil::copy2_fast;
use mk_build::ini::unique_archive_names;
use mk_build::loose_manifest::MANIFEST_NAME;
use mk_build::sidecars::deploy_precombine_sidecars as copy_precombine_sidecars;
use serde_json::Value;

use crate::model::source_pairs::source_pairs;
use crate::regen::RegenError;

pub fn generated_archive_names(dir: &Path, plugin_names: &[String]) -> Result<Vec<String>, RegenError> {
    let mut names = Vec::new();
    for plugin in plugin_names {
        let stem = Path::new(plugin).file_stem().unwrap_or_default().to_string_lossy().into_owned();
        for archive in discover_mod_archives(dir, &stem, &["ba2"])? {
            names.push(archive.file_name().unwrap_or_default().to_string_lossy().into_owned());
        }
    }
    Ok(unique_archive_names(&names))
}

/// `modkit build pack` names archives after the mod folder, but the game loads them by plugin stem (`<Mod> - Main.ba2`
/// against `<Plugin>.esm`). Renames those for a one-plugin output, unless a plugin-named archive is newer.
pub fn adopt_mod_named_archives(output_root: &Path, plugin_names: &[String]) -> Result<(), RegenError> {
    let ([plugin], Some(mod_name)) = (plugin_names, output_root.file_name().and_then(|name| name.to_str())) else {
        return Ok(());
    };
    let stem = Path::new(plugin).file_stem().unwrap_or_default().to_string_lossy().into_owned();
    if stem == mod_name {
        return Ok(());
    }
    for archive in discover_mod_archives(output_root, mod_name, &["ba2"])? {
        let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let target = output_root.join(format!("{stem}{}", &name[mod_name.len()..]));
        let target_is_newer = source_vfs::is_file(&target) && crate::util::named_fs::metadata(&target)?.modified()? > crate::util::named_fs::metadata(&archive)?.modified()?;
        if !target_is_newer {
            crate::util::named_fs::rename(&archive, &target)?;
        }
    }
    Ok(())
}

/// A label matches exactly or as `<label><digits>` (`Meshes` takes `Meshes1`, not `MeshesExtra`). Duplicates are kept.
pub fn archives_for_labels<S: AsRef<str>>(archive_names: &[S], labels: &[&str]) -> Vec<String> {
    archive_names
        .iter()
        .filter_map(|name| {
            let name = name.as_ref();
            let path = Path::new(name);
            let stem = path.file_stem()?.to_str()?;
            let (base, _) = stem.split_once(" - ")?;
            let prefix = format!("{base} - ");
            if !is_generated_archive_name(path, &prefix) {
                return None;
            }
            let raw_label = &stem[prefix.len()..];
            let label = raw_label.strip_suffix("_xbox").unwrap_or(raw_label);
            let wanted = labels.iter().any(|want| {
                label == *want
                    || label
                        .strip_prefix(*want)
                        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            });
            wanted.then(|| name.to_string())
        })
        .collect()
}

pub fn precombine_sidecar_names(plugin_names: &[String]) -> Vec<String> {
    plugin_names.iter().flat_map(|plugin| plugin_sidecar_names(plugin)).collect()
}

/// A deployed copy the output no longer ships is removed.
pub fn deploy_precombine_sidecars(
    output_root: &Path,
    deploy_data_dir: &Path,
    plugin_names: &[String],
) -> Result<usize, RegenError> {
    deploy_remaining_precombine_sidecars(output_root, deploy_data_dir, plugin_names, &[])
}

pub(super) fn deploy_remaining_precombine_sidecars(
    output_root: &Path,
    deploy_data_dir: &Path,
    plugin_names: &[String],
    verified_plugins: &[PathBuf],
) -> Result<usize, RegenError> {
    let mut deployed = 0;
    for name in plugin_names {
        let plugin = output_root.join(name);
        let mut names = Vec::from(plugin_sidecar_names(name));
        if verified_plugins.contains(&plugin) {
            // Packed deployment already verified root sidecars. BACUP still prunes missing root files, even ones under data/.
            names.retain(|name| !source_vfs::is_file(&output_root.join(name)));
        }
        deployed += copy_precombine_sidecars(
            &plugin,
            output_root,
            deploy_data_dir,
            &names,
            &mut |_: &str| {},
        )?;
    }
    Ok(deployed)
}

pub fn remove_precombine_sidecars(game_data_dir: &Path, plugin_names: &[String]) -> Result<Vec<String>, RegenError> {
    let mut removed = Vec::new();
    for name in precombine_sidecar_names(plugin_names) {
        let path = game_data_dir.join(&name);
        if source_vfs::is_file(&path) {
            crate::util::named_fs::remove_file(&path)?;
            removed.push(name);
        }
    }
    Ok(removed)
}

pub fn deployed_loose_manifest_path(deploy_data_dir: &Path, mod_name: &str) -> PathBuf {
    deploy_data_dir.join(format!(".bacup-loose-{mod_name}.json"))
}

/// An unreadable manifest is dropped without removing anything.
pub fn remove_tracked_loose_deployment(deploy_data_dir: &Path, mod_name: &str) -> Result<Vec<String>, RegenError> {
    let manifest_path = deployed_loose_manifest_path(deploy_data_dir, mod_name);
    if !source_vfs::is_file(&manifest_path) {
        return Ok(Vec::new());
    }
    let manifest: Option<Value> = source_vfs::read_to_string(&manifest_path).ok().and_then(|text| serde_json::from_str(&text).ok());
    let Some(manifest) = manifest else {
        crate::util::named_fs::remove_file(&manifest_path)?;
        return Ok(Vec::new());
    };

    let mut removed = Vec::new();
    let mut touched_dirs: Vec<PathBuf> = Vec::new();
    for entry in manifest.get("files").and_then(Value::as_array).into_iter().flatten() {
        let rel_text = entry.get("rel").and_then(Value::as_str).unwrap_or_default().replace('\\', "/");
        let rel = Path::new(&rel_text);
        let mut parts = Vec::new();
        let mut valid = !rel.is_absolute();
        for component in rel.components() {
            match component {
                Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
                Component::CurDir => {}
                _ => valid = false,
            }
        }
        if !valid || parts.is_empty() {
            continue;
        }
        let deployed = parts.iter().fold(deploy_data_dir.to_path_buf(), |acc, part| acc.join(part));
        if source_vfs::is_file(&deployed) {
            crate::util::named_fs::remove_file(&deployed)?;
            removed.push(parts.join("/"));
            if let Some(parent) = deployed.parent() {
                touched_dirs.push(parent.to_path_buf());
            }
        }
    }
    touched_dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
    for mut directory in touched_dirs {
        while directory != deploy_data_dir && fs::remove_dir(&directory).is_ok() {
            match directory.parent() {
                Some(parent) => directory = parent.to_path_buf(),
                None => break,
            }
        }
    }
    crate::util::named_fs::remove_file(&manifest_path)?;
    Ok(removed)
}

pub fn save_deployed_loose_manifest(output_root: &Path, deploy_data_dir: &Path, mod_name: &str) -> Result<(), RegenError> {
    let source = output_root.join(MANIFEST_NAME);
    if source_vfs::is_file(&source) {
        copy2_fast(&source, &deployed_loose_manifest_path(deploy_data_dir, mod_name))?;
    }
    Ok(())
}

/// The Load Order LOD tool reads the overlay beside the plugin; a deployed copy the output no longer has is removed.
pub fn deploy_object_lod_overlays(output_root: &Path, deploy_data_dir: &Path, plugin_names: &[String]) -> Result<usize, RegenError> {
    let mut deployed = 0;
    for plugin in plugin_names {
        let source = lodgen_native::input::persisted_object_lod_overlay(&output_root.join(plugin));
        let destination = lodgen_native::input::persisted_object_lod_overlay(&deploy_data_dir.join(plugin));
        if source_vfs::is_file(&source) {
            copy2_fast(&source, &destination)?;
            deployed += 1;
        } else if source_vfs::is_file(&destination) {
            crate::util::named_fs::remove_file(&destination)?;
        }
    }
    Ok(deployed)
}

pub fn deploy_lod_settings(output_root: &Path, deploy_data_dir: &Path) -> Result<usize, RegenError> {
    let source_root = output_root.join("data").join("LODSettings");
    if !source_vfs::is_dir(&source_root) {
        return Ok(0);
    }
    let mut deployed = 0;
    for entry in walkdir::WalkDir::new(&source_root) {
        let entry = entry.map_err(|err| io::Error::other(err.to_string()))?;
        let source = entry.path();
        let is_lod = source.extension().is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("lod"));
        if !entry.file_type().is_file() || !is_lod {
            continue;
        }
        let relative = source.strip_prefix(&source_root).unwrap_or(source);
        let destination = deploy_data_dir.join("LODSettings").join(relative);
        if let Some(parent) = destination.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        copy2_fast(source, &destination)?;
        deployed += 1;
    }
    Ok(deployed)
}

/// The deploy reads the plugin by the mod's name while the output plugin keeps its own.
#[must_use = "the alias exists only while this guard is alive"]
pub struct ExposedPluginDir {
    alias: Option<PathBuf>,
}

impl Drop for ExposedPluginDir {
    fn drop(&mut self) {
        if let Some(alias) = self.alias.take() {
            let _ = fs::remove_file(alias);
        }
    }
}

pub fn expose_plugin_mod_dir(output_root_name: &str, plugin_name: &str, project_root: &Path) -> Result<ExposedPluginDir, RegenError> {
    if output_root_name.is_empty() || matches!(output_root_name, "." | "..") || output_root_name.contains(['/', '\\']) {
        return Err(RegenError::Invalid(format!("invalid output mod name: {output_root_name:?}")));
    }
    let mod_dir = project_root.join("mods").join(output_root_name);
    // A converted user mod keeps its own plugin name.
    let user_mod_plugin = !plugin_name.contains(['/', '\\']) && source_vfs::is_file(&mod_dir.join(plugin_name));
    if !user_mod_plugin && !source_pairs().iter().any(|pair| pair.output_plugin_name() == plugin_name) {
        return Err(RegenError::Invalid(format!("unsupported conversion output plugin: {plugin_name}")));
    }
    if !source_vfs::is_dir(&mod_dir) {
        return Err(RegenError::NotFound(format!("missing plugin output dir: {}", mod_dir.display())));
    }
    let plugin_stem = Path::new(plugin_name).file_stem().unwrap_or_default().to_string_lossy();
    if output_root_name == plugin_stem {
        return Ok(ExposedPluginDir { alias: None });
    }

    let plugin_path = mod_dir.join(plugin_name);
    if !source_vfs::is_file(&plugin_path) {
        return Err(RegenError::NotFound(format!("missing plugin output: {}", plugin_path.display())));
    }
    let suffix = plugin_path.extension().map(|ext| format!(".{}", ext.to_string_lossy())).unwrap_or_default();
    let alias = mod_dir.join(format!("{output_root_name}{suffix}"));
    if source_vfs::exists(&alias) {
        return Err(RegenError::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("temporary deploy alias already exists: {}", alias.display()),
        )));
    }
    if fs::hard_link(&plugin_path, &alias).is_err() {
        copy2_fast(&plugin_path, &alias)?;
    }
    Ok(ExposedPluginDir { alias: Some(alias) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconcile_skips_deployed_root_sidecars_and_keeps_aliases_and_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("output");
        let target = temp.path().join("deploy");
        fs::create_dir_all(root.join("data")).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(root.join("A.cdx"), b"A").unwrap();
        fs::write(root.join("data/A - Exterior.cdx"), b"data only").unwrap();
        fs::write(target.join("A.cdx"), b"A").unwrap();
        fs::write(target.join("A - Exterior.cdx"), b"data only").unwrap();
        fs::write(target.join("A - Geometry.csg"), b"stale").unwrap();
        fs::write(root.join("B.cdx"), b"B").unwrap();
        fs::write(root.join("C.cdx"), b"C").unwrap();

        let copied = deploy_remaining_precombine_sidecars(
            &root, &target, &["A.esm".into(), "B.esm".into(), "C.esm".into()],
            &[root.join("A.esm"), root.join("Alias.esm"), temp.path().join("C.esm")],
        ).unwrap();

        assert_eq!(copied, 2);
        assert_eq!(fs::read(target.join("A.cdx")).unwrap(), b"A");
        assert_eq!(fs::read(target.join("B.cdx")).unwrap(), b"B");
        assert_eq!(fs::read(target.join("C.cdx")).unwrap(), b"C");
        assert!(!target.join("A - Exterior.cdx").exists());
        assert!(!target.join("A - Geometry.csg").exists());

        fs::write(target.join("A.cdx"), b"unverified loose copy").unwrap();
        assert_eq!(deploy_precombine_sidecars(&root, &target, &["A.esm".into()]).unwrap(), 1);
        assert_eq!(fs::read(target.join("A.cdx")).unwrap(), b"A");
    }
}
