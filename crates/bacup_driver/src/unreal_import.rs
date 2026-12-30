use std::path::Path;
use std::sync::atomic::AtomicBool;

use conversion_native::api::run::{CreateRunParams, RunTarget, create_run_from_paths};
use conversion_native::game::Game;
use conversion_native::phase::asset_stage::{PlanStage, run_asset_stage};
use conversion_native::phase::unreal_materials::UnrealMaterialParams;
use conversion_native::phase::unreal_meshes::UnrealMeshParams;
use conversion_native::phase::unreal_terrain::UnrealTerrainParams;
use conversion_native::phase::PhaseId;
use conversion_native::run::RunConfig;
use mk_core::paths::AppPaths;
use mk_core::unreal_source::UnrealSource;
pub use conversion_native::unreal_plan::ImportManifest;

pub const PREVIEW_NOTICE: &str = "Oblivion Remastered preview: world, LAND, sounds, melee weapons, template NPCs and supported legacy scripts/quests are converted. Static model records (STAT, TREE, DOOR, ACTI, CONT, LIGH, MISC, KEYM, BOOK, FLOR, WEAP, ALCH, INGR, SLGM, APPA, SGST) use remastered Unreal meshes with PBR materials where the remaster resolves them and classic NIFs otherwise; coverage is in remastered_models.json under the diagnostics folder. Unsupported records and assets are reported. Actor appearance, creatures, skinned armor/clothing, furniture models, dialogue, complex quests, remaster animations and BTD4 terrain remain incomplete; remastered model placement is not yet validated in game.";

pub fn preserve_preview_scripts(plugin_path: &Path, output: &Path) -> Result<usize, String> {
    let plugin = conv_core::plugin::Plugin::open(plugin_path).map_err(|e| e.to_string())?;
    crate::util::named_fs::create_dir_all(output).map_err(|e| e.to_string())?;
    let mut scripts = Vec::new();
    for &id in plugin.form_ids(b"SCPT") {
        let record = plugin.read(id).ok_or_else(|| format!("Cannot read source script {id:08X}"))?;
        if record.flags & 0x20 != 0 { continue; }
        let owner = plugin.masters.get((id >> 24) as usize).unwrap_or(&plugin.name);
        let source = record.first(b"SCTX");
        let filename = format!("{id:08X}.txt");
        if let Some(text) = source {
            crate::util::named_fs::write(output.join(&filename), text.strip_suffix(&[0]).unwrap_or(text)).map_err(|e| e.to_string())?;
        }
        scripts.push(serde_json::json!({
            "source_form":format!("{:06X}:{owner}", id & 0xffffff),
            "editor_id":record.first(b"EDID").map(|s| String::from_utf8_lossy(s).trim_end_matches('\0').to_owned()),
            "status":"source-preserved", "source_file":source.map(|_| filename),
            "reason":"Source archive only; consult the legacy translation and script compile manifests for conversion status"
        }));
    }
    crate::util::named_fs::write(output.join("manifest.json"), serde_json::to_vec_pretty(&serde_json::json!({
        "status":"source-only", "source_plugin":plugin_path, "scripts":scripts
    })).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(scripts.len())
}

pub fn import_assets(app: &AppPaths, manifest_path: &Path, install: &Path, usmap: &Path, output: &Path, cancel: &AtomicBool) -> Result<u32, String> {
    let manifest: ImportManifest = serde_json::from_slice(&crate::util::named_fs::source::read(manifest_path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("Invalid import manifest: {e}"))?;
    manifest.validate()?;
    if output.components().any(|part| part == std::path::Component::ParentDir) {
        return Err("Import output must not contain parent-directory components".into());
    }
    let install = mk_core::path_detector::install_root_from_path(&manifest.source_game, &install.to_string_lossy())
        .ok_or("Missing source installation")?;
    let output = std::path::absolute(output).map_err(|e| e.to_string())?;
    crate::unified::sources::require_outside_source_games(&output, std::slice::from_ref(&install), "Unreal import output")
        .map_err(|e| e.to_string())?;
    if source_vfs::exists(&output) { return Err(format!("Import output must be a new directory: {}", output.display())); }
    let source = UnrealSource::for_game(&manifest.source_game, &install, usmap.into(), app)
        .ok_or("Source has no Unreal archive layout")?;
    if let Some((label, path)) = source.missing_inputs().first() {
        return Err(format!("Missing {label}: {}", path.display()));
    }
    let parent = output.parent().ok_or("Import output needs a parent directory")?;
    crate::util::named_fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let stage = tempfile::Builder::new().prefix(".bacup-unreal-").tempdir_in(parent).map_err(|e| e.to_string())?;
    let mod_path = stage.path().join("mod");
    std::fs::create_dir(&mod_path).map_err(|e| e.to_string())?;
    let assets_written = import_manifest_assets(&source, &manifest, &Default::default(), &mod_path, cancel)?;
    // Publish only after every phase succeeds; a failed import leaves no partial mod.
    crate::util::named_fs::rename(&mod_path, &output).map_err(|e| e.to_string())?;
    Ok(assets_written)
}

pub fn import_manifest_assets(source: &UnrealSource, manifest: &ImportManifest,
    exports: &std::collections::BTreeMap<String, std::path::PathBuf>, mod_path: &Path, cancel: &AtomicBool) -> Result<u32, String> {
    manifest.validate()?;
    let pair = crate::model::source_pairs::source_pairs().iter()
        .find(|p| p.source_install_game == manifest.source_game && p.engine == "bethesda_unreal")
        .ok_or_else(|| format!("No Bethesda Unreal adapter registered for {}", manifest.source_game))?;
    if source.game_id != manifest.source_game { return Err("Unreal manifest and source game differ".into()); }
    if cancel.load(std::sync::atomic::Ordering::Relaxed) { return Err("cancelled".into()); }
    let plugin = manifest.target_plugin.as_deref().unwrap_or("UnrealAssets.esp");
    let owned = create_run_from_paths(CreateRunParams {
        source: Game::from_str(pair.source_game).ok_or("Unsupported legacy record schema")?, target: Game::Fo4,
        source_plugin_path: None, target_plugin: RunTarget::New { plugin_name: plugin.into() },
        master_plugin_paths: Vec::new(), source_strings_dir: None,
        config: RunConfig { mod_path: Some(mod_path.to_path_buf()), output_plugin_name: plugin.into(), ..Default::default() },
    }).map_err(|e| e.to_string())?;
    let mut stages = vec![
        (PhaseId::ConvertUnrealMaterials, serde_json::to_value(UnrealMaterialParams {
            source: source.clone(), materials: manifest.materials.clone(), exports: exports.clone(),
        })),
        (PhaseId::ConvertUnrealMeshes, serde_json::to_value(UnrealMeshParams {
            source: source.clone(), materials: manifest.materials.clone(), meshes: manifest.meshes.clone(), exports: exports.clone(),
        })),
    ];
    if !manifest.terrain.is_empty() {
        stages.push((PhaseId::ConvertUnrealTerrain, serde_json::to_value(UnrealTerrainParams {
            source:source.clone(), worlds:manifest.terrain.clone(), exports:exports.clone(),
        })));
    }
    let mut assets_written = 0;
    for (phase, params) in stages {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) { return Err("cancelled".into()); }
        let stage = PlanStage { phase: phase.name().into(), run_id: owned.id(), mod_path: mod_path.to_string_lossy().into(),
            source_extracted_dir: String::new(), target_extracted_dir: None, target_data_dir: None,
            params: params.map_err(|e| e.to_string())?, after: Vec::new() };
        let report = run_asset_stage(&stage, &owned, cancel).map_err(|e| format!("{}: {e}", phase.name()))?;
        assets_written += report.assets_written;
    }
    if cancel.load(std::sync::atomic::Ordering::Relaxed) { return Err("cancelled".into()); }
    crate::util::named_fs::write(mod_path.join(".game"), "fo4\n").map_err(|e| e.to_string())?;
    crate::util::named_fs::write(mod_path.join("unreal_import.json"), serde_json::to_vec_pretty(&serde_json::json!({
        "status":"experimental-assets-only", "assets_written":assets_written, "manifest":manifest,
        "limitations":["No plugin or animations", "Terrain uses verified static dry/unburnt material recipes", "Optional static collision uses render triangles", "PBR shader mapping and mesh coordinate transform need in-game validation"]
    })).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(assets_written)
}

pub fn plan_world(app: &AppPaths, install: &Path, usmap: &Path, plugin: &Path, form_index: &Path,
    transform: &Path, output: &Path, cancel: &AtomicBool) -> Result<conversion_native::unreal_plan::WorldAssetPlan, String> {
    if cancel.load(std::sync::atomic::Ordering::Relaxed) { return Err("cancelled".into()); }
    if output.components().any(|part| part == std::path::Component::ParentDir) { return Err("World plan output must not contain parent-directory components".into()); }
    let output = std::path::absolute(output).map_err(|e| e.to_string())?;
    let install = mk_core::path_detector::install_root_from_path("oblivionremastered", &install.to_string_lossy()).ok_or("Missing source installation")?;
    crate::unified::sources::require_outside_source_games(&output, std::slice::from_ref(&install), "Unreal world plan output").map_err(|e| e.to_string())?;
    if source_vfs::exists(&output) { return Err(format!("World plan output must be a new directory: {}", output.display())); }
    let source = UnrealSource::for_game("oblivionremastered", &install, usmap.into(), app).ok_or("Source has no Unreal archive layout")?;
    let transform = serde_json::from_reader(crate::util::named_fs::source::open(transform).map_err(|e| e.to_string())?).map_err(|e| format!("Invalid object transform: {e}"))?;
    let parent = output.parent().ok_or("World plan output needs a parent directory")?;
    crate::util::named_fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let stage = tempfile::Builder::new().prefix(".bacup-world-plan-").tempdir_in(parent).map_err(|e| e.to_string())?;
    let staged_output = stage.path().join("plan");
    if !plugin.file_name().is_some_and(|name| name.eq_ignore_ascii_case("AltarESPMain.esp")) {
        return Err("World planning requires AltarESPMain.esp and its master load order".into());
    }
    let plugin_paths = source_plugin_lineage(plugin, cancel)?;
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8);
    let mut plan = conversion_native::unreal_plan::plan_world_assets(&source, &plugin_paths, form_index, "B21_ImperialCity", &transform,
        &staged_output.join("exports"), conversion_native::unreal_plan::PlanScope::World, workers, cancel, &|line| eprintln!("{line}"))?;
    for path in plan.exports.values_mut() {
        *path = output.join(path.strip_prefix(&staged_output).map_err(|e| e.to_string())?);
    }
    crate::util::named_fs::write(staged_output.join("world_asset_plan.json"), serde_json::to_vec_pretty(&plan).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    crate::util::named_fs::write(staged_output.join("manifest.json"), serde_json::to_vec_pretty(&plan.manifest).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if cancel.load(std::sync::atomic::Ordering::Relaxed) { return Err("cancelled".into()); }
    crate::util::named_fs::rename(staged_output, output).map_err(|e| e.to_string())?;
    Ok(plan)
}

/// What the regen's remastered model import bound, for the log and the coverage report.
#[derive(Debug, Default, serde::Serialize)]
pub struct RemasteredModelCoverage {
    pub model_bases: usize,
    pub remastered: usize,
    pub classic_fallback: usize,
    pub materials: usize,
    pub assets_written: u32,
    pub issues_by_kind: std::collections::BTreeMap<String, usize>,
}

impl RemasteredModelCoverage {
    pub fn summary(&self) -> String {
        let reasons: Vec<String> = self.issues_by_kind.iter().map(|(kind, count)| format!("{kind} {count}")).collect();
        format!("Remastered PBR models: {} of {} model bases use converted Unreal meshes ({} PBR materials); {} keep the classic NIF. Unresolved requirements by kind: {}",
            self.remastered, self.model_bases, self.materials, self.classic_fallback, reasons.join(", "))
    }
}

/// Plans every live model base of the source lineage against the remaster, converts the resolvable ones to
/// PBR NIF/BGSM/PBRM under `mod_path/data` and writes `unreal_import.json`, which record translation reads to
/// point MODL/OBND at them. Bases without a remastered asset keep the classic NIF conversion.
pub fn import_record_models(source: &UnrealSource, plugins: &[std::path::PathBuf], extracted: &Path, mod_path: &Path,
    diagnostics: &Path, prefix: &str, workers: usize, cancel: &AtomicBool, progress: &(dyn Fn(&str) + Sync)) -> Result<RemasteredModelCoverage, String> {
    use conversion_native::unreal_plan::{PlanScope, form_index_current, import_planned_models, plan_world_assets, remaster_object_transform};
    let bindings = mod_path.join("unreal_import.json");
    if source_vfs::exists(&bindings) { crate::util::named_fs::remove_file(&bindings).map_err(|e| e.to_string())?; }
    crate::util::named_fs::create_dir_all(diagnostics).map_err(|e| e.to_string())?;
    let scratch = tempfile::Builder::new().prefix(".bacup-remaster-models-").tempdir_in(diagnostics).map_err(|e| e.to_string())?;
    let cached = extracted.join("unreal_bindings.json");
    let form_index = if form_index_current(source, &cached, cancel) { cached } else {
        source.export("oblivion-forms", "", &scratch.path().join("forms"), cancel)?;
        scratch.path().join("forms/manifest.json")
    };
    // Mesh and material exports persist beside the extracted index; source-stamped entries are reused by later regens.
    // Each export worker is a reader process holding the mounted archives (~1.2 GB); the import is in-process CPU work.
    let plan = plan_world_assets(source, plugins, &form_index, prefix, &remaster_object_transform(),
        &extracted.join("exports"), PlanScope::RecordModels, workers.min(8), cancel, progress)?;
    let imported = import_planned_models(source, &plan, mod_path, workers, cancel, progress)?;
    // Placed bases that are not static-model records (actors, FURN, deleted or absent) never had a remastered path.
    let other_bases = plan.coverage.issues.iter().filter(|issue| matches!(issue.kind.as_str(), "unsupported_record" | "missing_base" | "deleted_base")).count();
    let mut coverage = RemasteredModelCoverage {
        model_bases: plan.coverage.required_bases - plan.coverage.nonvisual_bases - other_bases,
        remastered: imported.manifest.meshes.len(), materials: imported.manifest.materials.len(),
        assets_written: imported.assets_written, ..Default::default()
    };
    coverage.classic_fallback = coverage.model_bases - coverage.remastered;
    for issue in plan.coverage.issues.iter().chain(&imported.failures) {
        *coverage.issues_by_kind.entry(issue.kind.clone()).or_default() += 1;
    }
    crate::util::named_fs::write(diagnostics.join("remastered_models.json"), serde_json::to_vec_pretty(&serde_json::json!({
        "coverage": coverage, "plan_coverage": plan.coverage, "import_failures": imported.failures, "transform": plan.transform,
    })).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if imported.manifest.meshes.is_empty() { return Ok(coverage); }
    crate::util::named_fs::write(&bindings, serde_json::to_vec_pretty(&serde_json::json!({
        "status":"regen-record-models", "assets_written":imported.assets_written, "manifest":imported.manifest,
        "limitations":["Static meshes only (weapon skeletal meshes are baked at their reference pose); other skinned and furniture bases keep classic NIFs", "Optional static collision uses render triangles",
            "Object transform reuses the landscape frame; in-game placement still needs validation"]
    })).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(coverage)
}

pub fn world_plan_command() -> clap::Command {
    let mut command = clap::Command::new("unreal-world-plan").about("Audit remastered models, PBR materials, terrain and grass in every source world; no deployment");
    for (name, help) in [
        ("install", "Source game installation root"), ("usmap", "Matching Unreal .usmap"),
        ("plugin", "AltarESPMain.esp; all required masters are loaded from its directory"), ("form-index", "Complete source-stamped oblivion-forms manifest.json"),
        ("transform", "Calibrated object scale, offset and evidence JSON"), ("output", "New plan and source-export directory"),
    ] {
        command = command.arg(clap::Arg::new(name).long(name).required(true).value_parser(clap::value_parser!(std::path::PathBuf)).help(help));
    }
    command
}

fn source_plugin_lineage(path: &Path, cancel: &AtomicBool) -> Result<Vec<std::path::PathBuf>, String> {
    fn visit(path: &Path, loaded: &mut std::collections::BTreeSet<String>, visiting: &mut std::collections::BTreeSet<String>, paths: &mut Vec<std::path::PathBuf>, cancel: &AtomicBool) -> Result<(), String> {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) { return Err("cancelled".into()); }
        let name = path.file_name().ok_or("Source plugin has no filename")?.to_string_lossy().to_ascii_lowercase();
        if loaded.contains(&name) { return Ok(()); }
        if !visiting.insert(name.clone()) { return Err(format!("Cyclic source master: {}", path.display())); }
        let plugin = conv_core::plugin::Plugin::open(path).map_err(|e| format!("Cannot open required source plugin {}: {e}", path.display()))?;
        let directory = path.parent().ok_or("Source plugin has no directory")?;
        for master in &plugin.masters {
            if Path::new(master).file_name().is_none_or(|name| name != master.as_str()) { return Err(format!("Invalid source master filename: {master}")); }
            visit(&directory.join(master), loaded, visiting, paths, cancel)?;
        }
        visiting.remove(&name);
        loaded.insert(name);
        paths.push(path.to_path_buf());
        Ok(())
    }
    let mut paths = Vec::new();
    visit(path, &mut Default::default(), &mut Default::default(), &mut paths, cancel)?;
    Ok(paths)
}

pub fn prepare_source_snapshot(source: &UnrealSource, plugins: &[std::path::PathBuf],
    extracted: &Path, output: &Path) -> Result<std::path::PathBuf, String> {
    if source.game_id != "oblivionremastered" { return Err("No winning-source adapter for this remaster".into()); }
    let last = plugins.last().ok_or("Source plugin list is empty")?;
    let name = last.file_name().ok_or("Source plugin has no filename")?;
    if source_vfs::exists(&output) { return Err(format!("Source snapshot output already exists: {}", output.display())); }
    let roots: Vec<_> = plugins.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
    crate::unified::sources::require_outside_source_games(output, &roots, "Winning source snapshot")
        .map_err(|e| e.to_string())?;
    let read_localization = || -> Result<serde_json::Value, String> {
        serde_json::from_reader(crate::util::named_fs::source::open(extracted.join("unreal_localization.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())
    };
    let resource = source.localization_resource()?;
    // Nothing is extracted ahead of time: an index that is missing (archives read in place) or stale (an exporter
    // rebuild changes the source stamp) is exported from the Unreal archives here.
    let localization = match read_localization() {
        Ok(cached) if source.validate_cached_export(&cached, "localization", &resource).is_ok() => cached,
        _ => {
            source.write_inventory(extracted, &std::sync::atomic::AtomicBool::new(false))?;
            read_localization().map_err(|e| format!("Unreal localization export unreadable: {e}"))?
        }
    };
    source.validate_cached_export(&localization, "localization", &resource)?;
    if localization["payload"]["adapter"] != "bethesda-unreal-localization-v1" {
        return Err("Unsupported source localization adapter".into());
    }
    let strings = serde_json::from_value(localization["payload"]["strings"].clone()).map_err(|e| format!("Invalid source localization: {e}"))?;
    let parent = output.parent().ok_or("Source snapshot output needs a parent directory")?;
    crate::util::named_fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let stage = tempfile::Builder::new().prefix(".bacup-source-").tempdir_in(parent).map_err(|e| e.to_string())?;
    let report = conversion_native::merge_sources::winning::assemble(plugins, &stage.path().join(name), &strings)
        .map_err(|e| e.to_string())?;
    let report_file = crate::util::named_fs::create(stage.path().join("provenance.json")).map_err(|e| e.to_string())?;
    let mut writer = std::io::BufWriter::new(report_file);
    serde_json::to_writer(&mut writer, &report).map_err(|e| e.to_string())?;
    std::io::Write::flush(&mut writer).map_err(|e| e.to_string())?;
    drop(writer);
    crate::util::named_fs::rename(stage.path(), output).map_err(|e| e.to_string())?;
    Ok(output.join(name))
}

pub fn world_plan_run(args: &clap::ArgMatches) -> i32 {
    let path = |name: &str| args.get_one::<std::path::PathBuf>(name).expect("required CLI path").as_path();
    match plan_world(&AppPaths::discover(), path("install"), path("usmap"), path("plugin"), path("form-index"), path("transform"), path("output"), &AtomicBool::new(false)) {
        Ok(plan) => {
            println!("Planned {} models, {} materials and {} terrain worlds; {} coverage issues. See {}.", plan.manifest.meshes.len(), plan.manifest.materials.len(), plan.manifest.terrain.len(), plan.coverage.issues.len(), path("output").join("world_asset_plan.json").display());
            if plan.require_model_coverage().is_ok() { 0 } else { 1 }
        }
        Err(error) => { eprintln!("Unreal world plan failed: {error}"); 1 }
    }
}

pub fn cli_command() -> clap::Command {
    let mut command = clap::Command::new("unreal-import")
        .about("Import an experimental static-mesh/PBR sample from a Bethesda Unreal installation");
    for (name, help) in [
        ("manifest", "Schema-1 asset import manifest"),
        ("install", "Source game installation root"),
        ("usmap", "Matching Unreal .usmap"),
        ("output", "New mod directory; no deployment or overwrite"),
    ] {
        command = command.arg(clap::Arg::new(name).long(name).required(true).value_parser(clap::value_parser!(std::path::PathBuf)).help(help));
    }
    command
}

pub fn cli_run(args: &clap::ArgMatches) -> i32 {
    let path = |name: &str| args.get_one::<std::path::PathBuf>(name).expect("required CLI path").as_path();
    match import_assets(&AppPaths::discover(), path("manifest"), path("install"), path("usmap"), path("output"), &AtomicBool::new(false)) {
        Ok(count) => {
            println!("Imported {count} experimental assets to {}. No plugin or deployment; see unreal_import.json.", path("output").display());
            0
        }
        Err(error) => { eprintln!("Unreal import failed: {error}"); 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conversion_native::phase::unreal_materials::MaterialImport;

    #[test]
    fn preview_preserves_script_source_without_claiming_runtime_conversion() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let plugin = Plugin::from_records("AltarESPMain.esp", &["Oblivion.esm"], &[
            Rec { sig:*b"SCPT", form_id:0x800, flags:0, version_control:0, form_version:0, version2:0,
                subs:vec![Sub { sig:*b"EDID", data:b"../../unsafe\0".to_vec() },
                    Sub { sig:*b"SCTX", data:b"scn Test\nBegin GameMode\nEnd\0".to_vec() }] },
            Rec { sig:*b"SCPT", form_id:0x01000801, flags:0, version_control:0, form_version:0, version2:0, subs:vec![] },
            Rec { sig:*b"SCPT", form_id:0x802, flags:0x20, version_control:0, form_version:0, version2:0, subs:vec![] },
        ]).unwrap();
        let input = temp.path().join("AltarESPMain.esp");
        std::fs::write(&input, plugin.bytes()).unwrap();
        let output = temp.path().join("scripts");
        assert_eq!(preserve_preview_scripts(&input, &output).unwrap(), 2);
        assert_eq!(source_vfs::read(output.join("00000800.txt")).unwrap(), b"scn Test\nBegin GameMode\nEnd");
        let manifest: serde_json::Value = serde_json::from_slice(&source_vfs::read(output.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["status"], "source-only");
        assert_eq!(manifest["scripts"][0]["source_form"], "000800:Oblivion.esm");
        assert_eq!(manifest["scripts"][1]["source_form"], "000801:AltarESPMain.esp");
        assert_eq!(manifest["scripts"][1]["source_file"], serde_json::Value::Null);
        assert!(!output.join("01000801.txt").exists());
    }

    #[test]
    fn validates_manifest_before_creating_output() {
        let mut manifest = ImportManifest { schema: 1, source_game: "oblivionremastered".into(),
            terrain:vec![],target_plugin:None,
            materials: vec![MaterialImport { package: "/Game/Material".into(), prefix: "B21_ImperialCity/test".into(), recipe: "oblivion-base-nnrm-v1".into() }],
            meshes: vec![serde_json::from_value(serde_json::json!({ "package":"/Game/Mesh", "prefix":"B21_ImperialCity/test", "scale":[1,1,1], "offset":[0,0,0] })).unwrap()] };
        assert!(manifest.validate().is_ok());
        manifest.meshes.push(manifest.meshes[0].clone());
        assert!(manifest.validate().unwrap_err().contains("Duplicate mesh"));
        manifest.meshes.pop();
        manifest.materials[0].prefix = "../outside".into();
        assert!(manifest.validate().is_err());
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("manifest.json");
        std::fs::write(&file, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let output = temp.path().join("mod");
        assert!(import_assets(&AppPaths::discover(), &file, temp.path(), Path::new("missing"), &output, &AtomicBool::new(false)).is_err());
        assert!(!output.exists());
    }

    #[test]
    fn terrain_manifest_requires_world_identity_and_rejects_ambiguous_cells() {
        let mut manifest: ImportManifest = serde_json::from_value(serde_json::json!({
            "schema":1,"source_game":"oblivionremastered","materials":[],"meshes":[],
            "terrain":[{"worldspace":"Tamriel","packages":["/Game/Maps/Tile"],"cells":[[0,0]],
                "unreal_to_target":[[1,0,0,0],[0,-1,0,0],[0,0,1,0]]}]
        })).unwrap();
        assert!(manifest.validate().unwrap_err().contains("plugin filename"));
        manifest.target_plugin=Some("B21_ImperialCity.esm".into());
        assert!(manifest.validate().is_ok());
        manifest.terrain[0].cells.push([0,0]);
        assert!(manifest.validate().is_err());
        manifest.terrain[0].cells.pop();
        manifest.target_plugin=Some("../B21_ImperialCity.esm".into());
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn terrain_companions_remain_loose_when_packing_other_assets() {
        let output=tempfile::tempdir().unwrap();
        for path in ["Terrain/Tamriel.btd4","Terrain/Tamriel.uterrain","Terrain/Tamriel/textures/ground.dds","data/Meshes/test.nif"] {
            let path=output.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path,b"fixture").unwrap();
        }
        let packed=crate::unified::pack::inventory_packable_entries(output.path()).unwrap();
        assert_eq!(packed.len(),1);
        assert_eq!(packed[0].relative_path.to_ascii_lowercase(),"meshes/test.nif");
    }

    #[test]
    fn planned_import_rejects_empty_or_cancelled_bindings_before_writing() {
        let temp = tempfile::tempdir().unwrap();
        let source = UnrealSource { game_id:"oblivionremastered".into(), paks:temp.path().join("paks"),
            usmap:temp.path().join("missing.usmap"), engine:"GAME_UE5_3".into(), exporter:temp.path().join("missing.exe") };
        let mut manifest = ImportManifest { schema:1, source_game:source.game_id.clone(), materials:vec![], meshes:vec![],terrain:vec![],target_plugin:None };
        let output = temp.path().join("output");
        assert!(import_manifest_assets(&source, &manifest, &Default::default(), &output, &AtomicBool::new(false)).is_err());
        manifest.meshes.push(serde_json::from_value(serde_json::json!({"package":"/Game/Mesh", "prefix":"B21_ImperialCity/test", "scale":[1,1,1], "offset":[0,0,0]})).unwrap());
        assert_eq!(import_manifest_assets(&source, &manifest, &Default::default(), &output, &AtomicBool::new(true)).unwrap_err(), "cancelled");
        assert!(!output.exists());
    }

    #[test]
    fn master_lineage_loads_dependencies_once_and_rejects_cancellation() {
        let temp = tempfile::tempdir().unwrap();
        let write = |name: &str, masters: &[&str]| {
            let path = temp.path().join(name);
            let plugin = conv_core::plugin::Plugin::from_records(name, masters, &[]).unwrap();
            std::fs::write(&path, plugin.bytes()).unwrap();
            path
        };
        let base = write("Oblivion.esm", &[]);
        let dlc = write("DLC.esp", &["Oblivion.esm"]);
        let altar = write("AltarESPMain.esp", &["Oblivion.esm", "DLC.esp"]);
        assert_eq!(source_plugin_lineage(&altar, &AtomicBool::new(false)).unwrap(), vec![base, dlc, altar.clone()]);
        assert_eq!(source_plugin_lineage(&altar, &AtomicBool::new(true)).unwrap_err(), "cancelled");
        let cyclic = write("Cycle.esp", &["Cycle.esp"]);
        assert!(source_plugin_lineage(&cyclic, &AtomicBool::new(false)).unwrap_err().contains("Cyclic"));
    }

    #[test]
    fn winning_snapshot_exports_a_missing_index_and_fails_without_output_when_unreal_inputs_are_missing() {
        let temp = tempfile::tempdir().unwrap();
        let source = UnrealSource { game_id:"oblivionremastered".into(), paks:temp.path().join("paks"),
            usmap:temp.path().join("missing.usmap"), engine:"GAME_UE5_3".into(), exporter:temp.path().join("missing.exe") };
        let output = temp.path().join("snapshot");
        let plugin = temp.path().join("source/AltarESPMain.esp");
        assert!(prepare_source_snapshot(&source, &[], temp.path(), &output).unwrap_err().contains("empty"));
        assert!(prepare_source_snapshot(&source, &[plugin], temp.path(), &output).unwrap_err().contains("Missing Unreal archive directory"));
        assert!(!output.exists());
    }

    #[test]
    #[ignore = "requires installed Oblivion Remastered, its matching usmap and the built Unreal reader"]
    fn installed_remaster_winning_snapshot_resolves_source_text_and_overrides() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let install = std::path::PathBuf::from(std::env::var_os("OBLIVION_REMASTERED_CONTENT").unwrap_or_else(|| "C:/Games/Oblivion Remastered/OblivionRemastered/Content".into()));
        let source = UnrealSource {
            game_id:"oblivionremastered".into(), paks:install.join("Paks"), engine:"GAME_UE5_3".into(),
            usmap:std::env::var("OBLIVION_REMASTERED_USMAP").expect("set OBLIVION_REMASTERED_USMAP to the game's .usmap").into(),
            exporter:AppPaths::new(&workspace).unreal_exporter(),
        };
        // An empty index folder, as when the archives are read in place: the snapshot exports the index itself.
        let proof = tempfile::tempdir_in(workspace.join("tmp/imperialcity")).unwrap();
        let paths = source_plugin_lineage(&install.join("Dev/ObvData/Data/AltarESPMain.esp"), &AtomicBool::new(false)).unwrap();
        let snapshot = prepare_source_snapshot(&source, &paths, proof.path(), &proof.path().join("snapshot")).unwrap();
        assert!(proof.path().join("unreal_localization.json").is_file() && proof.path().join("unreal_bindings.json").is_file());
        let plugin = conv_core::plugin::Plugin::open(&snapshot).unwrap();
        let book = plugin.read(0x024550).unwrap();
        assert_eq!(book.first(b"FULL"), Some(b"Biography of Barenziah, v1\0".as_slice()));
        assert!(book.first(b"DESC").unwrap().len() > 3000);
        assert!(!book.first(b"DESC").unwrap().starts_with(b"LOC_"));
        let altar = conv_core::plugin::Plugin::open(paths.last().unwrap()).unwrap();
        assert_eq!(plugin.read(0x006B96).unwrap().first(b"DATA"), altar.read(0x006B96).unwrap().first(b"DATA"));
        assert_eq!(plugin.read(0x006B96).unwrap().first(b"XSCL"), altar.read(0x006B96).unwrap().first(b"XSCL"));
        println!("Verified winning source snapshot: {}", proof.keep().display());
    }
    #[test]
    #[ignore="requires installed remaster plugins and a complete landscape catalog"]
    fn installed_all_world_terrain_coverage() {
        let plugin=std::env::var("MK_TERRAIN_SOURCE_PLUGIN").unwrap();
        let catalog=std::env::var("MK_TERRAIN_CATALOG").unwrap();
        let output=std::env::var("MK_TERRAIN_COVERAGE_REPORT").unwrap();
        let cancel=AtomicBool::new(false);
        let paths=source_plugin_lineage(Path::new(&plugin),&cancel).unwrap();
        let plugins:Vec<_>=paths.iter().map(|p|conv_core::plugin::Plugin::open(p).unwrap()).collect();
        let catalog=serde_json::from_slice(&source_vfs::read(catalog).unwrap()).unwrap();
        let scale=800.0/1143.0;
        let mut plan=conversion_native::unreal_plan::terrain::plan(&plugins,&catalog,[[scale,0.0,0.0,0.0],[0.0,-scale,0.0,0.0],[0.0,0.0,scale,0.0]],&cancel).unwrap();
        let grass = conversion_native::unreal_plan::terrain::grass_meshes(&catalog,"B21_ImperialCity",[scale,-scale,scale]).unwrap();
        assert!(grass.meshes.len()>=100);
        assert!(grass.bindings.len()>=250);
        println!("Grass: {} mesh/material variants, {} variety bindings", grass.meshes.len(), grass.bindings.len());
        plan.coverage.grass_meshes = grass.bindings;
        assert!(plan.coverage.worlds.len()>=84);
        assert!(plan.coverage.worlds.iter().any(|w|w.editor_id=="Tamriel" && w.catalog_covered_cells>0));
        std::fs::write(output,serde_json::to_vec_pretty(&serde_json::json!({"coverage":plan.coverage,"imports":plan.imports,"issues":plan.issues})).unwrap()).unwrap();
    }
}
