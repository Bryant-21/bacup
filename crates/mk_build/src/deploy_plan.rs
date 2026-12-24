use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::archive_plan::discover_mod_archives;
use crate::deployer::is_patches_only;
use crate::deploy_steps::{is_xse_settings_file, sorted_files, xse_dir_name};
use crate::error::BuildError;
use crate::hooks::BuildHooks;
use crate::layout::{AUX_LOOSE_DIRS, XSE_LOOSE_DATA_DIRS, always_loose_files, compiled_script_files, resolve};
use crate::loose_manifest::{SourceFile, iter_source_files};
use crate::plugin_source::resolve_plugin_source;
use crate::sidecars::{plugin_string_files, remove_loose_string_sidecars};
use crate::undeploy::rglob_files;

#[derive(Debug, Clone)]
pub struct PlanOptions {
    pub game: String,
    pub source: Option<PathBuf>,
    pub no_esp: bool,
    pub esp_only: bool,
    pub loose: bool,
    pub skip_build: bool,
    pub skip_pack: bool,
    pub skip_papyrus_compile: bool,
    pub preserve_xse_inis: bool,
    /// `Some(["all"])` plans every patch the mod has.
    pub patches: Option<Vec<String>>,
    pub fo4_ba2_target: String,
}

impl PlanOptions {
    pub fn new(game: &str) -> Self {
        Self {
            game: game.to_string(),
            source: None,
            no_esp: false,
            esp_only: false,
            loose: false,
            skip_build: false,
            skip_pack: false,
            skip_papyrus_compile: false,
            preserve_xse_inis: false,
            patches: None,
            fo4_ba2_target: "og".to_string(),
        }
    }
}

fn message(text: impl Into<String>) -> BuildError {
    BuildError::Message(text.into())
}

/// `base / "a/b"` with every segment pushed separately, so separators are native.
fn join_rel(base: &Path, relative: &str) -> PathBuf {
    relative
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .fold(base.to_path_buf(), |acc, part| acc.join(part))
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|found| found.eq_ignore_ascii_case(ext))
}

/// Orders each source root's files breadth-first like `rglob_files`, not sorted. `files` arrives grouped by root.
fn rglob_ordered(mod_dir: &Path, files: Vec<SourceFile>) -> Vec<SourceFile> {
    let mut ordered = Vec::with_capacity(files.len());
    for group in files.chunk_by(|a, b| a.src_root == b.src_root) {
        let position: HashMap<PathBuf, usize> = rglob_files(&mod_dir.join(group[0].src_root))
            .into_iter()
            .enumerate()
            .map(|(index, path)| (path, index))
            .collect();
        let mut group = group.to_vec();
        group.sort_by_key(|file| position.get(&file.abs_path).copied());
        ordered.extend(group);
    }
    ordered
}

fn file_name(path: &Path) -> &Path {
    Path::new(path.file_name().unwrap_or_default())
}

struct Plan {
    target: PathBuf,
    xse: &'static str,
    loose: bool,
    preserve_xse_inis: bool,
    operations: Vec<Value>,
    pending: Vec<Value>,
    copies: Vec<Value>,
    copy_index: HashMap<String, usize>,
}

impl Plan {
    fn copy(&mut self, path: &Path, relative: &Path) -> Result<(), BuildError> {
        let destination = self.target.join(relative);
        let first = relative
            .components()
            .next()
            .map(|part| part.as_os_str().to_string_lossy().to_lowercase());
        let keep = self.preserve_xse_inis
            && first.as_deref() == Some(self.xse.to_lowercase().as_str())
            && is_xse_settings_file(path)
            && source_vfs::is_file(&destination);
        let key = text(&destination).to_lowercase();
        let entry = json!({
            "action": if keep { "preserve" } else { "copy" },
            "source": text(path),
            "destination": text(&destination),
            "exists": source_vfs::exists(&destination),
        });
        match self.copy_index.get(&key) {
            Some(&index) => {
                let previous = self.copies[index]["source"].as_str().unwrap_or_default();
                if self.loose && previous.to_lowercase() != text(path).to_lowercase() {
                    return Err(message(format!(
                        "duplicate loose deployment path {}: {previous} and {}",
                        relative.display(),
                        path.display()
                    )));
                }
                self.copies[index] = entry;
            }
            None => {
                self.copy_index.insert(key, self.copies.len());
                self.copies.push(entry);
            }
        }
        Ok(())
    }

    fn tree(&mut self, root: &Path, prefix: &str, exclude_xml: bool) -> Result<(), BuildError> {
        for path in sorted_files(root) {
            if !(exclude_xml && has_ext(&path, "xml")) {
                let relative = Path::new(prefix).join(path.strip_prefix(root).unwrap_or(&path));
                self.copy(&path, &relative)?;
            }
        }
        Ok(())
    }

    fn strings(&mut self, plugin: &Path, packed: bool) -> Result<(), BuildError> {
        let files = if packed {
            Vec::new()
        } else {
            plugin_string_files(plugin).map_err(|source| BuildError::Io {
                path: plugin.to_path_buf(),
                source,
            })?
        };
        for path in &files {
            self.copy(path, &Path::new("Strings").join(file_name(path)))?;
        }
        if (!files.is_empty() || packed) && !self.loose {
            let keep: HashSet<String> = files
                .iter()
                .map(|path| file_name(path).to_string_lossy().to_lowercase())
                .collect();
            let stem = plugin.file_stem().unwrap_or_default().to_string_lossy();
            let stale =
                remove_loose_string_sidecars(&self.target, &stem, &mut |_| {}, false, true, &keep)
                    .map_err(|source| BuildError::Io {
                        path: self.target.join("Strings"),
                        source,
                    })?;
            for relative in stale {
                self.operations.push(json!({"action": "remove", "destination": text(&join_rel(&self.target, &relative))}));
            }
        }
        Ok(())
    }

    fn compile_papyrus(&mut self, mod_dir: &Path) {
        let sources = sorted_files(&mod_dir.join("Scripts").join("Source").join("User"))
            .iter()
            .filter(|path| has_ext(path, "psc"))
            .count();
        if sources > 0 {
            self.pending.push(json!({
                "action": "compile_papyrus",
                "sources": sources,
                "output_directory": text(&mod_dir.join("data").join("Scripts")),
            }));
        }
    }
}

/// Dry-run inventory, as JSON, of what `deploy_mod` would copy, remove and still has to build. Writes nothing.
pub fn plan_deploy(
    mod_dir: &Path,
    target: &Path,
    opts: &PlanOptions,
    hooks: &dyn BuildHooks,
) -> Result<Value, BuildError> {
    let (mod_dir, target) = (resolve(mod_dir), resolve(target));
    if !source_vfs::is_dir(&mod_dir) {
        return Err(message(format!(
            "Mod directory not found: {}",
            mod_dir.display()
        )));
    }
    let xse = xse_dir_name(&opts.game)?;
    let mut plan = Plan {
        target: target.clone(),
        xse,
        loose: opts.loose,
        preserve_xse_inis: opts.preserve_xse_inis,
        operations: Vec::new(),
        pending: Vec::new(),
        copies: Vec::new(),
        copy_index: HashMap::new(),
    };

    if opts.no_esp {
        if !source_vfs::is_dir(&mod_dir.join(xse)) {
            return Err(message(format!(
                "--no-esp expected {}",
                mod_dir.join(xse).display()
            )));
        }
        for root in std::iter::once(&xse)
            .chain(AUX_LOOSE_DIRS)
            .chain(XSE_LOOSE_DATA_DIRS)
        {
            plan.tree(&mod_dir.join(root), root, false)?;
        }
        for (relative, source) in always_loose_files(&mod_dir)? {
            plan.copy(&source, &relative)?;
        }
        if !opts.skip_papyrus_compile {
            plan.compile_papyrus(&mod_dir);
        }
        for (path, relative) in compiled_script_files(&mod_dir) {
            plan.copy(&path, &relative)?;
        }
    } else {
        let patches_only = is_patches_only(&mod_dir, opts.source.as_deref(), hooks)?;
        if patches_only {
            for (relative, source) in always_loose_files(&mod_dir)? {
                plan.copy(&source, &relative)?;
            }
        } else {
            let (authoring, plugin) = resolve_plugin_source(&mod_dir, opts.source.as_deref(), hooks)?;
            match authoring.filter(|_| !opts.skip_build) {
                Some(authoring) => {
                    plan.pending.push(json!({"action": "build_plugin", "source": text(&authoring), "output": text(&plugin)}));
                }
                None if !source_vfs::is_file(&plugin) => {
                    return Err(message(format!(
                        "{} not found. Build the mod first.",
                        plugin.display()
                    )));
                }
                None => {}
            }
            plan.copy(&plugin, file_name(&plugin))?;
            plan.strings(&plugin, !opts.loose)?;
            if !opts.esp_only {
                for xml in sorted_files(&mod_dir.join("Meshes"))
                    .into_iter()
                    .filter(|path| has_ext(path, "xml"))
                {
                    let generated = xml.with_extension("hkx");
                    plan.pending.push(json!({"action": "pack_behavior", "source": text(&xml), "output": text(&generated)}));
                    plan.copy(
                        &generated,
                        generated.strip_prefix(&mod_dir).unwrap_or(&generated),
                    )?;
                }
                if !opts.skip_papyrus_compile {
                    plan.compile_papyrus(&mod_dir);
                }
                if opts.loose {
                    for file in rglob_ordered(&mod_dir, iter_source_files(&mod_dir)) {
                        plan.copy(&file.abs_path, &join_rel(Path::new(""), &file.dest_rel))?;
                    }
                    plan.tree(&mod_dir.join("data").join("Textures"), "Textures", false)?;
                    for path in sorted_files(&mod_dir.join("Strings")) {
                        plan.copy(&path, &Path::new("Strings").join(file_name(&path)))?;
                    }
                    plan.operations
                        .push(json!({"action": "write_manifest", "destination": text(&mod_dir.join(".loose_manifest.json"))}));
                } else {
                    let stem = plugin
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    let archives = discover_mod_archives(&mod_dir, &stem, &["ba2", "bsa"])?;
                    if !opts.skip_pack && source_vfs::is_dir(&mod_dir.join("data")) {
                        plan.pending.push(json!({
                            "action": "pack_archives",
                            "source": text(&mod_dir.join("data")),
                            "output_directory": text(&mod_dir),
                            "ba2_target": opts.fo4_ba2_target,
                        }));
                    } else {
                        let names: HashSet<_> = archives
                            .iter()
                            .map(|path| file_name(path).as_os_str().to_os_string())
                            .collect();
                        for path in discover_mod_archives(&target, &stem, &["ba2", "bsa"])? {
                            if !names.contains(file_name(&path).as_os_str()) {
                                plan.operations
                                    .push(json!({"action": "remove", "destination": text(&path)}));
                            }
                        }
                    }
                    for archive in &archives {
                        plan.copy(archive, file_name(archive))?;
                    }
                    for (path, relative) in compiled_script_files(&mod_dir) {
                        if source_vfs::is_file(&target.join(&relative)) {
                            plan.copy(&path, &relative)?;
                        }
                    }
                    for root in ["Meshes", "MCM", "Terrain", xse]
                        .iter()
                        .chain(AUX_LOOSE_DIRS)
                    {
                        plan.tree(&mod_dir.join(root), root, *root == "Meshes")?;
                    }
                }
            }
        }
        let patches = match opts.patches.as_deref() {
            Some(names) if names.iter().any(|name| name == "all") => {
                hooks.list_patches(&mod_dir)?
            }
            Some(names) => names.to_vec(),
            None if patches_only => hooks.list_patches(&mod_dir)?,
            None => Vec::new(),
        };
        for patch in patches {
            let yaml_dir = hooks.patch_yaml_dir(&mod_dir, &patch);
            let path = mod_dir.join(hooks.patch_plugin_name(&mod_dir, &patch));
            if source_vfs::is_dir(&yaml_dir) {
                if !opts.skip_build {
                    plan.pending.push(json!({"action": "build_patch", "source": text(&yaml_dir), "output": text(&path)}));
                }
                if source_vfs::is_file(&path) || !opts.skip_build {
                    plan.copy(&path, file_name(&path))?;
                    plan.strings(&path, false)?;
                }
                // The patch's own archives (patches/<name>/data packs into "<plugin> - *.ba2").
                if !opts.esp_only && !opts.loose {
                    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                    let data = yaml_dir.parent().unwrap_or(&yaml_dir).join("data");
                    if !opts.skip_pack && source_vfs::is_dir(&data) {
                        plan.pending.push(json!({"action": "pack_archives", "source": text(&data), "output_directory": text(&mod_dir), "ba2_target": opts.fo4_ba2_target}));
                    }
                    for archive in discover_mod_archives(&mod_dir, &stem, &["ba2", "bsa"])? {
                        plan.copy(&archive, file_name(&archive))?;
                    }
                }
            }
        }
    }

    let Plan {
        mut operations,
        pending,
        copies,
        ..
    } = plan;
    operations.extend(copies);
    Ok(json!({
        "dry_run": true,
        "mod": mod_dir.file_name().unwrap_or_default().to_string_lossy(),
        "game": opts.game,
        "target": text(&target),
        "operations": operations,
        "file_inventory_complete": pending.is_empty(),
        "pending_build_steps": pending,
        "note": "No files written. Build steps are planned only; generated files and archive cleanup may change after building.",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use crate::hooks::FakeHooks;

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn destinations(plan: &Value, target: &Path) -> Vec<String> {
        let mut found: Vec<String> = plan["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|op| {
                Path::new(op["destination"].as_str().unwrap())
                    .strip_prefix(target)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        found.sort();
        found
    }

    fn runtime_mod(root: &Path) -> PathBuf {
        let mod_dir = root.join("mods/fusion-map-fo4");
        for (relative, bytes) in [
            ("F4SE/Plugins/FusionMap.dll", "dll"),
            ("Scripts/FusionMap.pex", "old interface"),
            ("Scripts/B21/Helper.PEX", "helper"),
            ("Scripts/Source/User/FusionMap.psc", "source"),
            ("Scripts/Source/User/Import.pex", "import only"),
            ("data/Scripts/FusionMap.pex", "current interface"),
            ("data/Scripts/B21/Launcher.pex", "launcher"),
            ("data/Scripts/Source/Import.pex", "import only"),
            ("data/Scripts/Readme.txt", "readme"),
        ] {
            write(&mod_dir.join(relative), bytes.as_bytes());
        }
        mod_dir
    }

    #[test]
    fn no_esp_plan_lists_only_runtime_scripts_and_reports_the_compile() {
        let root = tempfile::tempdir().unwrap();
        let mod_dir = runtime_mod(root.path());
        let target = root.path().join("MO2/fusion-map-fo4");
        let mut opts = PlanOptions::new("fo4");
        opts.no_esp = true;

        let plan = plan_deploy(&mod_dir, &target, &opts, &FakeHooks).unwrap();
        assert!(!target.exists());
        assert_eq!(plan["file_inventory_complete"], false);
        assert_eq!(plan["pending_build_steps"][0]["action"], "compile_papyrus");
        assert_eq!(plan["pending_build_steps"][0]["sources"], 1);

        opts.skip_papyrus_compile = true;
        let plan = plan_deploy(&mod_dir, &target, &opts, &FakeHooks).unwrap();
        assert_eq!(plan["file_inventory_complete"], true);
        assert_eq!(
            destinations(&plan, &resolve(&target)),
            [
                "F4SE/Plugins/FusionMap.dll",
                "Scripts/B21/Helper.PEX",
                "Scripts/B21/Launcher.pex",
                "Scripts/FusionMap.pex",
            ]
        );
    }

    #[test]
    fn packed_plan_refreshes_only_existing_owned_script_overrides() {
        let root = tempfile::tempdir().unwrap();
        let mod_dir = root.path().join("mods/B21_Test");
        let target = root.path().join("MO2/B21_Test");
        for (relative, bytes) in [
            ("B21_Test.esp", "plugin"),
            ("B21_Test - Main.ba2", "archive"),
            ("Scripts/B21/Controller.pex", "old staging"),
            ("data/Scripts/B21/Controller.pex", "new"),
            ("data/Scripts/B21/ArchiveOnly.pex", "archive only"),
        ] {
            write(&mod_dir.join(relative), bytes.as_bytes());
        }
        write(&target.join("Scripts/B21/Controller.pex"), b"stale");
        let mut opts = PlanOptions::new("fo4");
        opts.skip_build = true;
        opts.skip_pack = true;
        opts.skip_papyrus_compile = true;
        let scripts = |plan: &Value| -> Vec<String> {
            destinations(plan, &resolve(&target))
                .into_iter()
                .filter(|name| name.ends_with(".pex"))
                .collect()
        };

        let plan = plan_deploy(&mod_dir, &target, &opts, &FakeHooks).unwrap();
        assert_eq!(scripts(&plan), ["Scripts/B21/Controller.pex"]);
        assert_eq!(
            source_vfs::read(target.join("Scripts/B21/Controller.pex")).unwrap(),
            b"stale"
        );

        opts.esp_only = true;
        let plan = plan_deploy(&mod_dir, &target, &opts, &FakeHooks).unwrap();
        assert!(scripts(&plan).is_empty());
    }
}
