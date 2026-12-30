use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use mk_build::BuildError;
use mk_build::archive_plan::discover_mod_archives;
use mk_build::deploy_steps::deploy_xse_files;
use mk_build::deployer::{DeployOptions, deploy_mod};
use mk_build::fsutil::copy2_fast;
use mk_build::hooks::BuildHooks;
use mk_build::ini::{
    IniFlavor, archive_names_for_plugins, cleanup_ck_overrides, ensure_loose_files, reconcile, remove_archives,
    unique_archive_names,
};
use mk_build::ini_state::write_state;
use mk_build::loose_deploy::{LooseDeployOptions, deploy_loose_assets};
use serde_json::json;

use crate::catalogs::infestations::remove_legacy_bundle;
use crate::regen::archives::{
    archives_for_labels, deploy_lod_settings, deploy_object_lod_overlays, deploy_remaining_precombine_sidecars, expose_plugin_mod_dir,
    adopt_mod_named_archives, generated_archive_names, remove_tracked_loose_deployment, save_deployed_loose_manifest,
};
use crate::regen::existing_post::{pack_existing_output, refuse_deleted_loose_tree};
use crate::regen::full::recorded_phases;
use crate::regen::hydrate::preserve_lod_settings_from_archives;
use crate::regen::options::{effective_conversion_workers, effective_resource_dir, should_register_runtime_archives};
use crate::regen::types::{FO76_PLUGINS, RUNTIME_ARCHIVE_INI_STATE};
use crate::regen::{RegenBackend, RegenError, RegenOptions, RegenPaths, RegenResult, SharedTiming};
use crate::system::run_diagnostics::RunnerSink;
use crate::unified::post::catalogs::remove_legacy_tales_catalogs;
use crate::unified::Runner;
use crate::unified::delete_packed::{DeleteWhilePacking, DeletedMarker};
use crate::util::timing_report::TimingReport;
use crate::{FinalReport, LogLevel, PhaseProgress};

const NATIVE_FOG_PRESENTATION: &str = "F4SE/Plugins/FusionMap/infestations/presentation.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeployPostArgs {
    pub archives_already_deployed: bool,
    pub update_runtime_ini: bool,
    pub register_runtime_archives: bool,
    /// `None` is the full deploy; `Some` swaps only the named archive families.
    pub swap_labels: Option<Vec<String>>,
    pub deploy_loose: bool,
    /// The run builds no plugin on purpose (an assets-only mod): only its loose files deploy.
    pub no_plugin: bool,
}

impl Default for DeployPostArgs {
    fn default() -> Self {
        Self {
            archives_already_deployed: false,
            update_runtime_ini: true,
            register_runtime_archives: true,
            swap_labels: None,
            deploy_loose: false,
            no_plugin: false,
        }
    }
}

pub fn plugin_names_or_default(plugin_names: Option<Vec<String>>) -> Vec<String> {
    plugin_names
        .filter(|names| !names.is_empty())
        .unwrap_or_else(|| FO76_PLUGINS.iter().map(|name| (*name).to_owned()).collect())
}

/// The deploy skips every build step, so a hook call is a bug.
pub struct DeployHooks;

fn unused_hook(name: &str) -> BuildError {
    BuildError::Message(format!("regen deploy never calls build hook {name}"))
}

impl BuildHooks for DeployHooks {
    fn validate_authoring(&self, _: &Path) -> Result<Vec<String>, BuildError> {
        Err(unused_hook("validate_authoring"))
    }
    fn build_plugin(&self, _: &Path, _: &Path) -> Result<(), BuildError> {
        Err(unused_hook("build_plugin"))
    }
    fn pack_behavior_xml(&self, _: &Path, _: &Path) -> Result<(), BuildError> {
        Err(unused_hook("pack_behavior_xml"))
    }
    fn resize_textures(&self, _: &Path, _: &Path, _: u32, _: &[&str]) -> Result<(), BuildError> {
        Err(unused_hook("resize_textures"))
    }
    // Packing asks for patch plugins; regen output and its companions ship none.
    fn list_patches(&self, _: &Path) -> Result<Vec<String>, BuildError> {
        Ok(Vec::new())
    }
    fn patch_yaml_dir(&self, mod_dir: &Path, patch: &str) -> PathBuf {
        mod_dir.join(patch)
    }
    fn patch_plugin_name(&self, _: &Path, patch: &str) -> String {
        patch.to_owned()
    }
    fn plugin_ext(&self, _: &Path, _: Option<&str>) -> String {
        "esp".to_owned()
    }
}

fn stem_of(plugin_name: &str) -> String {
    Path::new(plugin_name).file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

pub(crate) fn deployer_line(line: &str) {
    log::info!(target: "creation_lib.build.deployer", "{line}");
}

fn loose_deploy_line(line: &str) {
    log::info!(target: "creation_lib.build.loose_deploy", "{line}");
}

/// Deletes BA2s named after the mod folder once a plugin-named set exists to replace them.
pub fn remove_mod_named_archives(
    output_root_name: &str,
    plugin_stem: &str,
    output_root: &Path,
    game_data_dir: &Path,
) -> Result<(), RegenError> {
    if output_root_name == plugin_stem {
        return Ok(());
    }
    let extensions = ["ba2", "bsa"];
    if discover_mod_archives(output_root, plugin_stem, &extensions)?.is_empty() {
        return Ok(());
    }
    for directory in [output_root, game_data_dir] {
        for stale in discover_mod_archives(directory, output_root_name, &extensions)? {
            crate::util::named_fs::remove_file(&stale)?;
            log::info!(target: "regen", "removed legacy mod-named archive: {}", stale.display());
        }
    }
    Ok(())
}

fn deploy_loose(args: &OutputDeploy) -> Result<(), RegenError> {
    let mut options = LooseDeployOptions::new("fo4", args.game_data_dir, args.project_root);
    options.skip_build = true;
    options.skip_papyrus_compile = true;
    options.skip_validation = true;
    options.no_plugin = args.no_plugin;
    deploy_loose_assets(args.mod_name, &options, &DeployHooks, &mut loose_deploy_line)?;
    Ok(())
}

struct OutputDeploy<'a> {
    mod_name: &'a str,
    plugin_names: &'a [String],
    project_root: &'a Path,
    game_data_dir: &'a Path,
    resource_dir: PathBuf,
    deploy_archives: bool,
    plugin_only: bool,
    deploy_loose: bool,
    no_plugin: bool,
}

fn deploy_output_mods(args: &OutputDeploy) -> Result<Vec<PathBuf>, RegenError> {
    let mod_name = args.mod_name;
    let mod_dir = args.project_root.join("mods").join(mod_name);
    let mut verified_plugins = Vec::new();
    remove_legacy_tales_catalogs(&mod_dir);
    if args.no_plugin {
        deploy_loose(args)?;
        return Ok(verified_plugins);
    }
    for plugin_name in args.plugin_names {
        // Without it the deployer falls back to an authoring-dir `<mod>.esp` and reports that path instead.
        let built = crate::regen::lod::built_plugin_path(&mod_dir, plugin_name);
        if !source_vfs::is_file(&built) {
            return Err(RegenError::NotFound(format!(
                "The conversion did not produce {}, so there is nothing to deploy. The first error earlier in the log says why.",
                built.display()
            )));
        }
        let plugin_stem = stem_of(plugin_name);
        if !args.deploy_loose {
            remove_mod_named_archives(mod_name, &plugin_stem, &mod_dir, args.game_data_dir)?;
        }
        // The F4SE copy below only adds files: a lighting bake's sectors for cells the mod no longer bakes go first.
        crate::unified::post::lighting::prune_deployed_bake(&mod_dir, args.game_data_dir, plugin_name)?;
        let alias = expose_plugin_mod_dir(mod_name, plugin_name, args.project_root)?;
        if args.deploy_loose {
            deploy_loose(args)?;
        } else {
            let options = DeployOptions {
                game: "fo4".into(),
                game_data_dir: args.game_data_dir.to_path_buf(),
                plugin_base_name: Some(plugin_stem.clone()),
                skip_build: true,
                skip_pack: true,
                skip_papyrus_compile: true,
                esp_only: args.plugin_only,
                skip_validation: true,
                project_root: Some(args.project_root.to_path_buf()),
                resource_dir: Some(args.resource_dir.clone()),
                deploy_archives: args.deploy_archives,
                ..DeployOptions::default()
            };
            let deployed = deploy_mod(mod_name, &options, &DeployHooks, &mut deployer_line)?;
            verified_plugins.push(mod_dir.join(deployed.plugin_deployed));
            if args.plugin_only {
                deploy_xse_files(&mod_dir, args.game_data_dir, "fo4", false, &[], &mut deployer_line)?;
                copy_prisma_ui(&mod_dir, args.game_data_dir)?;
            }
        }
        if crate::unified::post::lighting::drop_stale_deployed_bake(&mod_dir, args.game_data_dir, plugin_name)? {
            log::warn!(
                target: "regen",
                "{plugin_name} is newer than its lighting bake ({}): its TransportBake files were not deployed; run Bake Lighting",
                crate::unified::post::lighting::SUMMARY_NAME
            );
        }
        let stale_world = crate::unified::post::world::drop_stale_deployed_world_bake(&mod_dir, args.game_data_dir, plugin_name)?;
        if stale_world > 0 {
            log::warn!(
                target: "regen",
                "{plugin_name} is newer than {stale_world} of its WorldBake files: they were not deployed; run Bake World"
            );
        }
        remove_legacy_tales_catalogs(args.game_data_dir);
        if source_vfs::is_file(&mod_dir.join(NATIVE_FOG_PRESENTATION)) && source_vfs::is_file(&args.game_data_dir.join(NATIVE_FOG_PRESENTATION)) {
            remove_legacy_bundle(args.game_data_dir);
        }
        drop(alias);
        if mod_name != plugin_stem {
            let suffix = Path::new(plugin_name).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
            let deployed_alias = args.game_data_dir.join(format!("{mod_name}{suffix}"));
            if !source_vfs::is_file(&deployed_alias) {
                return Err(RegenError::NotFound(format!(
                    "deployer did not produce expected plugin alias: {}",
                    deployed_alias.display()
                )));
            }
            crate::util::named_fs::rename(&deployed_alias, args.game_data_dir.join(plugin_name))?;
        }
    }
    Ok(verified_plugins)
}

fn copy_prisma_ui(mod_dir: &Path, game_data_dir: &Path) -> Result<(), RegenError> {
    let source_root = mod_dir.join("PrismaUI_F4");
    let mut sources: Vec<PathBuf> = walkdir::WalkDir::new(&source_root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(walkdir::DirEntry::into_path)
        .collect();
    sources.sort();
    for source in sources {
        let relative = source.strip_prefix(&source_root).unwrap_or(&source);
        let destination = game_data_dir.join("PrismaUI_F4").join(relative);
        if let Some(parent) = destination.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        copy2_fast(&source, &destination)?;
    }
    Ok(())
}

pub fn swap_deploy_archives(
    output_root: &Path,
    deploy_data_dir: &Path,
    plugin_names: &[String],
    swap_labels: &[String],
) -> Result<(), RegenError> {
    let labels: Vec<&str> = swap_labels.iter().map(String::as_str).collect();
    let deployed = generated_archive_names(deploy_data_dir, plugin_names)?;
    let stale_paths: Vec<PathBuf> =
        archives_for_labels(&deployed, &labels).into_iter().map(|name| deploy_data_dir.join(name)).collect();
    let preserved = preserve_lod_settings_from_archives(output_root, &stale_paths)?;
    if preserved > 0 {
        log::info!(target: "regen", "preserved {preserved} LOD settings file(s) from outgoing archives");
    }
    for stale in &stale_paths {
        if source_vfs::is_file(&stale) {
            crate::util::named_fs::remove_file(stale)?;
        }
    }
    let packed = generated_archive_names(output_root, plugin_names)?;
    for fresh in archives_for_labels(&packed, &labels) {
        copy2_fast(&output_root.join(&fresh), &deploy_data_dir.join(&fresh))?;
    }
    Ok(())
}

fn record_skipped(timing: &mut TimingReport, started: Instant, plugin_names: &[String], deploy_data_dir: &Path) {
    timing.record(
        "deploy",
        started.elapsed().as_secs_f64(),
        &[
            ("plugins", json!(plugin_names)),
            ("deploy_data_dir", json!(deploy_data_dir.display().to_string())),
            ("removed_archive_ini_entries", json!(0)),
            ("removed_runtime_ini_entries", json!(0)),
            ("cleaned_archive_ini_overrides", json!(0)),
            ("registered_runtime_ini_entries", json!(0)),
            ("runtime_ini_state_saved", json!(false)),
            ("ini_updates_skipped", json!(true)),
        ],
    );
}

pub fn deploy_post_steps(
    paths: &RegenPaths,
    plugin_names: &[String],
    timing: &mut TimingReport,
    args: &DeployPostArgs,
    backend: &dyn RegenBackend,
) -> Result<(), RegenError> {
    let started = Instant::now();
    let project_root = paths.output_root.parent().and_then(Path::parent).unwrap_or(Path::new(""));
    let deploy_data_dir = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
    let deploys_to_virtual_data = paths.deploy_data_dir.is_some();
    let ck_ini_path = &paths.target_ck_ini_path;
    let runtime_ini_target: Option<&Path> = match (&paths.runtime_ini_path, deploys_to_virtual_data) {
        (Some(path), _) => Some(path),
        (None, false) => Some(&paths.target_custom_ini_path),
        (None, true) => None,
    };

    let removed_loose = remove_tracked_loose_deployment(deploy_data_dir, &paths.mod_name)?;
    if !removed_loose.is_empty() {
        log::info!(target: "regen", "removed {} stale loose deployment file(s)", removed_loose.len());
    }
    if args.deploy_loose {
        for name in generated_archive_names(deploy_data_dir, plugin_names)? {
            let _ = fs::remove_file(deploy_data_dir.join(name));
        }
    } else if let Some(labels) = &args.swap_labels {
        swap_deploy_archives(&paths.output_root, deploy_data_dir, plugin_names, labels)?;
    }

    // Outputs converted before the converter wrote this list still need it for any deploy path.
    backend.write_always_loose(&paths.output_root)?;
    let verified_plugins = deploy_output_mods(&OutputDeploy {
        mod_name: &paths.mod_name,
        plugin_names,
        project_root,
        game_data_dir: deploy_data_dir,
        resource_dir: effective_resource_dir(paths),
        deploy_archives: !args.deploy_loose && !args.archives_already_deployed && args.swap_labels.is_none(),
        plugin_only: args.swap_labels.is_some() && !args.deploy_loose,
        deploy_loose: args.deploy_loose,
        no_plugin: args.no_plugin,
    })?;
    if args.deploy_loose {
        save_deployed_loose_manifest(&paths.output_root, deploy_data_dir, &paths.mod_name)?;
    }
    // Expanded builds fold Main files into Misc; a Scripts-only upgrade replaces Misc.
    let lod_settings = deploy_lod_settings(&paths.output_root, deploy_data_dir)?;
    if lod_settings > 0 {
        log::info!(target: "regen", "deployed {lod_settings} LOD settings file(s)");
    }
    let sidecars = deploy_remaining_precombine_sidecars(&paths.output_root, deploy_data_dir, plugin_names, &verified_plugins)?;
    if sidecars > 0 {
        log::info!(target: "regen", "deployed {sidecars} precombine sidecar file(s)");
    }
    deploy_object_lod_overlays(&paths.output_root, deploy_data_dir, plugin_names)?;
    // "Convert your own" maps a mod's references onto this base with them, after the output is cleaned up.
    if paths.user_mod.is_none() {
        let file = deploy_data_dir.join(crate::regen::user_mod::id_map_file_name(&paths.mod_name));
        match crate::regen::user_mod::write_id_map_file(&paths.output_root, &file) {
            Ok(true) => log::info!(target: "regen", "deployed {}", file.display()),
            Ok(false) => {}
            Err(error) => log::warn!(target: "regen", "the id maps for converting mods onto {} were not deployed: {error}", paths.mod_name),
        }
    }
    let archive_entries =
        if args.register_runtime_archives { generated_archive_names(deploy_data_dir, plugin_names)? } else { Vec::new() };

    let Some(runtime_ini_target) = runtime_ini_target else {
        record_skipped(timing, started, plugin_names, deploy_data_dir);
        log::info!(target: "regen", "deployed to virtual Data folder {}; skipped Fallout INI updates", deploy_data_dir.display());
        return Ok(());
    };
    // Starfield mounts "<Plugin> - Main/Textures.ba2" by name, so no archive lists; it only needs loose files on.
    if runtime_ini_target.file_name().is_some_and(|name| name.eq_ignore_ascii_case("StarfieldCustom.ini")) {
        let wrote = ensure_loose_files(runtime_ini_target)?;
        record_skipped(timing, started, plugin_names, deploy_data_dir);
        log::info!(target: "regen", "{} loose files {}", runtime_ini_target.display(), if wrote { "turned on" } else { "already on" });
        return Ok(());
    }
    if !args.update_runtime_ini {
        record_skipped(timing, started, plugin_names, deploy_data_dir);
        log::info!(target: "regen", "deployed to {}; skipped Fallout INI updates", deploy_data_dir.display());
        return Ok(());
    }

    let state_saved = write_state(&paths.output_root.join(RUNTIME_ARCHIVE_INI_STATE), runtime_ini_target)?;
    // The report records the integer 0 for a virtual Data dir and a bool otherwise.
    let (removed_ini_entries, cleaned_overrides) = if deploys_to_virtual_data {
        (Vec::new(), json!(0))
    } else {
        let mut ck_entries = archive_names_for_plugins(plugin_names, ck_ini_path, IniFlavor::Regen)?;
        ck_entries.extend(archive_entries.iter().cloned());
        let removed = remove_archives(&unique_archive_names(&ck_entries), ck_ini_path)?;
        (removed, json!(cleanup_ck_overrides(ck_ini_path)?))
    };
    let (removed_runtime, registered) =
        reconcile(&archive_entries, plugin_names, runtime_ini_target, &paths.target_game_ini_path)?;
    timing.record(
        "deploy",
        started.elapsed().as_secs_f64(),
        &[
            ("plugins", json!(plugin_names)),
            ("deploy_data_dir", json!(deploy_data_dir.display().to_string())),
            ("removed_archive_ini_entries", json!(removed_ini_entries.len())),
            ("removed_runtime_archive_ini_entries", json!(removed_runtime.len())),
            ("cleaned_archive_ini_overrides", json!(cleaned_overrides)),
            ("registered_runtime_ini_entries", json!(registered.len())),
            ("runtime_ini_state_saved", json!(state_saved)),
            ("ini_updates_skipped", json!(false)),
        ],
    );
    if !removed_ini_entries.is_empty() {
        log::info!(target: "regen", "CK archive INI entries removed: {}", removed_ini_entries.join(", "));
    }
    if cleaned_overrides == json!(true) {
        log::info!(target: "regen", "CK archive INI shader/startup overrides removed");
    }
    if !removed_runtime.is_empty() {
        log::info!(target: "regen", "runtime Fallout4Custom.ini stale archive entries removed: {}", removed_runtime.join(", "));
    }
    if registered.is_empty() {
        log::info!(target: "regen", "runtime Fallout4Custom.ini [Archive] already current ({} archive(s))", archive_entries.len());
    } else {
        log::info!(
            target: "regen",
            "runtime Fallout4Custom.ini [Archive] registered {} of {} archive(s): {}",
            registered.len(),
            archive_entries.len(),
            registered.join(", ")
        );
    }
    Ok(())
}

/// Stands in when the caller passes no runner; only the backend's pack step needs one.
struct SilentRunner;

impl RunnerSink for SilentRunner {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn emit_log(&self, _: LogLevel, _: &str) {}
    fn emit_status(&self, _: &str) {}
    fn emit_phase_start(&self, _: &PhaseProgress) {}
    fn emit_item_progress(&self, _: &PhaseProgress) {}
    fn emit_phase_complete(&self, _: &PhaseProgress) {}
    fn emit_complete(&self, _: &str, _: &FinalReport) {}
}

/// The message without the error-kind prefix.
fn error_text(error: &RegenError) -> String {
    match error {
        RegenError::Invalid(text) | RegenError::NotFound(text) | RegenError::Native(text) => text.clone(),
        other => other.to_string(),
    }
}

fn delete_while_deploying(paths: &RegenPaths, options: &RegenOptions, workers: usize, runner: &Runner) -> Option<Arc<DeleteWhilePacking>> {
    if !options.delete_while_packing || paths.user_mod.is_some() {
        return None;
    }
    let deploy_data_dir = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
    let protected = [paths.source_data_dir.as_path(), &paths.source_extracted_dir, &paths.target_data_dir, deploy_data_dir];
    match DeleteWhilePacking::start_existing(&paths.output_root, &protected, recorded_phases(&paths.output_root), Some(workers)) {
        Ok(delete) => Some(Arc::new(delete)),
        Err(reason) => {
            runner.emit_log(LogLevel::Warn, &format!("Delete While Packing is off for this run: {reason}"));
            None
        }
    }
}

pub fn deploy_existing(
    paths: &RegenPaths,
    plugin_names: Option<Vec<String>>,
    update_runtime_ini: bool,
    options: Option<&RegenOptions>,
    timing: Option<SharedTiming>,
    runner: Option<&Runner>,
    backend: &dyn RegenBackend,
) -> Result<RegenResult, RegenError> {
    let mut pack = |workers: usize| match options {
        Some(options) => {
            let runner = runner.unwrap_or(&SilentRunner);
            let delete = delete_while_deploying(paths, options, workers, runner);
            let direct = pack_existing_output(paths, options, workers, runner, backend, delete.clone())?;
            if let Some(delete) = delete {
                let (summary, warnings) = delete.finish();
                runner.emit_log(LogLevel::Info, &summary);
                warnings.iter().for_each(|warning| runner.emit_log(LogLevel::Warn, warning));
            }
            Ok(direct)
        }
        None => Ok(false),
    };
    deploy_existing_with_pack(paths, plugin_names, update_runtime_ini, options, timing, runner, backend, &mut pack)
}

/// `pack(workers)` returns whether the archives were packed straight into the deploy Data dir; tests stub it.
#[allow(clippy::too_many_arguments)]
pub fn deploy_existing_with_pack(
    paths: &RegenPaths,
    plugin_names: Option<Vec<String>>,
    mut update_runtime_ini: bool,
    options: Option<&RegenOptions>,
    timing: Option<SharedTiming>,
    runner: Option<&Runner>,
    backend: &dyn RegenBackend,
    pack: &mut dyn FnMut(usize) -> Result<bool, RegenError>,
) -> Result<RegenResult, RegenError> {
    paths.validate_source_destinations()?;
    let started = Instant::now();
    let timing = timing.unwrap_or_else(|| Arc::new(Mutex::new(TimingReport::new())));
    let names = plugin_names_or_default(plugin_names);
    let missing: Vec<String> = names
        .iter()
        .filter(|name| !source_vfs::is_file(&paths.output_root.join(name)))
        .map(|name| format!("missing generated plugin: {}", paths.output_root.join(name).display()))
        .collect();
    if !missing.is_empty() {
        return Ok(RegenResult {
            exit_code: 2,
            output_root: paths.output_root.clone(),
            elapsed_seconds: started.elapsed().as_secs_f64(),
            deployed: false,
            failures: missing,
            warnings: Vec::new(),
        });
    }

    let mut failures = Vec::new();
    let deploy_loose = options.is_some_and(|o| o.deploy_loose);
    // Delete While Packing: the BA2s are all there is, so they deploy as they are.
    let packed_only = DeletedMarker::read(&paths.output_root);
    if let Some(marker) = &packed_only {
        let deploy_data_dir = paths.deploy_data_dir.as_deref().unwrap_or(&paths.target_data_dir);
        if deploy_loose || !marker.archives_present(&[&paths.output_root, deploy_data_dir]) {
            refuse_deleted_loose_tree(&paths.output_root, if deploy_loose { "deploy as loose files" } else { "deploy without all of them" })?;
        }
    }
    let mut register_runtime_archives = true;
    if let Some(options) = options {
        update_runtime_ini = options.update_runtime_ini;
        register_runtime_archives = should_register_runtime_archives(options);
    }
    let archives_already_deployed = match options {
        Some(options) if !deploy_loose && packed_only.is_none() => {
            let workers = options.workers.unwrap_or_else(|| effective_conversion_workers(None));
            if let Some(runner) = runner {
                let scanned = paths.output_root.join("data");
                runner.emit_log(
                    LogLevel::Info,
                    &format!("Scanning {} for BA2 packing ({workers} workers)...", scanned.display()),
                );
            }
            match pack(workers) {
                Ok(packed_into_data) => packed_into_data,
                Err(error) if options.continue_on_error => {
                    let text = error_text(&error);
                    failures.push(format!("Pack BA2: {text}"));
                    log::error!(target: "regen", "Pack BA2 failed; deploying without new archives: {text}");
                    if let Some(runner) = runner {
                        runner.emit_log(LogLevel::Error, &format!("Pack BA2 failed; deploying without new archives: {text}"));
                    }
                    // Nothing trustworthy was packed, so copy no archives from the output.
                    true
                }
                Err(error) => return Err(error),
            }
        }
        _ => {
            adopt_mod_named_archives(&paths.output_root, &names)?;
            generated_archive_names(&paths.output_root, &names)?.is_empty()
        }
    };
    let args = DeployPostArgs {
        archives_already_deployed,
        update_runtime_ini,
        register_runtime_archives,
        swap_labels: None,
        deploy_loose,
        no_plugin: false,
    };
    deploy_post_steps(paths, &names, &mut timing.lock().unwrap_or_else(|e| e.into_inner()), &args, backend)?;
    Ok(RegenResult {
        exit_code: if failures.is_empty() { 0 } else { 2 },
        output_root: paths.output_root.clone(),
        elapsed_seconds: started.elapsed().as_secs_f64(),
        deployed: true,
        failures,
        warnings: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_without_a_plugin_deploys_its_loose_files() {
        let tmp = tempfile::tempdir().unwrap();
        let texture = tmp.path().join("mods/Apple_Textures_FO4/data/Textures/fnv/clutter/apple.dds");
        fs::create_dir_all(texture.parent().unwrap()).unwrap();
        fs::write(&texture, b"dds").unwrap();
        let data = tmp.path().join("Data");
        fs::create_dir_all(&data).unwrap();
        let verified = deploy_output_mods(&OutputDeploy {
            mod_name: "Apple_Textures_FO4",
            plugin_names: &["Apple Textures.esp".to_owned()],
            project_root: tmp.path(),
            game_data_dir: &data,
            resource_dir: tmp.path().join("resource"),
            deploy_archives: false,
            plugin_only: false,
            deploy_loose: true,
            no_plugin: true,
        })
        .unwrap();
        assert!(verified.is_empty());
        assert_eq!(fs::read(data.join("Textures/fnv/clutter/apple.dds")).unwrap(), b"dds");
        let output = tmp.path().join("mods/Apple_Textures_FO4");
        save_deployed_loose_manifest(&output, &data, "Apple_Textures_FO4").unwrap();
        let removed = remove_tracked_loose_deployment(&data, "Apple_Textures_FO4").unwrap();
        assert_eq!(removed, ["Textures/fnv/clutter/apple.dds"], "the next deploy can remove them again");
    }

    #[test]
    fn missing_built_plugin_is_named_instead_of_an_authoring_esp() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("mods/SeventySix/yaml")).unwrap();
        let data = tmp.path().join("Data");
        fs::create_dir_all(&data).unwrap();
        let error = deploy_output_mods(&OutputDeploy {
            mod_name: "SeventySix",
            plugin_names: &["SeventySix.esm".to_owned()],
            project_root: tmp.path(),
            game_data_dir: &data,
            resource_dir: tmp.path().join("resource"),
            deploy_archives: true,
            plugin_only: false,
            deploy_loose: false,
            no_plugin: false,
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("did not produce") && error.contains("SeventySix.esm"), "{error}");
        assert!(!error.contains(".esp"), "{error}");
    }
}
