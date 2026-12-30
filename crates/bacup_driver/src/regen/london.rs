//! folon:fo4 (London Immigration): London's plugin with every Fallout4.esm override cloned or dropped, its pad as a
//! FusionFramework Pip-Boy model, FusionMap packs, scripts and FusionFramework catalogs, then its archives repacked with
//! no file on a Fallout 4 path and every use pointed at the moved copies. Shared by `bacup-regen` and the app.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use bsarchive_native::archive_api::ArchiveReader;
use bsarchive_native::fo4::Version;
use bsarchive_native::incremental::{CompressionSettings, Fo4WriterKind, IncrementalFo4Writer, PreparedIncrementalFo4Entry};
use conv_core::converter_ids::ConverterIds;
use conversion_native::decouple::DecoupleReport;
use conversion_native::london_assets::records::{Files, RecordReport};
use conversion_native::london_assets::{self as assets, Fate, LondonArchives, Rewriter, VanillaFiles};
use conversion_native::london_pad;
use conversion_native::london_scripts;
use conversion_native::london_voices;
use conversion_native::target_assets::TargetAssetStore;
use esp_authoring_core::plugin_api::{LoadOptions, Plugin};
use mk_build::archive_plan::{ArchiveEntry, plan_archive_outputs};
use rayon::prelude::*;
use serde_json::{Value, json};

use crate::api::{LogLevel, PairId, PhaseProgress, PhaseStatus};
use crate::model::source_pairs::get_pair;
use crate::regen::backend::NativeRegenBackend;
use crate::regen::{Ba2Mode, RegenError, RegenOptions, RegenPaths, RegenResult};
use crate::tales_ui::pipboy2000_anim_text::{DataSource, emit_subgraph};
use crate::unified::Runner;
use crate::unified::post::legacy_pipboy::{CATALOG_ROOT, edit_written_plugin};
use crate::unified::post::plugin_finalize::check_unique_form_ids;
use crate::util::timing_report::TimingReport;

const EID_PREFIX: &str = "FOLON_";
/// Payload read and prepared at once while packing, so memory stays flat whatever the archive size.
const PACK_BATCH_BYTES: u64 = 512 << 20;
/// Scene fragments the companion (B21_LondonImmigration) ships fixed: London's own copies never ship.
const COMPANION_SCRIPTS: [&str; 2] = [
    "scripts/fragments/scenes/sf_folon_workplaycomscene_012e51d3.pex",
    "scripts/fragments/scenes/sf_folon_workshoprecsheff_012e51d1.pex",
];

/// London's changed copy of a Fallout 4 file is only recognized by reading Fallout 4's own: with one of its archives
/// unread, London's menus would pass as London-only files and ship over Fallout 4's.
fn require_fallout4_files(fo4: &TargetAssetStore) -> Result<(), RegenError> {
    let unread = if !fo4.warnings().is_empty() {
        fo4.warnings().join("; ")
    } else if fo4.size("interface/hudmenu.swf").is_none() {
        "Fallout4 - Interface.ba2 is missing".to_string()
    } else {
        return Ok(());
    };
    Err(RegenError::Invalid(format!(
        "Fallout 4's own files could not all be read ({unread}). Have Steam or GOG verify Fallout 4's files, then convert London again."
    )))
}

/// Its caller deploys the companion B21_LondonImmigration (new game start, runtime additions) afterwards.
pub fn run(paths: &RegenPaths, options: &RegenOptions, runner: &Runner) -> Result<RegenResult, RegenError> {
    let started = Instant::now();
    let mut timing = TimingReport::new();
    let mut paths = paths.clone();
    if paths.target_archives.0.is_none() {
        paths.mount_target_archives()?;
    }
    let paths = &paths;
    if let Some(fo4) = &paths.target_archives.0 {
        require_fallout4_files(fo4)?;
    }
    let plugin = get_pair(PairId::FolonFo4).output_plugin_name();
    let stem = plugin.trim_end_matches(".esm");
    let data = paths.output_root.join("data");
    let debug = paths.output_root.join("debug");
    // a cold run starts without the last run's loose files and archives: everything below data/ is packed
    if data.exists() {
        crate::util::named_fs::remove_dir_all(&data)?;
    }
    remove_archives(&paths.output_root, stem)?;
    crate::util::named_fs::create_dir_all(&data)?;
    crate::util::named_fs::create_dir_all(&debug)?;
    let mut ids = ConverterIds::shipped(plugin);
    let mut report = phase(runner, &mut timing, "Decouple London", plugin, || {
        let fallout4 = open_fallout4(paths)?;
        let report = conversion_native::decouple::decouple_plugin(&paths.source_data_dir.join(plugin), &fallout4, &data.join(plugin), EID_PREFIX, &mut ids)
            .map_err(RegenError::Native)?;
        let text = serde_json::to_string_pretty(&report).map_err(|e| RegenError::Invalid(e.to_string()))?;
        crate::util::named_fs::write(debug.join("decouple_report.json"), text)?;
        Ok(report)
    })?;
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "decoupled {plugin}: {} overrides cloned, {} dropped, {} FormIDs rewritten -> {}",
            report.cloned.values().sum::<usize>(),
            report.dropped.values().sum::<usize>(),
            report.form_ids_rewritten,
            data.join(plugin).display()
        ),
    );
    let (summary, pad_forms) = phase(runner, &mut timing, "London Pip-Boy model", london_pad::MODEL_NAME, || pad(paths, plugin, &report, &mut ids))?;
    runner.emit_log(LogLevel::Info, &summary);
    let maps = phase(runner, &mut timing, "London map packs", "FusionMap", || {
        super::london_map::write_packs(&data.join(plugin), &paths.source_data_dir, &paths.output_root).map_err(RegenError::Native)
    })?;
    runner.emit_log(LogLevel::Info, &maps);
    let (summary, not_from_archives) = phase(runner, &mut timing, "London scripts", "scripts", || scripts(paths, plugin, &report, pad_forms))?;
    runner.emit_log(LogLevel::Info, &summary);
    phase(runner, &mut timing, "London catalogs", "FusionFramework", || super::london_catalogs::write(paths, runner))?;
    let summary = assets(paths, options, runner, &mut timing, plugin, &mut report, &not_from_archives, &mut ids)?;
    runner.emit_log(LogLevel::Info, &summary);
    check_written_plugin(&paths.output_root)?;
    conversion_native::window_ids::write_run_ids(&paths.output_root, &ids)?;
    let mut deployed = false;
    if options.deploy {
        let deploy_started = Instant::now();
        deploy_checked(paths, options, runner)?;
        timing.record("deploy", deploy_started.elapsed().as_secs_f64(), &[]);
        deployed = true;
    }
    if let Some(dir) = &paths.diagnostics_root {
        timing.write_json(&dir.join("conversion_timing.json"), Some(started.elapsed().as_secs_f64()))?;
    }
    Ok(RegenResult {
        exit_code: 0,
        output_root: paths.output_root.clone(),
        elapsed_seconds: started.elapsed().as_secs_f64(),
        deployed,
        failures: Vec::new(),
        warnings: vec![format!("{plugin}: the creature sounds London's behavior graphs name play Fallout 4's")],
    })
}

/// The archives are London's own repack, so they are copied as they are, never repacked from `data/`.
pub fn deploy(paths: &RegenPaths, options: &RegenOptions, runner: &Runner) -> Result<RegenResult, RegenError> {
    check_written_plugin(&paths.output_root)?;
    deploy_checked(paths, options, runner)
}

fn check_written_plugin(output_root: &Path) -> Result<(), RegenError> {
    Ok(check_unique_form_ids(&output_root.join(get_pair(PairId::FolonFo4).output_plugin_name()))?)
}

fn deploy_checked(paths: &RegenPaths, options: &RegenOptions, runner: &Runner) -> Result<RegenResult, RegenError> {
    let plugin = get_pair(PairId::FolonFo4).output_plugin_name().to_owned();
    crate::regen::deploy::deploy_existing(paths, Some(vec![plugin]), options.update_runtime_ini, None, None, Some(runner), &NativeRegenBackend::default())
}

fn json_text(value: &impl serde::Serialize) -> Result<String, RegenError> {
    serde_json::to_string_pretty(value).map_err(|e| RegenError::Invalid(e.to_string()))
}

fn phase<T>(runner: &Runner, timing: &mut TimingReport, name: &str, item: &str, work: impl FnOnce() -> Result<T, RegenError>) -> Result<T, RegenError> {
    let started = Instant::now();
    let mut phase = PhaseProgress {
        phase_name: name.into(),
        total_items: 1,
        current_item: item.into(),
        status: PhaseStatus::Running,
        ..Default::default()
    };
    runner.emit_phase_start(&phase);
    let result = work();
    phase.elapsed_seconds = Some(started.elapsed().as_secs_f64());
    phase.completed_items = u64::from(result.is_ok());
    phase.status = if result.is_ok() { PhaseStatus::Completed } else { PhaseStatus::Error };
    phase.error = result.as_ref().err().map(ToString::to_string);
    runner.emit_phase_complete(&phase);
    timing.record(name, started.elapsed().as_secs_f64(), &[]);
    result
}

fn pool<T: Send>(options: &RegenOptions, work: impl FnOnce() -> Result<T, RegenError> + Send) -> Result<T, RegenError> {
    mk_core::worker_pool::install(options.asset_workers.or(options.workers), work).map_err(|e| RegenError::Native(format!("worker pool: {e}")))?
}

fn remove_archives(dir: &Path, stem: &str) -> Result<(), RegenError> {
    let prefix = format!("{} - ", stem.to_ascii_lowercase());
    let Ok(listing) = std::fs::read_dir(dir) else { return Ok(()) };
    for entry in listing.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with(&prefix) && name.ends_with(".ba2") {
            crate::util::named_fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn loose_files(dir: &Path) -> Result<Vec<PathBuf>, RegenError> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in crate::util::named_fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_dir() { pending.push(path) } else { found.push(path) }
        }
    }
    found.sort();
    Ok(found)
}

fn open_fallout4(paths: &RegenPaths) -> Result<Plugin, RegenError> {
    Plugin::load(&paths.target_data_dir.join("Fallout4.esm"), &LoadOptions { game: Some("fo4".into()), lazy_index: true, ..Default::default() })
        .map_err(|e| RegenError::Native(e.to_string()))
}

fn open(archives: &[PathBuf]) -> Result<Vec<ArchiveReader>, RegenError> {
    archives.iter().map(|path| ArchiveReader::open(path).map_err(|e| RegenError::Native(format!("{}: {e}", path.display())))).collect()
}

/// Returns the summary line and the records it added.
fn pad(paths: &RegenPaths, plugin: &str, report: &DecoupleReport, ids: &mut ConverterIds) -> Result<(String, london_pad::PadForms), RegenError> {
    let data = paths.output_root.join("data");
    let fo4 = &paths.target_data_dir;
    let addon = report
        .clones
        .get("01ED3D:Fallout4.esm")
        .and_then(|(clone, _)| london_pad::object_id(clone))
        .ok_or_else(|| RegenError::NotFound("London's PipboyAA override (01ED3D:Fallout4.esm) was not cloned".into()))?;
    let mut london: Vec<PathBuf> = crate::util::named_fs::read_dir(&paths.source_data_dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("LondonWorldSpace - ") && n.ends_with(".ba2")))
        .collect();
    london.sort();
    let animations = fo4.join("Fallout4 - Animations.ba2");
    let moved = london_pad::relocate_assets(&open(&london)?, &open(&[animations.clone(), fo4.join("Fallout4 - Meshes.ba2")])?, &data)
        .map_err(RegenError::Native)?;
    let template = Plugin::load(&fo4.join("Fallout4.esm"), &LoadOptions { game: Some("fo4".into()), lazy_index: true, ..Default::default() })
        .and_then(|fallout4| fallout4.read_authoring_record(london_pad::HUMAN_RACE_SUBGRAPH_DATA, false))
        .map_err(|e| RegenError::Native(e.to_string()))?
        .ok_or_else(|| RegenError::NotFound("Fallout4.esm has no HumanRaceSubGraphData (166729)".into()))?;
    let moved_keys: HashSet<String> = moved.iter().cloned().collect();
    let forms = edit_written_plugin(&data.join(plugin), |plugin| {
        london_pad::add_records(plugin, addon, &moved_keys, &template, ids)
    })?;
    let catalog = paths.output_root.join(CATALOG_ROOT).join(format!("{plugin}.json"));
    crate::util::named_fs::create_dir_all(catalog.parent().unwrap_or(&paths.output_root))?;
    let text = serde_json::to_string_pretty(&london_pad::catalog(plugin, &forms)).map_err(|e| RegenError::Invalid(e.to_string()))?;
    crate::util::named_fs::write(&catalog, text + "\n")?;
    let source = DataSource::new(Some(&data), &[animations]).map_err(|e| RegenError::Invalid(e.to_string()))?;
    let anim_text = emit_subgraph(&paths.output_root, london_pad::arm_subgraph(), &source, &mut |_| {})
        .map_err(|e| RegenError::Invalid(format!("London arm AnimTextData: {e}")))?;
    let summary = format!(
        "{}: {} pad file(s) relocated under meshes/{}, ARMA {addon:06X}, model mod {:06X}, actor keyword {:06X}, race {:06X}, \
         {} AnimTextData file(s) for subgraph {}, catalog {}",
        london_pad::MODEL_NAME,
        moved.len(),
        london_pad::PREFIX,
        forms.model_mod,
        forms.actor_keyword,
        forms.race,
        anim_text.len(),
        london_pad::arm_subgraph().id(),
        catalog.display()
    );
    Ok((summary, forms))
}

/// Moves London's changed vanilla scripts into `FOLON:` on the decoupled plugin and writes the rebuilt `.pex` loose
/// below `data/scripts` for the archive packer. The report goes to `debug/london_scripts.json`. Returns the summary
/// line and the files London's archives must not ship.
fn scripts(paths: &RegenPaths, plugin: &str, report: &DecoupleReport, pad_forms: london_pad::PadForms) -> Result<(String, Vec<String>), RegenError> {
    let ba2s = |dir: &Path, keep: fn(&str) -> bool| -> Result<Vec<PathBuf>, RegenError> {
        let mut found: Vec<PathBuf> = crate::util::named_fs::read_dir(dir)?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().ends_with(".ba2") && keep(n)))
            .collect();
        found.sort();
        Ok(found)
    };
    let london = open(&ba2s(&paths.source_data_dir, |name| name.starts_with("LondonWorldSpace - "))?)?;
    let vanilla = open(&ba2s(&paths.target_data_dir, |name| {
        name.eq_ignore_ascii_case("Fallout4 - Misc.ba2") || (name.starts_with("DLC") && name.ends_with(" - Main.ba2"))
    })?)?;
    let data = paths.output_root.join("data");
    let debug = paths.output_root.join("debug");
    let scripts = edit_written_plugin(&data.join(plugin), |plugin| {
        london_scripts::convert(plugin, &london, &vanilla, &report.clones, pad_forms, &data, &debug.join("london_scripts"))
    })?;
    let text = serde_json::to_string_pretty(&scripts).map_err(|e| RegenError::Invalid(e.to_string()))?;
    crate::util::named_fs::write(debug.join("london_scripts.json"), text + "\n")?;
    let summary = format!(
        "London scripts: {} F4SE copies and {} unchanged vanilla names dropped, {} changed ones no London record attaches dropped, \
         {} moved into {}: ({} changed by London), {} of London's own recompiled, {} .pex written below {}",
        scripts.f4se.len(),
        scripts.unchanged.len(),
        scripts.dropped.len(),
        scripts.moved.len(),
        london_scripts::NAMESPACE,
        scripts.moved.values().filter(|moved| moved.changed).count(),
        scripts.recompiled.len(),
        scripts.written.len(),
        data.display()
    );
    Ok((summary, scripts.not_from_archives))
}

/// The asset stage, after the scripts stage (it packs the `.pex` that stage wrote below `data/`): classifies London's
/// files against Fallout 4's archives, clones the vanilla records whose files moved, points the plugin at the moved
/// copies and moves it to the output root, then packs `<stem> - *.ba2` there with no file on a Fallout 4 path.
/// `not_from_archives` are the scripts stage's archive members that never ship. Returns the summary line.
fn assets(
    paths: &RegenPaths,
    options: &RegenOptions,
    runner: &Runner,
    timing: &mut TimingReport,
    plugin: &str,
    decoupled: &mut DecoupleReport,
    not_from_archives: &[String],
    ids: &mut ConverterIds,
) -> Result<String, RegenError> {
    let fo4 = paths.target_archives.0.clone().ok_or_else(|| RegenError::NotFound("Fallout 4's archives are not mounted".into()))?;
    let stem = plugin.trim_end_matches(".esm");
    let data = paths.output_root.join("data");
    let debug = paths.output_root.join("debug");

    let (london, mut fates) = phase(runner, timing, "Classify London's files", stem, || {
        pool(options, || {
            let archives = LondonArchives::open(&paths.source_data_dir, stem).map_err(RegenError::Native)?;
            let fates = assets::classify(&archives, fo4.as_ref()).map_err(RegenError::Native)?;
            Ok((archives, fates))
        })
    })?;
    let mut map: assets::RelocationMap = london
        .files
        .iter()
        .zip(&fates)
        .filter_map(|(file, fate)| match fate {
            Fate::Relocate(new_key) => Some((file.key.clone(), new_key.clone())),
            _ => None,
        })
        .collect();
    let scan = phase(runner, timing, "Find vanilla materials naming moved textures", "materials", || {
        pool(options, || assets::scan_materials(fo4.as_ref(), &london, &fates, &map).map_err(RegenError::Native))
    })?;
    map.extend(scan.copies.iter().map(|key| (key.clone(), assets::relocated(key))));
    let nodes = conv_core::plugin::Plugin::open(&data.join(plugin)).map_err(|e| RegenError::Invalid(e.to_string()))?;
    let nodes = assets::addon_nodes(&nodes).map_err(RegenError::Native)?;
    let rewriter = Rewriter::new(map).with_addon_nodes(nodes);

    let fallout4 = open_fallout4(paths)?;
    let mut files = Files::new(&rewriter, fo4.as_ref(), &london, &fates, &scan.direct_textures);
    let earlier = assets::clone_ids(&decoupled.clones);
    let (cloned, records, guard) = phase(runner, timing, "Point London's records at the moved files", plugin, || {
        pool(options, || {
            Ok(edit_written_plugin(&data.join(plugin), |london_plugin| {
                let (injected, by_sig) = files.inject(london_plugin, &fallout4, &earlier)?;
                let cloned = conversion_native::decouple::decouple(london_plugin, plugin, EID_PREFIX, &injected.into_iter().collect(), ids)?;
                let mut records = files.repoint(london_plugin, &fallout4, ids)?;
                records.injected = by_sig;
                let mut all_clones = earlier.clone();
                all_clones.extend(assets::clone_ids(&cloned.clones));
                let recordings = assets::voice_recordings(fo4.as_ref(), &london, &all_clones, plugin);
                let recorded = |id: u32| recordings.get(&(id & 0x00FF_FFFF)).cloned().unwrap_or_default();
                let voices = london_voices::master_voices(&fallout4)?;
                let guard = london_voices::guard(london_plugin, &recorded, &voices, all_clones.get(&0x01_3746).copied(), ids)?;
                Ok((cloned, records, guard))
            })?)
        })
    })?;
    drop(files);
    let saved = paths.output_root.join(plugin);
    crate::util::named_fs::rename(data.join(plugin), &saved)?;
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "{} vanilla records cloned for moved files, {} records repointed, {} material swaps added -> {}",
            cloned.asset_cloned.values().sum::<usize>(),
            records.records_changed,
            records.swaps_added,
            saved.display()
        ),
    );
    runner.emit_log(
        LogLevel::Info,
        &format!("{} London lines a Commonwealth speaker could match now need a voice with a recording of them", guard.guarded.values().sum::<usize>()),
    );
    crate::util::named_fs::write(debug.join("london_voice_guard.json"), json_text(&guard)?)?;
    decoupled.asset_cloned = cloned.asset_cloned;
    decoupled.clones.extend(cloned.clones);
    decoupled.form_ids_rewritten += cloned.form_ids_rewritten;
    crate::util::named_fs::write(debug.join("decouple_report.json"), json_text(decoupled)?)?;
    super::london_catalogs::write_form_lists(paths, &saved, &fallout4, &decoupled.clones, runner)?;
    drop(fallout4);

    // FaceGen and voices keyed by a cloned record's FormID move with it; the files then name the moved FaceGen
    let clones = assets::clone_ids(&decoupled.clones);
    assets::assign_keyed(&london, &mut fates, &clones, plugin);
    let keyed_copies = assets::clone_copies(fo4.as_ref(), &london, &fates, &clones, plugin);
    let mut map = rewriter.map().clone();
    let nodes = rewriter.addon_nodes().clone();
    drop(rewriter);
    for (file, fate) in london.files.iter().zip(&fates) {
        if let Fate::Relocate(new_key) = fate {
            map.entry(file.key.clone()).or_insert_with(|| new_key.clone());
        }
    }
    map.extend(keyed_copies.iter().cloned());
    let (moved_videos, copied_videos) =
        phase(runner, timing, "Copy London's videos", "Video", || videos(&paths.source_data_dir, &paths.target_data_dir, &data))?;
    runner.emit_log(LogLevel::Info, &format!("{copied_videos} London videos copied loose, {} of them below Video/FOLON", moved_videos.len()));
    map.extend(moved_videos);
    // XDI reads Data/XDI/*.ini from disk; without London's, its scenes never see the chosen option and loop
    let xdi_ini = paths.source_data_dir.join("XDI").join(format!("{plugin}.ini"));
    if xdi_ini.is_file() {
        crate::util::named_fs::create_dir_all(data.join("XDI"))?;
        crate::util::named_fs::write(data.join("XDI").join(format!("{plugin}.ini")), public_xdi_ini(&crate::util::named_fs::read_to_string(&xdi_ini)?))?;
    }
    let rewriter = Rewriter::new(map).with_addon_nodes(nodes);
    let moved_files_only = Rewriter::new(rewriter.map().clone());

    let not_shipped: HashSet<String> = not_from_archives
        .iter()
        .filter_map(|name| assets::asset_key(name).map(|(key, _)| key))
        .chain(COMPANION_SCRIPTS.iter().map(|key| (*key).to_owned()))
        .collect();
    let mut entries: BTreeMap<String, Source> = BTreeMap::new();
    for (index, (file, fate)) in london.files.iter().zip(&fates).enumerate() {
        if not_shipped.contains(&file.key) {
            continue;
        }
        match fate {
            Fate::Ship => entries.insert(file.key.clone(), Source::London(index)),
            Fate::Relocate(new_key) => entries.insert(new_key.clone(), Source::London(index)),
            _ => None,
        };
    }
    for (vanilla, new_key) in scan.copies.iter().map(|key| (key.clone(), assets::relocated(key))).chain(records.nif_copies.iter().cloned()).chain(keyed_copies.iter().cloned()) {
        entries.insert(new_key, Source::Vanilla(vanilla));
    }
    let cuts = phase(runner, timing, "Cut London's drivable vehicles", "B21_Vehicles", || {
        assets::cut_vehicles(&london, &data, options.asset_workers.or(options.workers)).map_err(RegenError::Native)
    })?;
    for (warning, line) in cuts {
        runner.emit_log(if warning { LogLevel::Warn } else { LogLevel::Info }, &line);
    }
    let cuts = phase(runner, timing, "Cut London's destructible pieces", "B21_DestructibleWorld", || {
        assets::cut_destructible(&london, &fates, &data, options.asset_workers.or(options.workers), plugin).map_err(RegenError::Native)
    })?;
    for (warning, line) in cuts {
        runner.emit_log(if warning { LogLevel::Warn } else { LogLevel::Info }, &line);
    }
    // the pad's files, the AnimTextData, the scripts stage's .pex and the vehicle cuts; the videos stay loose
    let mut loose = 0;
    for path in loose_files(&data)? {
        let key = path.strip_prefix(&data).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        if let Some((key, true)) = assets::asset_key(&key) {
            if !COMPANION_SCRIPTS.contains(&key.as_str()) && !key.starts_with("video/") && !key.starts_with("xdi/") {
                entries.insert(key, Source::Loose(path));
                loose += 1;
            }
        }
    }
    let on_vanilla_paths: Vec<&String> = entries.keys().filter(|key| fo4.size(key).is_some()).collect();
    if !on_vanilla_paths.is_empty() {
        return Err(RegenError::Invalid(format!(
            "{} output file(s) on Fallout 4 paths, e.g. {:?}",
            on_vanilla_paths.len(),
            &on_vanilla_paths[..on_vanilla_paths.len().min(5)]
        )));
    }
    let mut pack_stats = PackStats::default();
    let packed = phase(runner, timing, "Pack London's archives", stem, || {
        pool(options, || {
            let source = PackSource { london: &london, vanilla: fo4.as_ref(), rewriter: &rewriter, moved_files_only: &moved_files_only };
            pack(&paths.output_root, stem, &entries, &source, options, &mut pack_stats)
        })
    })?;
    for sidecar in mk_build::archive_plan::precombine_sidecar_names(plugin).iter().take(2) {
        let from = paths.source_data_dir.join(sidecar);
        if from.is_file() {
            crate::util::named_fs::copy(&from, paths.output_root.join(sidecar))?;
        }
    }

    let summary = summary(&london, &fates, &scan.copies, &keyed_copies, &records, &pack_stats, &packed, decoupled, not_shipped.len(), loose);
    crate::util::named_fs::write(debug.join("london_assets.json"), json_text(&summary)?)?;
    Ok(format!("London assets: {}", summary["counts"]))
}

/// London's own XDI.dll reads the section `[LondonWorldSpace]`; the public XDI reads `[XDI]` alone and skips any other file.
fn public_xdi_ini(london: &str) -> String {
    london.replacen("[LondonWorldSpace]", "[XDI]", 1)
}

/// London's videos, loose in its `Data/Video` (Bink plays loose files only; the deploy lists `data/Video` as always
/// loose): copied below `data/Video`, or below `data/Video/FOLON` where Fallout 4 has a file of that name, unless it
/// is byte for byte Fallout 4's. Returns the moved keys (`video/intro.bk2` -> `video/FOLON/intro.bk2`), for the
/// scripts that play them, and the number copied.
fn videos(source_data: &Path, fo4_data: &Path, data: &Path) -> Result<(Vec<(String, String)>, usize), RegenError> {
    let root = source_data.join("Video");
    if !root.is_dir() {
        return Ok((Vec::new(), 0));
    }
    let mut moved = Vec::new();
    let mut copied = 0;
    for path in loose_files(&root)? {
        let relative = path.strip_prefix(&root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        let vanilla = fo4_data.join("Video").join(&relative);
        let target = if vanilla.is_file() {
            if same_bytes(&path, &vanilla)? {
                continue;
            }
            let key = format!("video/{}", relative.to_ascii_lowercase());
            moved.push((key.clone(), assets::relocated(&key)));
            format!("{}/{relative}", london_pad::PREFIX)
        } else {
            relative
        };
        let to = data.join("Video").join(target);
        crate::util::named_fs::create_dir_all(to.parent().unwrap_or(data))?;
        crate::util::named_fs::copy(&path, &to)?;
        copied += 1;
    }
    Ok((moved, copied))
}

fn same_bytes(a: &Path, b: &Path) -> Result<bool, RegenError> {
    use std::io::Read;
    if crate::util::named_fs::metadata(a)?.len() != crate::util::named_fs::metadata(b)?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (std::io::BufReader::new(crate::util::named_fs::open(a)?), std::io::BufReader::new(crate::util::named_fs::open(b)?));
    let (mut left, mut right) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let read = a.read(&mut left)?;
        if read == 0 {
            return Ok(true);
        }
        b.read_exact(&mut right[..read])?;
        if left[..read] != right[..read] {
            return Ok(false);
        }
    }
}

enum Source {
    London(usize),
    Vanilla(String),
    Loose(PathBuf),
}

struct PackSource<'a> {
    london: &'a LondonArchives,
    vanilla: &'a TargetAssetStore,
    rewriter: &'a Rewriter,
    /// For Fallout 4's models: their addon nodes are Fallout 4's.
    moved_files_only: &'a Rewriter,
}

#[derive(Default)]
struct PackStats {
    raw_copies: usize,
    rewritten: BTreeMap<String, usize>,
    reencoded: usize,
}

impl PackSource<'_> {
    fn size(&self, source: &Source) -> Result<u64, String> {
        match source {
            Source::London(index) => Ok(self.london.files[*index].size),
            Source::Vanilla(key) => self.vanilla.size(key).ok_or_else(|| format!("Fallout 4 has no {key}")),
            Source::Loose(path) => std::fs::metadata(path).map(|meta| meta.len()).map_err(|e| format!("{}: {e}", path.display())),
        }
    }

    /// Chunks the stored copy takes; an estimate (4) for one that is encoded here.
    fn chunks(&self, source: &Source) -> u64 {
        match source {
            Source::London(index) => {
                let file = &self.london.files[*index];
                self.london.archive(file).chunk_count(file.entry).max(1) as u64
            }
            _ => 4,
        }
    }

    /// The entry for `key`: London's stored bytes as they are unless the file names a moved file, else encoded.
    fn prepare(&self, writer: &IncrementalFo4Writer, key: &str, source: &Source, stats: &Counters) -> Result<PreparedIncrementalFo4Entry, String> {
        let encode = |bytes: Vec<u8>, rewriter: &Rewriter| {
            let entry = match rewriter.rewrite_file(key, &bytes) {
                Some(rewritten) => {
                    stats.rewritten(key);
                    writer.prepare_entry(key, &rewritten)
                }
                None => writer.prepare_entry(key, &bytes),
            };
            stats.reencoded.fetch_add(1, Ordering::Relaxed);
            entry
        };
        match source {
            Source::London(index) => {
                let file = &self.london.files[*index];
                if rewritable(key) {
                    let bytes = self.london.read(file)?;
                    if let Some(rewritten) = self.rewriter.rewrite_file(key, &bytes) {
                        stats.rewritten(key);
                        stats.reencoded.fetch_add(1, Ordering::Relaxed);
                        return writer.prepare_entry(key, &rewritten);
                    }
                }
                let archive = self.london.archive(file);
                if let Some(stored) = archive.read_stored(file.entry)? {
                    if let Ok(entry) = writer.prepare_stored_entry(key, stored) {
                        stats.raw.fetch_add(1, Ordering::Relaxed);
                        return Ok(entry);
                    }
                }
                encode(self.london.read(file)?, self.rewriter)
            }
            Source::Vanilla(vanilla) => encode(self.vanilla.read(vanilla)?, self.moved_files_only),
            Source::Loose(path) => encode(std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?, self.rewriter),
        }
    }
}

fn rewritable(key: &str) -> bool {
    matches!(key.rsplit_once('.').map(|(_, extension)| extension), Some("nif" | "bto" | "btr" | "bgsm" | "bgem" | "pex"))
}

#[derive(Default)]
struct Counters {
    raw: AtomicUsize,
    reencoded: AtomicUsize,
    nif: AtomicUsize,
    material: AtomicUsize,
    script: AtomicUsize,
}

impl Counters {
    fn rewritten(&self, key: &str) {
        let counter = if key.ends_with(".bgsm") || key.ends_with(".bgem") {
            &self.material
        } else if key.ends_with(".pex") {
            &self.script
        } else {
            &self.nif
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

/// Packs with BACUP's planner, in plan order, a byte-bounded batch at a time prepared on the pool. Returns each
/// archive's name and size.
fn pack(out_dir: &Path, stem: &str, entries: &BTreeMap<String, Source>, source: &PackSource, options: &RegenOptions, stats: &mut PackStats) -> Result<Vec<(String, u64)>, RegenError> {
    let native = |error: String| RegenError::Native(error);
    let planned_entries: Vec<ArchiveEntry> = entries
        .iter()
        .map(|(key, from)| Ok(ArchiveEntry { relative_path: key.clone(), source_path: PathBuf::new(), size: source.size(from)? }))
        .collect::<Result<_, String>>()
        .map_err(native)?;
    let expanded = options.ba2_mode == Ba2Mode::Expanded;
    let plans = plan_archive_outputs(stem, &planned_entries, "ba2", "", Some(options.archive_max_bytes), Some("fo4"), expanded)?;
    let planned: usize = plans.iter().map(|plan| plan.entries.len()).sum();
    if planned != entries.len() {
        return Err(RegenError::Invalid(format!("the archive plan holds {planned} of {} files", entries.len())));
    }
    let version = if options.fo4_ba2_target == "og" { Version::v1 } else { Version::v8 };
    let counters = Counters::default();
    let mut written = Vec::new();
    for plan in &plans {
        let kind = if plan.texture_archive { Fo4WriterKind::Dx10 } else { Fo4WriterKind::Gnrl };
        let from: Vec<&Source> = plan.entries.iter().map(|entry| &entries[&entry.relative_path]).collect();
        let chunks: u64 = from.iter().map(|from| source.chunks(from)).sum();
        let reserved = (plan.entries.len() as u64).max(chunks.div_ceil(4));
        let path = out_dir.join(&plan.output_name);
        let writer = IncrementalFo4Writer::new_in_place(path.clone(), kind, CompressionSettings::for_writer_kind(kind), reserved, version).map_err(native)?;
        let mut start = 0;
        while start < plan.entries.len() {
            let mut end = start;
            let mut bytes = 0;
            while end < plan.entries.len() && (end == start || bytes < PACK_BATCH_BYTES) {
                bytes += plan.entries[end].size;
                end += 1;
            }
            let prepared: Vec<Result<PreparedIncrementalFo4Entry, String>> = (start..end)
                .into_par_iter()
                .map(|index| source.prepare(&writer, &plan.entries[index].relative_path, from[index], &counters))
                .collect();
            for entry in prepared {
                writer.append_entry(entry.map_err(native)?).map_err(native)?;
            }
            start = end;
        }
        let rels: Vec<&str> = plan.entries.iter().map(|entry| entry.relative_path.as_str()).collect();
        writer.seal(&rels).map_err(native)?;
        drop(writer);
        written.push((plan.output_name.clone(), crate::util::named_fs::metadata(&path)?.len()));
    }
    stats.raw_copies = counters.raw.into_inner();
    stats.reencoded = counters.reencoded.into_inner();
    stats.rewritten.insert("nif".into(), counters.nif.into_inner());
    stats.rewritten.insert("material".into(), counters.material.into_inner());
    stats.rewritten.insert("script".into(), counters.script.into_inner());
    Ok(written)
}

#[allow(clippy::too_many_arguments)]
fn summary(
    london: &LondonArchives,
    fates: &[Fate],
    material_copies: &[String],
    keyed_copies: &[(String, String)],
    records: &RecordReport,
    pack: &PackStats,
    archives: &[(String, u64)],
    decouple: &DecoupleReport,
    not_shipped: usize,
    loose: usize,
) -> Value {
    let mut shipped = 0;
    let mut identical = 0;
    let mut relocated: BTreeMap<&str, usize> = BTreeMap::new();
    let mut excluded: BTreeMap<&str, usize> = BTreeMap::new();
    let mut relocated_files = Vec::new();
    for (file, fate) in london.files.iter().zip(fates) {
        match fate {
            Fate::Ship => shipped += 1,
            Fate::Identical => identical += 1,
            Fate::Relocate(new_key) => {
                *relocated.entry(category(&file.key)).or_default() += 1;
                relocated_files.push(json!([file.key, new_key]));
            }
            Fate::Excluded(reason) => *excluded.entry(reason).or_default() += 1,
            Fate::FollowsClone => *excluded.entry("unresolved").or_default() += 1,
        }
    }
    json!({
        "counts": {
            "london_files": london.files.len(),
            "duplicate_paths_across_archives": london.duplicates,
            "shipped_as_is": shipped,
            "identical_dropped": identical,
            "relocated": relocated.values().sum::<usize>(),
            "excluded": excluded.values().sum::<usize>(),
            "scripts_stage_and_companion_files_not_shipped": not_shipped,
            "loose_files_packed": loose,
            "vanilla_materials_relocated": material_copies.len(),
            "vanilla_nifs_relocated": records.nif_copies.len(),
            "facegen_and_voice_copies": keyed_copies.len(),
            "vanilla_records_cloned_for_moved_files": decouple.asset_cloned.values().sum::<usize>(),
            "records_repointed": records.records_changed,
            "paths_rewritten": records.paths_rewritten,
            "material_swaps_added": records.swaps_added,
            "model_slots_given_a_swap": records.swap_users,
            "files_rewritten": pack.rewritten,
            "raw_copies": pack.raw_copies,
            "encoded": pack.reencoded,
        },
        "relocated_by_category": relocated,
        "excluded_by_reason": excluded,
        "vanilla_records_cloned_for_moved_files": records.injected,
        "archives": archives.iter().map(|(name, size)| json!({"name": name, "bytes": size})).collect::<Vec<_>>(),
        "vanilla_materials_relocated": material_copies,
        "vanilla_nifs_relocated": records.nif_copies,
        "facegen_and_voice_copies": keyed_copies,
        "relocated_files": relocated_files,
    })
}

fn category(key: &str) -> &str {
    if key.contains("/facegendata/") {
        "facegen meshes"
    } else if key.contains("/facecustomization/") {
        "face tints"
    } else if key.starts_with("sound/voice/") {
        "voices"
    } else if key.contains("/lod/") || key.starts_with("meshes/terrain/") || key.starts_with("textures/terrain/") {
        "lod"
    } else {
        key.split('/').next().unwrap_or("other")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn london_keys_are_written_and_repeat_over_their_own_registry() {
        use conv_core::converter_ids::Registry;
        use serde_json::json;
        let pad = |ids: &mut ConverterIds| {
            let plugin = Plugin::new("LondonWorldSpace.esm", "fo4").unwrap();
            plugin.add_master("Fallout4.esm", 0).unwrap();
            let arma = json!({"signature": "ARMA", "form_id": "350A00", "form_version": 131, "eid": "FOLON_PipboyAA", "fields": []});
            plugin.upsert_authoring_record(&arma).unwrap();
            let fake = json!({"signature": "ARMO", "form_id": "1E0A36", "form_version": 131, "eid": "Folon_Armo_PipboyFake",
                "fields": [{"KeywordCount": 1}, {"Keywords": [{"reference": {"plugin": "Fallout4.esm", "object_id": "24A0B8"}}]}]});
            plugin.upsert_authoring_record(&fake).unwrap();
            let forms = london_pad::add_records(&plugin, 0x350A00, &HashSet::new(), &json!({"fields": []}), ids).unwrap();
            [forms.attach_point, forms.actor_keyword, forms.default_mod, forms.model_mod, forms.race]
        };
        let dir = tempfile::tempdir().unwrap();
        let mut first = ConverterIds::shipped("LondonWorldSpace.esm");
        let forms = pad(&mut first);
        conversion_native::window_ids::write_run_ids(dir.path(), &first).unwrap();
        let written = std::fs::read_to_string(dir.path().join(conversion_native::window_ids::RUN_IDS_FILE)).unwrap();
        assert_eq!(written.lines().filter(|l| l.contains("	LondonWorldSpace.esm	")).count(), 7, "{written}");
        let mut second = ConverterIds::new(std::sync::Arc::new(Registry::parse(&written).unwrap()));
        assert_eq!(pad(&mut second), forms);
    }

    #[test]
    fn london_is_not_converted_against_an_incomplete_fallout_4() {
        let dir = tempfile::tempdir().unwrap();
        let archive = |data: &Path, name: &str, file: &str| {
            let staging = data.join(format!("staging {name}"));
            let path = staging.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"fo4").unwrap();
            bsarchive_native::archive_api::pack_archive_impl(&staging, &data.join(name), "fo4", true, 6, false, None, None, vec![], vec![]).unwrap();
        };
        let check = |name: &str, interface: &dyn Fn(&Path)| {
            let data = dir.path().join(name);
            archive(&data, "Fallout4 - Meshes.ba2", "meshes/a.nif");
            interface(&data);
            let store = TargetAssetStore::open_shared(&data, &dir.path().join(format!("{name} mount"))).unwrap();
            require_fallout4_files(&store).map_err(|error| error.to_string())
        };
        assert_eq!(check("whole", &|data| archive(data, "Fallout4 - Interface.ba2", "interface/hudmenu.swf")), Ok(()));
        assert!(check("missing", &|_| ()).unwrap_err().contains("Fallout4 - Interface.ba2 is missing"));
        let broken = check("broken", &|data| std::fs::write(data.join("Fallout4 - Interface.ba2"), b"BTDX cut short").unwrap());
        assert!(broken.unwrap_err().contains("Fallout4 - Interface.ba2: "));
    }

    #[test]
    fn london_videos_ship_loose_and_off_fallout_4_names() {
        let dir = tempfile::tempdir().unwrap();
        let (london, fo4, data) = (dir.path().join("london"), dir.path().join("fo4"), dir.path().join("data"));
        let write = |path: PathBuf, bytes: &[u8]| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        write(london.join("Video/Intro.bk2"), b"london intro");
        write(fo4.join("Video/Intro.bk2"), b"fallout 4 intro");
        write(london.join("Video/AGILITY.bk2"), b"same");
        write(fo4.join("Video/AGILITY.bk2"), b"same");
        write(london.join("Video/TrainIntro.bk2"), b"train");

        let (moved, copied) = videos(&london, &fo4, &data).unwrap();
        assert_eq!(moved, [("video/intro.bk2".to_string(), "video/FOLON/intro.bk2".to_string())]);
        assert_eq!(copied, 2);
        assert_eq!(std::fs::read(data.join("Video/FOLON/Intro.bk2")).unwrap(), b"london intro");
        assert_eq!(std::fs::read(data.join("Video/TrainIntro.bk2")).unwrap(), b"train");
        assert!(!data.join("Video/AGILITY.bk2").exists() && !data.join("Video/FOLON/AGILITY.bk2").exists());
        assert_eq!(videos(&dir.path().join("none"), &fo4, &data).unwrap(), (Vec::new(), 0));
    }
}
