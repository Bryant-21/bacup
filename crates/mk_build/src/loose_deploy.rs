use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::archive_plan::precombine_sidecar_names;
use crate::deploy_steps::is_xse_settings_file;
use crate::error::BuildError;
use crate::fsutil::copy2_fast;
use crate::hooks::BuildHooks;
use crate::layout::{always_loose_files, lexical_normalize, xse_plugin_dir_for};
use crate::loose_manifest::{
    LooseCopyJob, MANIFEST_NAME, collect_claimed_dirs, copy_loose_jobs, copy_tree_to_game, has_files,
    iter_source_files, manifest_entry, now_isoformat, resolve_copy_workers, validate_unique_copy_destinations,
    write_manifest,
};
use crate::papyrus::{PapyrusOptions, compile_papyrus};
use crate::plugin_source::resolve_plugin_source;
use crate::progress::Emit;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct LooseDeployResult {
    pub plugin: String,
    pub files_deployed: usize,
    pub claimed_dirs: Vec<String>,
    pub preserved_xse_inis: Vec<String>,
}

pub struct LooseDeployOptions<'a> {
    pub game: &'a str,
    pub game_data_dir: &'a Path,
    pub deploy_data_dir: Option<&'a Path>,
    pub project_root: &'a Path,
    pub skip_build: bool,
    pub skip_validation: bool,
    pub skip_papyrus_compile: bool,
    /// The mod has no plugin and ships only its loose files.
    pub no_plugin: bool,
    pub preserve_xse_inis: bool,
    pub source: Option<&'a Path>,
    pub pc_max_res: u32,
    /// `None` follows `pc_max_res`.
    pub pc_effects_max_res: Option<u32>,
    pub workers: usize,
    pub papyrus: PapyrusOptions<'a>,
}

impl<'a> LooseDeployOptions<'a> {
    pub fn new(game: &'a str, game_data_dir: &'a Path, project_root: &'a Path) -> Self {
        Self {
            game,
            game_data_dir,
            deploy_data_dir: None,
            project_root,
            skip_build: false,
            skip_validation: false,
            skip_papyrus_compile: false,
            no_plugin: false,
            preserve_xse_inis: false,
            source: None,
            pc_max_res: 0,
            pc_effects_max_res: None,
            workers: 0,
            papyrus: PapyrusOptions::default(),
        }
    }
}

fn io_err(path: &Path) -> impl Fn(std::io::Error) -> BuildError + '_ {
    move |source| BuildError::Io { path: path.to_path_buf(), source }
}

fn posix(path: &Path) -> String {
    path.components().map(|c| if matches!(c, std::path::Component::RootDir) { "".into() } else { c.as_os_str().to_string_lossy() }).collect::<Vec<_>>().join("/")
}

fn relative_to_mod(path: &Path, mod_dir: &Path) -> Result<String, BuildError> {
    let root = lexical_normalize(mod_dir);
    let path = lexical_normalize(path);
    path.strip_prefix(&root).map(posix).map_err(|_| {
        BuildError::Message(format!("'{}' is not in the subpath of '{}'", path.display(), root.display()))
    })
}

fn find_effects_dir(texture_root: &Path) -> Option<PathBuf> {
    fs::read_dir(texture_root)
        .ok()?
        .filter_map(Result::ok)
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case("effects") && source_vfs::is_dir(&e.path()))
        .map(|e| e.path())
}

fn copy_tree(src: &Path, dst: &Path) -> Result<(), BuildError> {
    for entry in WalkDir::new(src).sort_by_file_name().into_iter().filter_map(Result::ok) {
        let target = dst.join(entry.path().strip_prefix(src).unwrap_or(entry.path()));
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target).map_err(io_err(&target))?;
        } else if entry.file_type().is_file() {
            copy2_fast(entry.path(), &target).map_err(io_err(&target))?;
        }
    }
    Ok(())
}

/// Stages `data/Textures` under `stage_root/Textures`, resized to the PC limits (Effects gets its own cap).
fn prepare_texture_root(
    hooks: &dyn BuildHooks,
    texture_src: &Path,
    stage_root: &Path,
    max_res: u32,
    effects_max_res: u32,
) -> Result<(), BuildError> {
    let staged = stage_root.join("Textures");
    copy_tree(texture_src, &staged)?;
    if max_res > 0 {
        hooks.resize_textures(texture_src, &staged, max_res, &["Effects", "effects"])?;
    }
    if effects_max_res > 0
        && let (Some(src), Some(dst)) = (find_effects_dir(texture_src), find_effects_dir(&staged))
    {
        hooks.resize_textures(&src, &dst, effects_max_res, &[])?;
    }
    Ok(())
}

fn deploy_textures(
    hooks: &dyn BuildHooks,
    mod_dir: &Path,
    target_data_dir: &Path,
    opts: &LooseDeployOptions,
    emit: Emit,
) -> Result<Vec<Value>, BuildError> {
    let texture_src = mod_dir.join("data").join("Textures");
    if !source_vfs::is_dir(&texture_src) || !has_files(&texture_src) {
        return Ok(Vec::new());
    }
    let effects = opts.pc_effects_max_res.unwrap_or(opts.pc_max_res);
    let dest = target_data_dir.join("Textures");
    if opts.pc_max_res == 0 && effects == 0 {
        return copy_tree_to_game(&texture_src, &dest, "data", "Textures", opts.workers);
    }
    emit(&format!(
        "  Resizing loose textures for PC deploy (max {}px, effects {}px)...",
        opts.pc_max_res, effects
    ));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let stage = std::env::temp_dir().join(format!("modkit_loose_{}_{nanos}", std::process::id()));
    let staged_data = stage.join("data");
    let outcome = prepare_texture_root(hooks, &texture_src, &staged_data, opts.pc_max_res, effects)
        .and_then(|()| copy_tree_to_game(&staged_data.join("Textures"), &dest, "data", "Textures", opts.workers));
    let _ = fs::remove_dir_all(&stage);
    outcome
}

fn pack_behavior_xmls(hooks: &dyn BuildHooks, mod_dir: &Path, emit: Emit) -> Result<(), BuildError> {
    let meshes_dir = mod_dir.join("Meshes");
    if !source_vfs::is_dir(&meshes_dir) {
        return Ok(());
    }
    let xml_files: Vec<PathBuf> = WalkDir::new(&meshes_dir)
        .sort_by_file_name()
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("xml")))
        .map(|e| e.into_path())
        .collect();
    if xml_files.is_empty() {
        return Ok(());
    }
    emit(&format!("[2/4] Packing {} behavior XML(s) -> HKX...", xml_files.len()));
    let mut failed = false;
    for xml in &xml_files {
        let relpath = xml.strip_prefix(&meshes_dir).unwrap_or(xml).display().to_string();
        match hooks.pack_behavior_xml(xml, &xml.with_extension("hkx")) {
            Ok(()) => emit(&format!("  Packed {relpath} OK")),
            Err(err) => {
                emit(&format!("  FAILED {relpath}: {err}"));
                failed = true;
            }
        }
    }
    if failed {
        return Err(BuildError::Message(
            "One or more behavior XMLs failed to pack. Fix the errors, then re-run deploy.".to_string(),
        ));
    }
    Ok(())
}

fn build_loose_plugin(
    mod_dir: &Path,
    opts: &LooseDeployOptions,
    hooks: &dyn BuildHooks,
    emit: Emit,
) -> Result<PathBuf, BuildError> {
    let (authoring_source, esp) = resolve_plugin_source(mod_dir, opts.source, hooks)?;

    match (opts.skip_build, &authoring_source) {
        (false, Some(authoring)) => {
            if !opts.skip_validation && source_vfs::is_dir(&authoring) {
                emit("[1/4] Validating authoring dir...");
                let errors = hooks.validate_authoring(authoring)?;
                if !errors.is_empty() {
                    emit(&format!("WARNING: Validation found {} error(s)", errors.len()));
                    for error in &errors {
                        emit(&format!("VALIDATION_ERROR: {error}"));
                    }
                }
            }
            emit("[1/4] Building .esp...");
            hooks.build_plugin_for(authoring, &esp, opts.game, Some(opts.game_data_dir))?;
        }
        _ => emit("[1/4] Skipping .esp build"),
    }
    if !source_vfs::is_file(&esp) {
        return Err(BuildError::Message(format!("{} not found. Build the mod first.", esp.display())));
    }
    Ok(esp)
}

/// Builds the plugin and copies all mod assets to Data as loose files, writing `<mod>/.loose_manifest.json`.
pub fn deploy_loose_assets(
    mod_name: &str,
    opts: &LooseDeployOptions,
    hooks: &dyn BuildHooks,
    emit: Emit,
) -> Result<LooseDeployResult, BuildError> {
    let mod_dir = opts.project_root.join("mods").join(mod_name);
    if !source_vfs::is_dir(&mod_dir) {
        return Err(BuildError::Message(format!("Mod directory not found: {}", mod_dir.display())));
    }
    let target_data_dir = opts.deploy_data_dir.unwrap_or(opts.game_data_dir);
    let mut result = LooseDeployResult::default();

    let esp = if opts.no_plugin {
        emit("[1/4] No plugin in this mod");
        None
    } else {
        Some(build_loose_plugin(&mod_dir, opts, hooks, emit)?)
    };

    pack_behavior_xmls(hooks, &mod_dir, emit)?;

    if opts.skip_papyrus_compile {
        emit("[3/4] Skipping Papyrus compile");
    } else {
        emit("[3/4] Compiling Papyrus scripts...");
        if compile_papyrus(&mod_dir, opts.game, opts.game_data_dir, &opts.papyrus, emit)? == 0 {
            emit("  (no .psc sources)");
        }
    }

    emit(&format!("[4/4] Copying loose assets -> {}", target_data_dir.display()));
    fs::create_dir_all(target_data_dir).map_err(io_err(target_data_dir))?;
    let mut deployed: Vec<Value> = Vec::new();

    let mut copy_jobs: Vec<LooseCopyJob> = Vec::new();
    let strings_dir = mod_dir.join("Strings");
    if source_vfs::is_dir(&strings_dir) {
        for entry in WalkDir::new(&strings_dir).sort_by_file_name().into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            copy_jobs.push(LooseCopyJob {
                source: entry.path().to_path_buf(),
                dest: target_data_dir.join("Strings").join(&name),
                rel: format!("Strings/{name}"),
                src_root: "Strings".to_string(),
                src_rel: name,
            });
        }
    }
    for file in iter_source_files(&mod_dir) {
        copy_jobs.push(LooseCopyJob {
            dest: target_data_dir.join(&file.dest_rel),
            source: file.abs_path,
            rel: file.dest_rel,
            src_root: file.src_root.to_string(),
            src_rel: file.src_rel,
        });
    }
    let queued: HashSet<String> = copy_jobs.iter().map(|job| job.rel.to_lowercase()).collect();
    for (relative, source) in always_loose_files(&mod_dir)? {
        let rel = posix(&relative);
        if !queued.contains(&rel.to_lowercase()) && source_vfs::is_file(&source) {
            copy_jobs.push(LooseCopyJob {
                dest: target_data_dir.join(&relative),
                src_rel: relative_to_mod(&source, &mod_dir)?,
                source,
                rel,
                src_root: String::new(),
            });
        }
    }
    validate_unique_copy_destinations(&copy_jobs)?;
    if opts.preserve_xse_inis {
        let xse_dir = xse_plugin_dir_for(opts.game).unwrap_or_default().to_lowercase();
        let mut retained = Vec::with_capacity(copy_jobs.len());
        for job in copy_jobs {
            let in_xse_dir = job.rel.split('/').next().is_some_and(|top| top.to_lowercase() == xse_dir);
            if in_xse_dir && is_xse_settings_file(&job.source) && source_vfs::is_file(&job.dest) {
                emit(&format!("  Preserved existing INI: {}", job.rel));
                result.preserved_xse_inis.push(job.rel);
            } else {
                retained.push(job);
            }
        }
        copy_jobs = retained;
    }

    if let Some(esp) = &esp {
        let esp_name = esp.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let dest_esp = target_data_dir.join(&esp_name);
        copy2_fast(esp, &dest_esp).map_err(io_err(&dest_esp))?;
        deployed.push(manifest_entry(&esp_name, "", &relative_to_mod(esp, &mod_dir)?, &dest_esp)?);
        result.plugin = esp_name.clone();
        emit(&format!("  Copied plugin: {esp_name}"));

        for sidecar_name in precombine_sidecar_names(&esp_name) {
            let beside = mod_dir.join(&sidecar_name);
            let (source, src_rel) = if source_vfs::is_file(&beside) {
                (beside, sidecar_name.clone())
            } else {
                (mod_dir.join("data").join(&sidecar_name), format!("data/{sidecar_name}"))
            };
            if !source_vfs::is_file(&source) {
                continue;
            }
            let sidecar_dest = target_data_dir.join(&sidecar_name);
            copy2_fast(&source, &sidecar_dest).map_err(io_err(&sidecar_dest))?;
            deployed.push(manifest_entry(&sidecar_name, "", &src_rel, &sidecar_dest)?);
            emit(&format!("  Copied: {sidecar_name}"));
        }
    }

    if !copy_jobs.is_empty() {
        let worker_count = resolve_copy_workers(opts.workers, copy_jobs.len());
        emit(&format!("  Copying {} loose file(s) with {worker_count} worker(s)...", copy_jobs.len()));
        deployed.extend(copy_loose_jobs(&copy_jobs, opts.workers)?);
    }

    deployed.extend(deploy_textures(hooks, &mod_dir, target_data_dir, opts, emit)?);

    result.files_deployed = deployed.len();
    let rels: Vec<String> = deployed.iter().filter_map(|d| d["rel"].as_str().map(str::to_string)).collect();
    result.claimed_dirs = collect_claimed_dirs(&rels, mod_name);

    deployed.sort_by(|a, b| a["rel"].as_str().cmp(&b["rel"].as_str()));
    let manifest = json!({
        "mod_name": mod_name,
        "game": opts.game,
        "game_data_dir": target_data_dir.display().to_string(),
        "plugin": result.plugin,
        "deployed_at": now_isoformat(),
        "files": deployed,
        "claimed_dirs": result.claimed_dirs,
    });
    write_manifest(&mod_dir, &manifest)?;
    emit(&format!("  Wrote manifest: {MANIFEST_NAME}"));
    emit(&format!(
        "=== Loose deploy complete: {} file(s), {} claimed dir(s) ===",
        result.files_deployed,
        result.claimed_dirs.len()
    ));
    Ok(result)
}
