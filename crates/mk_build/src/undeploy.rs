use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::archive_plan::{discover_mod_archives, precombine_sidecar_names};
use crate::deploy_steps::{io_err, xse_dir_name};
use crate::error::BuildError;
use crate::hooks::BuildHooks;
use crate::layout::{
    AUX_LOOSE_DIRS, XSE_LOOSE_DATA_DIRS, always_loose_files, compiled_script_files,
};
use crate::plugin_source::resolve_plugin_source;
use crate::progress::Emit;
use crate::sidecars::remove_loose_string_sidecars;

#[derive(Debug, Default, Clone)]
pub struct UndeployOptions {
    pub game: String,
    pub game_data_dir: PathBuf,
    pub no_esp: bool,
    pub dry_run: bool,
    pub source: Option<PathBuf>,
    /// `Some(["all"])` removes every patch plugin the mod has.
    pub patches: Option<Vec<String>>,
    pub project_root: Option<PathBuf>,
}

/// Files under `root` in the order Python's `Path.rglob("*")` yields them: breadth-first, each directory
/// alphabetical (NTFS order), so a directory's own files come before its subdirectories' files.
pub fn rglob_files(root: &Path) -> Vec<PathBuf> {
    let (mut files, mut queue) = (Vec::new(), VecDeque::from([root.to_path_buf()]));
    while let Some(dir) = queue.pop_front() {
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = read.filter_map(Result::ok).collect();
        entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_lowercase());
        for entry in entries {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => queue.push_back(entry.path()),
                Ok(kind) if kind.is_file() => files.push(entry.path()),
                _ => {}
            }
        }
    }
    files
}

struct Remover<'a, 'e> {
    data: &'a Path,
    dry_run: bool,
    removed: Vec<String>,
    emit: Emit<'e>,
}

impl Remover<'_, '_> {
    /// Deletes `data/<relative>` when it is a file; `label` is what is returned, `shown` what is announced.
    fn file(&mut self, relative: &Path, label: String, shown: &str) -> Result<(), BuildError> {
        let deployed = self.data.join(relative);
        if source_vfs::is_file(&deployed) {
            if !self.dry_run {
                fs::remove_file(&deployed).map_err(io_err(&deployed))?;
            }
            (self.emit)(&format!("Removed: {shown}"));
            self.removed.push(label);
        }
        Ok(())
    }

    fn mirrored_files(&mut self, mod_dir: &Path, subdir: &str) -> Result<(), BuildError> {
        let root = mod_dir.join(subdir);
        for source in rglob_files(&root) {
            let relative = source.strip_prefix(&root).unwrap_or(&source);
            let label = format!("{subdir}/{}", relative.display());
            self.file(&Path::new(subdir).join(relative), label.clone(), &label)?;
        }
        Ok(())
    }

    /// Unlinks only this mod's files under `Data/<subdir>/`, then prunes the empty directories it owned
    /// (`remove_dir` refuses non-empty ones, so a root shared with another mod survives).
    fn loose_dir(&mut self, mod_dir: &Path, subdir: &str) -> Result<(), BuildError> {
        let root = mod_dir.join(subdir);
        if !source_vfs::is_dir(&root) {
            return Ok(());
        }
        self.mirrored_files(mod_dir, subdir)?;
        if self.dry_run {
            return Ok(());
        }
        let mut dirs: Vec<PathBuf> = WalkDir::new(&root)
            .min_depth(1)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_dir())
            .map(|entry| entry.into_path())
            .collect();
        dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
        for dir in dirs {
            let relative = dir.strip_prefix(&root).unwrap_or(&dir);
            let _ = fs::remove_dir(self.data.join(subdir).join(relative));
        }
        let _ = fs::remove_dir(self.data.join(subdir));
        Ok(())
    }
}

fn plugin_stem(
    mod_name: &str,
    mod_dir: &Path,
    opts: &UndeployOptions,
    hooks: &dyn BuildHooks,
) -> Result<String, BuildError> {
    if !source_vfs::is_dir(&mod_dir) {
        return Ok(mod_name.to_string());
    }
    match resolve_plugin_source(mod_dir, opts.source.as_deref(), hooks) {
        Ok((_, plugin)) => Ok(plugin
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()),
        // Only a missing file is swallowed, and only when no explicit source was given.
        Err(BuildError::Message(text))
            if opts.source.is_none()
                && text.starts_with("No plugin binary or authoring source found") =>
        {
            Ok(mod_name.to_string())
        }
        Err(err) => Err(err),
    }
}

/// Removes the deployed files of `mod_name`; returns what was (or, with `dry_run`, would be) removed.
pub fn undeploy_mod(
    mod_name: &str,
    opts: &UndeployOptions,
    hooks: &dyn BuildHooks,
    emit: Emit,
) -> Result<Vec<String>, BuildError> {
    let project_root = opts
        .project_root
        .as_deref()
        .ok_or_else(|| BuildError::Message("project_root is required".to_string()))?;
    let mod_dir = project_root.join("mods").join(mod_name);
    let data = opts.game_data_dir.as_path();
    let xse = xse_dir_name(&opts.game)?;
    let mut out = Remover {
        data,
        dry_run: opts.dry_run,
        removed: Vec::new(),
        emit,
    };

    if opts.no_esp {
        if !source_vfs::is_dir(&mod_dir.join(xse)) {
            (out.emit)(&format!(
                "No {xse}/ directory under {} — nothing to undeploy",
                mod_dir.display()
            ));
            return Ok(out.removed);
        }
        out.mirrored_files(&mod_dir, xse)?;
        for dir in AUX_LOOSE_DIRS.iter().chain(XSE_LOOSE_DATA_DIRS) {
            out.loose_dir(&mod_dir, dir)?;
        }
        for (_, relative) in compiled_script_files(&mod_dir) {
            let label = relative.to_string_lossy().replace('\\', "/");
            out.file(&relative, label, &relative.display().to_string())?;
        }
        if out.removed.is_empty() {
            (out.emit)(&format!(
                "No deployed {xse} files found for {mod_name} in {}",
                data.display()
            ));
        } else {
            (out.emit)(&format!(
                "=== Undeploy complete === ({} file(s) removed)",
                out.removed.len()
            ));
        }
        return Ok(out.removed);
    }

    let plugin_base = plugin_stem(mod_name, &mod_dir, opts, hooks)?;
    for ext in ["esp", "esl", "esm"] {
        let name = format!("{plugin_base}.{ext}");
        out.file(Path::new(&name), name.clone(), &name)?;
    }
    for archive in discover_mod_archives(data, &plugin_base, &["ba2", "bsa"])? {
        if !opts.dry_run {
            fs::remove_file(&archive).map_err(io_err(&archive))?;
        }
        let name = archive
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        (out.emit)(&format!("Removed: {name}"));
        out.removed.push(name);
    }
    for name in precombine_sidecar_names(&plugin_base) {
        out.file(Path::new(&name), name.clone(), &name)?;
    }
    for (relative, _) in always_loose_files(&mod_dir)? {
        let posix = relative.to_string_lossy().replace('\\', "/");
        out.file(&relative, posix.clone(), &posix)?;
    }
    let strings = remove_loose_string_sidecars(
        data,
        &plugin_base,
        &mut *out.emit,
        false,
        opts.dry_run,
        &HashSet::new(),
    )
    .map_err(io_err(&data.join("Strings")))?;
    out.removed.extend(strings);

    out.mirrored_files(&mod_dir, xse)?;
    for aux in AUX_LOOSE_DIRS {
        out.loose_dir(&mod_dir, aux)?;
    }
    out.loose_dir(&mod_dir, "Terrain")?;

    if let Some(patches) = &opts.patches {
        let names = if patches.iter().any(|name| name == "all") {
            hooks.list_patches(&mod_dir)?
        } else {
            patches.clone()
        };
        for name in names {
            let plugin_file = hooks.patch_plugin_name(&mod_dir, &name);
            let deployed = data.join(&plugin_file);
            if source_vfs::is_file(&deployed) {
                if !opts.dry_run {
                    fs::remove_file(&deployed).map_err(io_err(&deployed))?;
                }
                (out.emit)(&format!("Removed patch: {plugin_file}"));
                out.removed.push(plugin_file);
            }
        }
    }

    if out.removed.is_empty() {
        (out.emit)(&format!(
            "No deployed files found for {mod_name} in {}",
            data.display()
        ));
    } else {
        (out.emit)(&format!(
            "=== Undeploy complete === ({} file(s) removed)",
            out.removed.len()
        ));
    }
    Ok(out.removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::FakeHooks;

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn opts(root: &Path, data: &Path) -> UndeployOptions {
        UndeployOptions {
            game: "fo4".into(),
            game_data_dir: data.to_path_buf(),
            project_root: Some(root.to_path_buf()),
            ..UndeployOptions::default()
        }
    }

    fn run(name: &str, opts: &UndeployOptions) -> Vec<String> {
        undeploy_mod(name, opts, &FakeHooks, &mut |_| {}).unwrap()
    }

    #[test]
    fn removes_generated_archives_and_strings_but_keeps_manual_ones() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("Game/Data");
        let name = "B21_Test";
        for file in [
            format!("{name}.esp"),
            format!("{name} - Main.ba2"),
            format!("{name} - HiRes.ba2"),
            format!("Strings/{name}_en.STRINGS"),
            format!("Strings/{name}.esm_en.ILSTRINGS"),
            format!("Strings/{name}Other_en.STRINGS"),
        ] {
            write(&data.join(file), b"x");
        }
        fs::create_dir_all(root.path().join("mods").join(name)).unwrap();

        let removed = run(name, &opts(root.path(), &data));

        assert!(removed.contains(&format!("{name}.esp")));
        assert!(removed.contains(&format!("{name} - Main.ba2")));
        assert!(removed.contains(&format!("Strings/{name}_en.STRINGS")));
        assert!(removed.contains(&format!("Strings/{name}.esm_en.ILSTRINGS")));
        assert!(!data.join(format!("{name}.esp")).exists());
        assert!(data.join(format!("{name} - HiRes.ba2")).exists());
        assert!(
            data.join(format!("Strings/{name}Other_en.STRINGS"))
                .exists()
        );
    }

    #[test]
    fn no_esp_removes_only_shipped_scripts_and_dry_run_touches_nothing() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("Game/Data");
        let mod_dir = root.path().join("mods/fusion-map-fo4");
        for relative in [
            "F4SE/Plugins/FusionMap.dll",
            "Scripts/FusionMap.pex",
            "Scripts/B21/Helper.PEX",
            "Scripts/Source/User/FusionMap.psc",
            "data/Scripts/FusionMap.pex",
            "data/Scripts/B21/Launcher.pex",
        ] {
            write(&mod_dir.join(relative), b"x");
        }
        for relative in [
            "F4SE/Plugins/FusionMap.dll",
            "Scripts/FusionMap.pex",
            "Scripts/B21/Helper.PEX",
            "Scripts/B21/Launcher.pex",
            "Scripts/F4SE.pex",
            "Scripts/B21/OtherMod.pex",
            "Scripts/Source/User/Import.pex",
        ] {
            write(&data.join(relative), b"x");
        }
        let mut options = opts(root.path(), &data);
        options.no_esp = true;
        options.dry_run = true;
        let preview = run("fusion-map-fo4", &options);
        assert_eq!(preview.len(), 4);
        assert!(data.join("Scripts/B21/Helper.PEX").exists());

        options.dry_run = false;
        let mut removed: Vec<String> = run("fusion-map-fo4", &options)
            .iter()
            .map(|label| label.replace('\\', "/"))
            .collect();
        removed.sort();
        assert_eq!(
            removed,
            [
                "F4SE/Plugins/FusionMap.dll",
                "Scripts/B21/Helper.PEX",
                "Scripts/B21/Launcher.pex",
                "Scripts/FusionMap.pex",
            ]
        );
        assert!(data.join("Scripts/F4SE.pex").exists());
        assert!(data.join("Scripts/B21/OtherMod.pex").exists());
        assert!(data.join("Scripts/Source/User/Import.pex").exists());
    }

    #[test]
    fn shared_aux_root_survives_while_owned_dirs_are_pruned() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("Data");
        let mod_dir = root.path().join("mods/B21_Test");
        write(&mod_dir.join("B21_Test.esp"), b"p");
        write(&mod_dir.join("PrismaUI_F4/views/B21_Test/index.html"), b"a");
        write(&data.join("PrismaUI_F4/views/B21_Test/index.html"), b"a");
        write(&data.join("PrismaUI_F4/views/Other/index.html"), b"b");

        run("B21_Test", &opts(root.path(), &data));

        assert!(!data.join("PrismaUI_F4/views/B21_Test").exists());
        assert!(data.join("PrismaUI_F4/views/Other/index.html").exists());
    }
}
