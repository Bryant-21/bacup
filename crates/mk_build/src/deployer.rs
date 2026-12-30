//! `deploy_mod`: build the plugin, pack behaviors, compile Papyrus, pack archives, copy into the target Data dir.

use std::fs;
use std::path::{Path, PathBuf};

use crate::archive_plan::discover_mod_archives;
use crate::deploy_steps::{Deployment, copy_into, io_err, sorted_files, verified, xse_dir_name};
use crate::error::BuildError;
use crate::fsutil::transfer_archive;
use crate::hooks::BuildHooks;
use crate::layout::{AUX_LOOSE_DIRS, XSE_LOOSE_DATA_DIRS, compiled_script_files};
use crate::packer::{PackOptions, pack_mod_with_progress, patch_data_dirs};
use crate::papyrus::{PapyrusOptions, compile_papyrus};
use crate::plugin_source::resolve_plugin_source;
use crate::progress::Emit;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DeployResult {
    pub plugin_deployed: String,
    pub archives_deployed: Vec<String>,
    pub strings_deployed: usize,
    pub loose_files_deployed: usize,
    pub patches_deployed: Vec<String>,
    pub preserved_xse_inis: Vec<String>,
}

pub struct DeployOptions<'a> {
    pub game: String,
    pub game_data_dir: PathBuf,
    pub plugin_base_name: Option<String>,
    pub deploy_data_dir: Option<PathBuf>,
    pub skip_build: bool,
    pub skip_pack: bool,
    pub esp_only: bool,
    pub no_esp: bool,
    pub preserve_xse_inis: bool,
    pub source: Option<PathBuf>,
    pub xbox: bool,
    pub ps: bool,
    pub skip_papyrus_compile: bool,
    pub skip_validation: bool,
    pub pc_max_res: u32,
    pub pc_effects_max_res: Option<u32>,
    pub xbox_max_res: u32,
    pub xbox_effects_max_res: Option<u32>,
    pub ps_max_res: u32,
    pub ps_effects_max_res: Option<u32>,
    /// `Some(["all"])` deploys every patch the mod has.
    pub patches: Option<Vec<String>>,
    pub project_root: Option<PathBuf>,
    pub resource_dir: Option<PathBuf>,
    pub archive_max_bytes: Option<u64>,
    pub expanded_archives: bool,
    pub archive_workers: usize,
    pub fo4_ba2_target: String,
    pub lz4: bool,
    pub faster_archives: Option<bool>,
    /// `"copy"` or `"move"`.
    pub archive_transfer_mode: String,
    pub pack_archives_to_deploy_target: bool,
    pub deploy_archives: bool,
    pub papyrus: PapyrusOptions<'a>,
}

impl Default for DeployOptions<'_> {
    fn default() -> Self {
        Self {
            game: "fo4".to_string(),
            game_data_dir: PathBuf::new(),
            plugin_base_name: None,
            deploy_data_dir: None,
            skip_build: false,
            skip_pack: false,
            esp_only: false,
            no_esp: false,
            preserve_xse_inis: false,
            source: None,
            xbox: false,
            ps: false,
            skip_papyrus_compile: false,
            skip_validation: false,
            pc_max_res: 0,
            pc_effects_max_res: None,
            xbox_max_res: 0,
            xbox_effects_max_res: None,
            ps_max_res: 0,
            ps_effects_max_res: None,
            patches: None,
            project_root: None,
            resource_dir: None,
            archive_max_bytes: None,
            expanded_archives: false,
            archive_workers: 0,
            fo4_ba2_target: "og".to_string(),
            lz4: false,
            faster_archives: None,
            archive_transfer_mode: "copy".to_string(),
            pack_archives_to_deploy_target: false,
            deploy_archives: true,
            papyrus: PapyrusOptions::default(),
        }
    }
}

fn message(text: impl Into<String>) -> BuildError {
    BuildError::Message(text.into())
}

fn has_extension(path: &Path, ext: &str) -> bool {
    path.extension().is_some_and(|found| found.eq_ignore_ascii_case(ext))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf()) == fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf())
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

pub fn deploy_mod(
    mod_name: &str,
    opts: &DeployOptions,
    hooks: &dyn BuildHooks,
    emit: Emit,
) -> Result<DeployResult, BuildError> {
    let project_root = opts.project_root.as_deref().ok_or_else(|| message("project_root is required"))?;
    if !matches!(opts.archive_transfer_mode.as_str(), "copy" | "move") {
        return Err(message("archive_transfer_mode must be 'copy' or 'move'"));
    }
    let target = opts.deploy_data_dir.clone().unwrap_or_else(|| opts.game_data_dir.clone());
    let mod_dir = project_root.join("mods").join(mod_name);
    if !source_vfs::is_dir(&mod_dir) {
        return Err(message(format!("Mod directory not found: {}", mod_dir.display())));
    }
    let mut state = Deployment {
        mod_dir: mod_dir.clone(),
        target: target.clone(),
        game: opts.game.clone(),
        preserve_xse_inis: opts.preserve_xse_inis,
        result: DeployResult::default(),
        emit,
    };

    if opts.no_esp {
        deploy_no_esp(mod_name, opts, &mut state)?;
        return Ok(state.result);
    }
    if is_patches_only(&mod_dir, opts.source.as_deref(), hooks)? {
        deploy_patches_only(mod_name, project_root, opts, &mut state, hooks)?;
        return Ok(state.result);
    }

    let (authoring_source, esp) = resolve_plugin_source(&mod_dir, opts.source.as_deref(), hooks)?;
    let esp_name = file_name(&esp);
    let archive_base = opts
        .plugin_base_name
        .clone()
        .unwrap_or_else(|| esp.file_stem().unwrap_or_default().to_string_lossy().into_owned());
    let data_dir = mod_dir.join("data");
    let meshes_dir = mod_dir.join("Meshes");

    match authoring_source.as_deref().filter(|_| !opts.skip_build) {
        Some(source) => {
            if !opts.skip_validation && source_vfs::is_dir(&source) {
                state.say("[1/5] Validating authoring dir...");
                let errors = hooks.validate_authoring(source)?;
                if !errors.is_empty() {
                    state.say(&format!("WARNING: Validation found {} error(s)", errors.len()));
                    for error in &errors {
                        state.say(&format!("VALIDATION_ERROR: {error}"));
                    }
                }
            }
            state.say("[1/5] Building .esp...");
            hooks.build_plugin_for(source, &esp, &opts.game, Some(&opts.game_data_dir))?;
        }
        None => state.say("[1/5] Skipping .esp build"),
    }
    if !source_vfs::is_file(&esp) {
        return Err(message(format!("{} not found. Build the mod first.", esp.display())));
    }

    if opts.esp_only {
        state.say("[2/5] Skipping behavior packing");
    } else if !source_vfs::is_dir(&meshes_dir) {
        state.say("[2/5] No Meshes/ directory — skipping behavior packing");
    } else {
        let xml_files: Vec<PathBuf> =
            sorted_files(&meshes_dir).into_iter().filter(|path| has_extension(path, "xml")).collect();
        if xml_files.is_empty() {
            state.say("[2/5] No behavior XMLs found — skipping");
        } else {
            state.say(&format!("[2/5] Packing {} behavior XML(s) → HKX...", xml_files.len()));
            let mut pack_failed = false;
            for xml in &xml_files {
                let relative = xml.strip_prefix(&meshes_dir).unwrap_or(xml);
                match hooks.pack_behavior_xml(xml, &xml.with_extension("hkx")) {
                    Ok(()) => state.say(&format!("  Packed {} OK", relative.display())),
                    Err(err) => {
                        state.say(&format!("  FAILED {}: {err}", relative.display()));
                        pack_failed = true;
                    }
                }
            }
            if pack_failed {
                return Err(message(
                    "One or more behavior XMLs failed to pack. Fix the errors, then re-run deploy.",
                ));
            }
        }
    }

    if opts.esp_only || opts.skip_papyrus_compile {
        state.say("[3/5] Skipping Papyrus compile");
    } else {
        state.say("[3/5] Compiling Papyrus scripts...");
        let compiled =
            compile_papyrus(&mod_dir, &opts.game, &opts.game_data_dir, &opts.papyrus, &mut *state.emit)?;
        if compiled == 0 {
            state.say("[3/5] No .psc files found — skipping");
        }
    }

    let mut packed_in_target = false;
    if opts.esp_only || opts.skip_pack {
        state.say("[4/5] Skipping BA2 packing");
    } else if !source_vfs::is_dir(&data_dir) && patch_data_dirs(&mod_dir, hooks)?.is_empty() {
        state.say("[4/5] No data/ directory — skipping BA2 packing");
    } else {
        state.say("[4/5] Packing BA2 archives...");
        let mut output_dir = None;
        if opts.pack_archives_to_deploy_target {
            fs::create_dir_all(&target).map_err(io_err(&target))?;
            for existing in discover_mod_archives(&target, &archive_base, &["ba2", "bsa"])? {
                fs::remove_file(&existing).map_err(io_err(&existing))?;
                state.say(&format!("  Removed existing archive: {}", file_name(&existing)));
            }
            output_dir = Some(target.clone());
        }
        let mut pack = pack_options(mod_name, project_root, opts, &target);
        pack.archive_output_dir = output_dir.clone();
        pack.plugin_base_name = Some(archive_base.clone());
        pack_mod_with_progress(&pack, hooks, &mut |line| state.say(&format!("  {line}")))?;
        packed_in_target = output_dir.is_some();
    }

    state.say(&format!("[5/5] Deploying to {}...", target.display()));
    fs::create_dir_all(&target).map_err(io_err(&target))?;
    verified(&esp, &target.join(&esp_name))?;
    state.result.plugin_deployed = esp_name.clone();
    state.say(&format!("  Copied: {esp_name}"));
    // Archive deploys keep strings in the BA2 (packed here or earlier, e.g. a regen's skip_pack); loose copies would shadow it.
    state.deploy_strings(&esp, true)?;
    state.deploy_precombine(&esp, &data_dir)?;
    state.deploy_always_loose()?;

    if !opts.esp_only {
        deploy_archives(opts, &mut state, &archive_base, packed_in_target)?;

        // Older loose script hotfixes take precedence over the newly deployed archive.
        for (source, relative) in compiled_script_files(&mod_dir) {
            let destination = target.join(&relative);
            if source_vfs::is_file(&destination) {
                verified(&source, &destination)?;
                state.result.loose_files_deployed += 1;
                state.say(&format!("  Refreshed loose script override: {}", relative.display()));
            }
        }

        if source_vfs::is_dir(&meshes_dir) {
            state.deploy_loose_dir_quiet("Meshes", |path| has_extension(path, "xml"))?;
            if state.result.loose_files_deployed > 0 {
                let total = state.result.loose_files_deployed;
                state.say(&format!("  Deployed {total} loose file(s) from Meshes/"));
            }
        }
        let mcm_copied = state.deploy_loose_dir_quiet("MCM", |_| false)?;
        if mcm_copied > 0 {
            state.say(&format!("  Deployed {mcm_copied} file(s) from MCM/"));
        }
        let terrain_copied = state.deploy_loose_dir("Terrain")?;
        if terrain_copied > 0 {
            state.say(&format!("  Deployed {terrain_copied} file(s) from Terrain/"));
        }
        let xse_copied = state.deploy_xse_tree(false)?;
        if xse_copied > 0 {
            state.say(&format!("  Deployed {xse_copied} file(s) from {}/", xse_dir_name(&opts.game)?));
        }
        for aux in AUX_LOOSE_DIRS {
            let copied = state.deploy_loose_dir(aux)?;
            if copied > 0 {
                state.say(&format!("  Deployed {copied} file(s) from {aux}/"));
            }
        }
    }

    if opts.lz4 && opts.game == "fo4" && !opts.esp_only {
        for config in enable_starfield_archives(&target)? {
            state.say(&format!("  Enabled [Archives] bStarfieldArchives in {}", config.display()));
        }
    }

    deploy_patches(opts, &mut state, hooks)?;
    state.say("=== Deploy complete ===");
    Ok(state.result)
}

// FusionFramework holds the v3/LZ4 reader; without it AE misreads the v3 header and crashes building the archive index.
// MO2's overwrite copy outranks every mod folder, so it is switched on too when it exists.
fn enable_starfield_archives(target: &Path) -> Result<Vec<PathBuf>, BuildError> {
    const CONFIG: &str = "F4SE/Plugins/FusionFramework.toml";
    let config = target.join(CONFIG);
    let mut configs = vec![config.clone()];
    let mods = target.parent().filter(|mods| mods.file_name().is_some_and(|name| name.eq_ignore_ascii_case("mods")));
    if let Some(overwrite) = mods.and_then(Path::parent).map(|root| root.join("overwrite").join(CONFIG)) {
        if source_vfs::is_file(&overwrite) {
            configs.push(overwrite);
        }
    }
    for path in &configs {
        let text = if source_vfs::exists(path) {
            String::from_utf8(source_vfs::read(path).map_err(io_err(path))?)
                .map_err(|e| message(format!("{}: {e}", path.display())))?
        } else {
            fs::create_dir_all(path.parent().unwrap_or(target)).map_err(io_err(target))?;
            String::new()
        };
        let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| message(format!("{}: {e}", path.display())))?;
        let archives = doc.entry("Archives").or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
        let table = archives.as_table_mut().ok_or_else(|| message(format!("{}: [Archives] is not a table", path.display())))?;
        match table.get_mut("bStarfieldArchives").and_then(toml_edit::Item::as_value_mut) {
            Some(existing) => {
                let decor = existing.decor().clone();
                *existing = true.into();
                *existing.decor_mut() = decor;
            }
            None => {
                table.insert("bStarfieldArchives", toml_edit::value(true));
            }
        }
        fs::write(path, doc.to_string()).map_err(io_err(path))?;
    }
    Ok(configs)
}

fn deploy_archives(
    opts: &DeployOptions,
    state: &mut Deployment,
    archive_base: &str,
    packed_in_target: bool,
) -> Result<(), BuildError> {
    let (mod_dir, target) = (state.mod_dir.clone(), state.target.clone());
    if packed_in_target {
        let packed = discover_mod_archives(&target, archive_base, &["ba2", "bsa"])?;
        state.result.archives_deployed.extend(packed.iter().map(|path| file_name(path)));
        for archive in &packed {
            state.say(&format!("  Packed directly: {}", file_name(archive)));
        }
        if !same_dir(&mod_dir, &target) {
            for local in discover_mod_archives(&mod_dir, archive_base, &["ba2", "bsa"])? {
                fs::remove_file(&local).map_err(io_err(&local))?;
                state.say(&format!("  Removed local archive: {}", file_name(&local)));
            }
        }
    } else if opts.deploy_archives {
        let current = discover_mod_archives(&mod_dir, archive_base, &["ba2", "bsa"])?;
        let current_names: Vec<String> = current.iter().map(|path| file_name(path)).collect();
        for stale in discover_mod_archives(&target, archive_base, &["ba2", "bsa"])? {
            if current_names.contains(&file_name(&stale)) {
                continue;
            }
            fs::remove_file(&stale).map_err(io_err(&stale))?;
            state.say(&format!("  Removed stale archive: {}", file_name(&stale)));
        }
        let verb = if opts.archive_transfer_mode == "move" { "Moved" } else { "Copied" };
        for archive in &current {
            let name = file_name(archive);
            transfer_archive(archive, &target.join(&name), &opts.archive_transfer_mode)
                .map_err(io_err(archive))?;
            state.result.archives_deployed.push(name.clone());
            state.say(&format!("  {verb}: {name}"));
        }
    } else {
        state.say("  Skipping BA2 deploy; archives already in deploy target");
    }
    Ok(())
}

fn pack_options<'a>(mod_name: &str, project_root: &Path, opts: &DeployOptions, target: &Path) -> PackOptions<'a> {
    let mut pack = PackOptions::new(mod_name);
    pack.xbox = opts.xbox;
    pack.ps = opts.ps;
    pack.pc_max_res = opts.pc_max_res;
    pack.pc_effects_max_res = opts.pc_effects_max_res;
    pack.xbox_max_res = opts.xbox_max_res;
    pack.xbox_effects_max_res = opts.xbox_effects_max_res;
    pack.ps_max_res = opts.ps_max_res;
    pack.ps_effects_max_res = opts.ps_effects_max_res;
    pack.game = opts.game.clone();
    pack.game_dir = target.parent().unwrap_or(Path::new("")).to_string_lossy().into_owned();
    pack.project_root = Some(project_root.to_path_buf());
    pack.resource_dir = opts.resource_dir.clone();
    pack.archive_max_bytes = opts.archive_max_bytes;
    pack.expanded_archives = opts.expanded_archives;
    pack.archive_workers = opts.archive_workers;
    pack.fo4_ba2_target = opts.fo4_ba2_target.clone();
    pack.lz4 = opts.lz4;
    pack.faster_archives = opts.faster_archives;
    pack
}

/// A mod of patch plugins only (`patches/<name>/yaml/`), with no main plugin: no `yaml/`, no plugin named for the
/// folder and no `source`. The patches' built plugins sit in the mod folder, so a main-plugin search would take one.
pub fn is_patches_only(mod_dir: &Path, source: Option<&Path>, hooks: &dyn BuildHooks) -> Result<bool, BuildError> {
    if source.is_some() || source_vfs::is_dir(&mod_dir.join("yaml")) {
        return Ok(false);
    }
    let folder = file_name(mod_dir);
    if ["esp", "esm", "esl"].iter().any(|ext| source_vfs::is_file(&mod_dir.join(format!("{folder}.{ext}")))) {
        return Ok(false);
    }
    Ok(!hooks.list_patches(mod_dir)?.is_empty())
}

/// Deploys a patches-only mod: each patch plugin with its own archives, and the mod's always-loose files.
fn deploy_patches_only(
    mod_name: &str,
    project_root: &Path,
    opts: &DeployOptions,
    state: &mut Deployment,
    hooks: &dyn BuildHooks,
) -> Result<(), BuildError> {
    let target = state.target.clone();
    if !opts.esp_only && !opts.skip_pack && !patch_data_dirs(&state.mod_dir, hooks)?.is_empty() {
        state.say("Packing the patches' BA2 archives...");
        let pack = pack_options(mod_name, project_root, opts, &target);
        pack_mod_with_progress(&pack, hooks, &mut |line| state.say(&format!("  {line}")))?;
    }
    fs::create_dir_all(&target).map_err(io_err(&target))?;
    state.deploy_always_loose()?;
    let every = vec!["all".to_string()];
    deploy_patch_list(opts, opts.patches.as_ref().unwrap_or(&every), state, hooks)?;
    state.say("=== Deploy complete ===");
    Ok(())
}

fn deploy_patches(opts: &DeployOptions, state: &mut Deployment, hooks: &dyn BuildHooks) -> Result<(), BuildError> {
    match &opts.patches {
        Some(patches) => deploy_patch_list(opts, patches, state, hooks),
        None => Ok(()),
    }
}

fn deploy_patch_list(
    opts: &DeployOptions,
    patches: &[String],
    state: &mut Deployment,
    hooks: &dyn BuildHooks,
) -> Result<(), BuildError> {
    let mod_dir = state.mod_dir.clone();
    let names = if patches.iter().any(|name| name == "all") { hooks.list_patches(&mod_dir)? } else { patches.to_vec() };
    if names.is_empty() {
        return Ok(());
    }
    state.say(&format!("[5] Building & deploying {} patch(es)...", names.len()));
    for name in names {
        let patch_yaml = hooks.patch_yaml_dir(&mod_dir, &name);
        let plugin_file = hooks.patch_plugin_name(&mod_dir, &name);
        let patch_esp = mod_dir.join(&plugin_file);
        if !source_vfs::is_dir(&patch_yaml) {
            state.say(&format!("  WARNING: No yaml/ for patch {name} — skipping"));
            continue;
        }
        if !opts.skip_build {
            state.say(&format!("  Building: {plugin_file}"));
            hooks.build_plugin_for(&patch_yaml, &patch_esp, &opts.game, Some(&opts.game_data_dir))?;
        }
        if !source_vfs::is_file(&patch_esp) {
            state.say(&format!("  WARNING: {} not found — skipping deploy", patch_esp.display()));
            continue;
        }
        copy_into(&patch_esp, &state.target.join(&plugin_file))?;
        state.deploy_strings(&patch_esp, false)?;
        state.result.patches_deployed.push(plugin_file.clone());
        state.say(&format!("  Deployed: {plugin_file}"));
        if !opts.esp_only {
            let stem = Path::new(&plugin_file).file_stem().unwrap_or_default().to_string_lossy().into_owned();
            // Archives packed straight into the target are already there; only local ones are moved over.
            if !discover_mod_archives(&mod_dir, &stem, &["ba2", "bsa"])?.is_empty() {
                deploy_archives(opts, state, &stem, false)?;
            }
        }
    }
    Ok(())
}

fn deploy_no_esp(mod_name: &str, opts: &DeployOptions, state: &mut Deployment) -> Result<(), BuildError> {
    let ext_dir = xse_dir_name(&opts.game)?;
    state.say(&format!("Deploying {ext_dir}-only mod {mod_name} to {}...", state.target.display()));
    let mod_dir = state.mod_dir.clone();
    if !opts.skip_papyrus_compile {
        compile_papyrus(&mod_dir, &opts.game, &opts.game_data_dir, &opts.papyrus, &mut *state.emit)?;
    }
    let mut copied = state.deploy_xse_tree(true)?;
    for aux in AUX_LOOSE_DIRS {
        copied += state.deploy_loose_dir(aux)?;
    }
    for tree in XSE_LOOSE_DATA_DIRS {
        copied += state.deploy_loose_dir(tree)?;
    }
    state.deploy_always_loose()?;
    for (source, relative) in compiled_script_files(&mod_dir) {
        copy_into(&source, &state.target.join(&relative))?;
        state.result.loose_files_deployed += 1;
        copied += 1;
        state.say(&format!("  Copied: {}", relative.display()));
    }
    if copied == 0 && state.result.preserved_xse_inis.is_empty() {
        state.say(&format!("  WARNING: No files found under mods/{mod_name}/{ext_dir}/"));
    }
    state.say(&format!("=== Deploy complete === ({copied} file(s))"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::FakeHooks;

    fn run(opts: &DeployOptions, name: &str) -> Result<DeployResult, BuildError> {
        deploy_mod(name, opts, &FakeHooks, &mut |_: &str| {})
    }

    #[test]
    fn lz4_deploy_enables_starfield_archives_in_target_and_mo2_overwrite() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("mods/Example");
        let overwrite = tmp.path().join("overwrite/F4SE/Plugins/FusionFramework.toml");
        fs::create_dir_all(overwrite.parent().unwrap()).unwrap();
        fs::write(&overwrite, "# note\n[Archives]\nbStarfieldArchives = false # keep\n").unwrap();
        let configs = enable_starfield_archives(&target).unwrap();
        assert_eq!(configs.len(), 2);
        let created = fs::read_to_string(target.join("F4SE/Plugins/FusionFramework.toml")).unwrap();
        assert_eq!(created, "[Archives]\nbStarfieldArchives = true\n");
        assert_eq!(fs::read_to_string(&overwrite).unwrap(), "# note\n[Archives]\nbStarfieldArchives = true # keep\n");
        let game_data = tmp.path().join("Data");
        assert_eq!(enable_starfield_archives(&game_data).unwrap().len(), 1);
    }

    #[derive(Default)]
    struct Recorder(std::cell::RefCell<Vec<(String, Option<PathBuf>)>>);

    impl BuildHooks for Recorder {
        fn validate_authoring(&self, _: &Path) -> Result<Vec<String>, BuildError> {
            Ok(Vec::new())
        }
        fn build_plugin(&self, _: &Path, _: &Path) -> Result<(), BuildError> {
            panic!("deploy must call build_plugin_for");
        }
        fn build_plugin_for(&self, _: &Path, output: &Path, game: &str, data: Option<&Path>) -> Result<(), BuildError> {
            self.0.borrow_mut().push((game.to_string(), data.map(Path::to_path_buf)));
            fs::write(output, b"esp").unwrap();
            Ok(())
        }
        fn pack_behavior_xml(&self, _: &Path, _: &Path) -> Result<(), BuildError> {
            Ok(())
        }
        fn resize_textures(&self, _: &Path, _: &Path, _: u32, _: &[&str]) -> Result<(), BuildError> {
            Ok(())
        }
        fn list_patches(&self, mod_dir: &Path) -> Result<Vec<String>, BuildError> {
            let entries = fs::read_dir(mod_dir.join("patches")).into_iter().flatten().flatten();
            Ok(entries.map(|entry| entry.file_name().to_string_lossy().into_owned()).collect())
        }
        fn patch_yaml_dir(&self, mod_dir: &Path, patch: &str) -> PathBuf {
            mod_dir.join("patches").join(patch).join("yaml")
        }
        fn patch_plugin_name(&self, _: &Path, patch: &str) -> String {
            format!("{patch}.esp")
        }
        fn plugin_ext(&self, _: &Path, _: Option<&str>) -> String {
            "esp".to_string()
        }
    }

    #[test]
    fn build_receives_the_game_and_its_data_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("mods").join("M");
        fs::create_dir_all(mod_dir.join("yaml")).unwrap();
        fs::write(mod_dir.join("yaml").join("plugin.yaml"), "plugin: M.esp\n").unwrap();
        let data = tmp.path().join("Data");
        let opts = DeployOptions {
            game: "fo4".into(),
            game_data_dir: data.clone(),
            project_root: Some(tmp.path().to_path_buf()),
            esp_only: true,
            skip_validation: true,
            skip_pack: true,
            skip_papyrus_compile: true,
            ..DeployOptions::default()
        };
        let hooks = Recorder::default();
        deploy_mod("M", &opts, &hooks, &mut |_: &str| {}).unwrap();
        assert_eq!(*hooks.0.borrow(), [("fo4".to_string(), Some(data))]);
    }

    #[test]
    fn archive_deploy_never_copies_strings_loose_and_drops_stale_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("mods").join("M");
        fs::create_dir_all(mod_dir.join("Strings")).unwrap();
        fs::write(mod_dir.join("M.esp"), b"esp").unwrap();
        fs::write(mod_dir.join("Strings").join("M_en.strings"), b"s").unwrap();
        let data = tmp.path().join("Data");
        fs::create_dir_all(data.join("Strings")).unwrap();
        fs::write(data.join("Strings").join("M_en.strings"), b"stale").unwrap();
        let opts = DeployOptions {
            game_data_dir: data.clone(),
            project_root: Some(tmp.path().to_path_buf()),
            esp_only: true,
            skip_build: true,
            ..DeployOptions::default()
        };
        let result = run(&opts, "M").unwrap();
        assert_eq!(result.plugin_deployed, "M.esp");
        assert_eq!(result.strings_deployed, 0);
        assert!(!data.join("Strings").join("M_en.strings").exists());
    }

    #[test]
    fn patches_only_mod_deploys_each_patch_with_its_own_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let patch = tmp.path().join("mods/M/patches/M_A");
        fs::create_dir_all(patch.join("yaml")).unwrap();
        fs::create_dir_all(patch.join("data/Meshes")).unwrap();
        fs::write(patch.join("data/Meshes/a.nif"), b"nif").unwrap();
        let data = tmp.path().join("Data");
        let opts = DeployOptions {
            game: "fo4".into(),
            game_data_dir: data.clone(),
            project_root: Some(tmp.path().to_path_buf()),
            skip_papyrus_compile: true,
            ..DeployOptions::default()
        };
        let result = deploy_mod("M", &opts, &Recorder::default(), &mut |_: &str| {}).unwrap();
        assert_eq!(result.patches_deployed, ["M_A.esp"]);
        assert_eq!(result.archives_deployed, ["M_A - Main.ba2"]);
        assert!(data.join("M_A.esp").is_file() && data.join("M_A - Main.ba2").is_file());
        assert!(!data.join("M - Main.ba2").exists());
        assert_eq!(fs::read(data.join("M_A - Main.ba2")).unwrap()[4], 1, "OG 1.10.163 reads only v1 BA2s");
    }

    #[test]
    fn patches_only_mod_with_built_plugins_releases_one_zip_per_patch() {
        use crate::native_release::{ReleaseOptions, StageOptions, release};
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("mods/M");
        for patch in ["M_A", "M_B"] {
            fs::create_dir_all(mod_dir.join("patches").join(patch).join("yaml")).unwrap();
            fs::write(mod_dir.join(format!("{patch}.esp")), b"built before").unwrap();
        }
        fs::write(mod_dir.join(".version"), "1.0.0\n").unwrap();
        let data = tmp.path().join("Game/Data");
        let options = ReleaseOptions {
            stage: StageOptions { project_root: tmp.path(), mod_name: "M", game: "fo4", game_data_dir: &data },
            version: Some("1.1.0".into()),
            commit: false,
            per_patch: true,
        };
        let mut zips = release(&options, &Recorder::default(), &mut |_: &str| {}).unwrap();
        zips.sort();
        assert_eq!(zips, ["M_A-1.1.0.zip", "M_B-1.1.0.zip"].map(|zip| mod_dir.join("release").join(zip)));
    }
}
