use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::archive_plan::precombine_sidecar_names;
use crate::deployer::DeployResult;
use crate::error::BuildError;
use crate::fsutil::{copy2_fast, verified_copy};
use crate::layout::{always_loose_files, xse_plugin_dir_for};
use crate::progress::Emit;
use crate::sidecars::{deploy_precombine_sidecars, plugin_string_files, remove_loose_string_sidecars};

pub const LEGACY_DEPLOY_PATHS_FILE: &str = "legacy_xse_paths.txt";

pub(crate) fn io_err(path: &Path) -> impl Fn(io::Error) -> BuildError + '_ {
    move |source| BuildError::Io { path: path.to_path_buf(), source }
}

pub(crate) fn xse_dir_name(game: &str) -> Result<&'static str, BuildError> {
    xse_plugin_dir_for(game)
        .ok_or_else(|| BuildError::Message(format!("no script-extender directory for game '{game}'")))
}

/// Every file under `root`, ordered by casefolded path components.
pub(crate) fn sorted_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .collect();
    files.sort_by_cached_key(|path| {
        path.components().map(|part| part.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>()
    });
    files
}

pub(crate) fn copy_into(source: &Path, destination: &Path) -> Result<(), BuildError> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(io_err(parent))?;
    }
    copy2_fast(source, destination).map_err(io_err(destination))
}

pub(crate) fn verified(source: &Path, destination: &Path) -> Result<(), BuildError> {
    verified_copy(source, destination).map_err(|err| BuildError::Message(err.to_string()))
}

/// A plugin settings file (`.toml`, or a legacy/third-party `.ini`) that `preserve_xse_inis` keeps when installed.
pub fn is_xse_settings_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ini") || ext.eq_ignore_ascii_case("toml"))
}

/// Copy `<mod>/<XSE>/**` into `<target>/<XSE>/`, first deleting `remove_paths`. Returns the copy count and the
/// posix-style relative paths of settings files kept by `preserve_xse_inis`.
pub fn deploy_xse_files(
    mod_dir: &Path,
    target_data_dir: &Path,
    game: &str,
    preserve_xse_inis: bool,
    remove_paths: &[String],
    emit: Emit,
) -> Result<(usize, Vec<String>), BuildError> {
    let ext_dir = xse_dir_name(game)?;
    for relative in remove_paths {
        let stale = target_data_dir.join(relative);
        if source_vfs::is_file(&stale) {
            fs::remove_file(&stale).map_err(io_err(&stale))?;
            emit(&format!("  Removed legacy file: {relative}"));
        }
    }
    let xse_dir = mod_dir.join(ext_dir);
    let (mut copied, mut preserved) = (0, Vec::new());
    for source in sorted_files(&xse_dir) {
        let relative = Path::new(ext_dir).join(source.strip_prefix(&xse_dir).unwrap_or(&source));
        let destination = target_data_dir.join(&relative);
        if preserve_xse_inis && is_xse_settings_file(&source) && source_vfs::is_file(&destination) {
            preserved.push(relative.to_string_lossy().replace('\\', "/"));
            emit(&format!("  Preserved existing INI: {}", relative.display()));
            continue;
        }
        copy_into(&source, &destination)?;
        copied += 1;
        emit(&format!("  Copied: {}", relative.display()));
    }
    Ok((copied, preserved))
}

pub(crate) struct Deployment<'a> {
    pub mod_dir: PathBuf,
    pub target: PathBuf,
    pub game: String,
    pub preserve_xse_inis: bool,
    pub result: DeployResult,
    pub emit: Emit<'a>,
}

impl Deployment<'_> {
    pub fn say(&mut self, line: &str) {
        (self.emit)(line);
    }

    /// `strict` makes a missing XSE dir an error (the `--no-esp` path).
    pub fn deploy_xse_tree(&mut self, strict: bool) -> Result<usize, BuildError> {
        let ext_dir = xse_dir_name(&self.game)?;
        let xse_dir = self.mod_dir.join(ext_dir);
        if !source_vfs::is_dir(&xse_dir) {
            if strict {
                return Err(BuildError::Message(format!(
                    "--no-esp expected {} but it does not exist. Build/install your {ext_dir} plugin first (e.g. xmake install -y).",
                    xse_dir.display()
                )));
            }
            return Ok(0);
        }
        let manifest = self.mod_dir.join(LEGACY_DEPLOY_PATHS_FILE);
        let remove_paths: Vec<String> = if source_vfs::is_file(&manifest) {
            source_vfs::read_to_string(&manifest)
                .map_err(io_err(&manifest))?
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        } else {
            Vec::new()
        };
        let (copied, preserved) = deploy_xse_files(
            &self.mod_dir,
            &self.target,
            &self.game,
            self.preserve_xse_inis,
            &remove_paths,
            &mut *self.emit,
        )?;
        self.result.preserved_xse_inis.extend(preserved);
        self.result.loose_files_deployed += copied;
        Ok(copied)
    }

    pub fn deploy_loose_dir(&mut self, subdir: &str) -> Result<usize, BuildError> {
        let src_root = self.mod_dir.join(subdir);
        if !source_vfs::is_dir(&src_root) {
            return Ok(0);
        }
        let mut copied = 0;
        for source in sorted_files(&src_root) {
            let relative = source.strip_prefix(&src_root).unwrap_or(&source).to_path_buf();
            copy_into(&source, &self.target.join(subdir).join(&relative))?;
            self.result.loose_files_deployed += 1;
            copied += 1;
            self.say(&format!("  Copied: {subdir}/{}", relative.display()));
        }
        Ok(copied)
    }

    /// Like `deploy_loose_dir` but silent, skipping files `skip` rejects (the esp path's Meshes and MCM roots).
    pub fn deploy_loose_dir_quiet(
        &mut self,
        subdir: &str,
        skip: impl Fn(&Path) -> bool,
    ) -> Result<usize, BuildError> {
        let src_root = self.mod_dir.join(subdir);
        let mut copied = 0;
        if !source_vfs::is_dir(&src_root) {
            return Ok(copied);
        }
        for source in sorted_files(&src_root) {
            if skip(&source) {
                continue;
            }
            let relative = source.strip_prefix(&src_root).unwrap_or(&source);
            copy_into(&source, &self.target.join(subdir).join(relative))?;
            self.result.loose_files_deployed += 1;
            copied += 1;
        }
        Ok(copied)
    }

    /// A freshly packed archive already carries the strings, so `packed` deploys none loose and only drops stale ones.
    pub fn deploy_strings(&mut self, plugin: &Path, packed: bool) -> Result<(), BuildError> {
        let files = if packed { Vec::new() } else { plugin_string_files(plugin).map_err(io_err(plugin))? };
        if files.is_empty() && !packed {
            return Ok(());
        }
        if !files.is_empty() {
            let destination = self.target.join("Strings");
            fs::create_dir_all(&destination).map_err(io_err(&destination))?;
            for source in &files {
                let name = source.file_name().unwrap_or_default().to_string_lossy().into_owned();
                verified(source, &destination.join(&name))?;
                self.result.strings_deployed += 1;
                self.say(&format!("  Copied: Strings/{name}"));
            }
        }
        let keep: HashSet<String> = files
            .iter()
            .map(|path| path.file_name().unwrap_or_default().to_string_lossy().to_lowercase())
            .collect();
        let stem = plugin.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        remove_loose_string_sidecars(&self.target, &stem, &mut *self.emit, true, false, &keep)
            .map_err(io_err(&self.target))?;
        Ok(())
    }

    pub fn deploy_precombine(&mut self, plugin: &Path, data_dir: &Path) -> Result<(), BuildError> {
        let names = precombine_sidecar_names(&plugin.file_name().unwrap_or_default().to_string_lossy());
        let deployed = deploy_precombine_sidecars(plugin, data_dir, &self.target, &names, &mut *self.emit)
            .map_err(io_err(plugin))?;
        self.result.loose_files_deployed += deployed;
        Ok(())
    }

    pub fn deploy_always_loose(&mut self) -> Result<(), BuildError> {
        for (relative, source) in always_loose_files(&self.mod_dir)? {
            if !source_vfs::is_file(&source) {
                self.say(&format!("  WARNING: always-loose source missing: {}", source.display()));
                continue;
            }
            let destination = self.target.join(&relative);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).map_err(io_err(parent))?;
            }
            verified(&source, &destination)?;
            self.result.loose_files_deployed += 1;
            let posix = relative.to_string_lossy().replace('\\', "/");
            self.say(&format!("  Copied (always loose): {posix}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_keeps_installed_toml_and_ini_but_copies_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let (mod_dir, target) = (tmp.path().join("mod"), tmp.path().join("data"));
        for dir in [&mod_dir, &target] {
            fs::create_dir_all(dir.join("F4SE/Plugins")).unwrap();
        }
        for name in ["X.toml", "X.ini", "X.dll", "New.toml"] {
            fs::write(mod_dir.join("F4SE/Plugins").join(name), "shipped").unwrap();
        }
        for name in ["X.toml", "X.ini", "X.dll"] {
            fs::write(target.join("F4SE/Plugins").join(name), "user").unwrap();
        }
        let (copied, preserved) = deploy_xse_files(&mod_dir, &target, "fo4", true, &[], &mut |_| {}).unwrap();
        assert_eq!(copied, 2);
        assert_eq!(preserved, ["F4SE/Plugins/X.ini", "F4SE/Plugins/X.toml"]);
        let read = |name: &str| source_vfs::read_to_string(target.join("F4SE/Plugins").join(name)).unwrap();
        assert_eq!((read("X.toml"), read("X.ini"), read("X.dll"), read("New.toml")), ("user".into(), "user".into(), "shipped".into(), "shipped".into()));
    }
}
