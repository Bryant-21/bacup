//! The goldens' panel tests patched the `regen_pipeline` entry points, the input scan, the pack
//! step and the LOD profile loader; `Fake` is that patch set behind `JobBackend`. Companion
//! deploys, cleanup and the Prepare phase run for real against the `tg3` fixture.

mod regen_common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bacup_driver::api::{
    Driver, DriverError, FinalReport, InstallLocation, InstallTarget, LogLevel, MissingInput, PairId, PhaseProgress,
    PhaseStatus, ResumePhase, RunEvent, RunMode, RunRequest,
};
use bacup_driver::model::source_pairs::get_pair;
use bacup_driver::real_driver::RealDriver;
use bacup_driver::real_driver::jobs::{JobBackend, JobSink};
use bacup_driver::regen::{FullRegenArgs, RegenError, RegenOptions, RegenPaths, RegenResult, ResumeArgs};
use bacup_driver::unified::Runner;
use mk_build::BuildError;
use mk_build::packer::PackOptions;
use mk_core::paths::AppPaths;
use mk_core::settings::{SettingsOptions, ToolkitSettings};
use serde_json::{Value, json};

const GAME_REL: [(&str, &str); 6] = [
    ("fo4", "steam/steamapps/common/Fallout 4"),
    ("fo76", "steam/steamapps/common/Fallout76"),
    ("fnv", "steam/steamapps/common/Fallout New Vegas"),
    ("fo3", "steam/steamapps/common/Fallout 3 goty"),
    ("skyrimse", "steam/steamapps/common/Skyrim Special Edition"),
    ("starfield", "steam/steamapps/common/Starfield"),
];

#[derive(Clone)]
enum Pipe {
    Result { deployed: bool, failures: Vec<String>, warnings: Vec<String> },
    Raise(&'static str),
}

#[derive(Clone, Copy, PartialEq)]
enum Scan {
    Ok,
    Required,
    Optional,
}

#[derive(Clone)]
struct Beh {
    pipe: Pipe,
    emit: bool,
    scan: Scan,
    cancel_in_scan: bool,
    pack_makes_nothing: bool,
}

impl Default for Beh {
    fn default() -> Self {
        Self {
            pipe: Pipe::Result { deployed: true, failures: Vec::new(), warnings: Vec::new() },
            emit: true,
            scan: Scan::Ok,
            cancel_in_scan: false,
            pack_makes_nothing: false,
        }
    }
}

fn failing(failures: &[&str], emit: bool) -> Beh {
    let failures = failures.iter().map(|text| (*text).to_owned()).collect();
    Beh { pipe: Pipe::Result { deployed: true, failures, warnings: Vec::new() }, emit, ..Beh::default() }
}

fn phase(number: i32, total: u64, completed: u64, item: &str, status: PhaseStatus, elapsed: Option<f64>) -> PhaseProgress {
    PhaseProgress {
        phase: number,
        phase_total: 0,
        phase_name: "Translate Records".into(),
        total_items: total,
        completed_items: completed,
        current_item: item.into(),
        status,
        error: None,
        elapsed_seconds: elapsed,
    }
}

fn emit_pipeline_events(runner: &Runner, output_root: &Path) {
    runner.emit_status("Preparing Fallout 4 asset index");
    runner.emit_log(LogLevel::Info, "System: Windows 11 | workers 8");
    runner.emit_phase_start(&phase(1, 3, 0, "", PhaseStatus::Running, None));
    runner.emit_item_progress(&phase(1, 3, 2, "Weapons/10mm.nif", PhaseStatus::Running, None));
    runner.emit_phase_complete(&phase(1, 3, 3, "", PhaseStatus::Completed, Some(1.5)));
    runner.emit_log(LogLevel::Warn, "Audio not found: sound/fx/missing.xwm");
    runner.emit_status("Writing conversion coverage report");
    runner.emit_complete(&output_root.to_string_lossy(), &FinalReport::default());
}

#[derive(Clone, Debug, PartialEq)]
struct Call {
    name: &'static str,
    start_phase: Option<String>,
    clear: Option<bool>,
    plugin_names: Option<Vec<String>>,
}

fn call(name: &'static str) -> Call {
    Call { name, start_phase: None, clear: None, plugin_names: None }
}

struct Fake {
    root: PathBuf,
    beh: Beh,
    calls: Mutex<Vec<Call>>,
    /// `native_assets` of the last full run.
    native: Mutex<Option<bool>>,
}

impl Fake {
    fn pipeline(&self, record: Call, paths: &RegenPaths, runner: Option<&Runner>) -> Result<RegenResult, RegenError> {
        self.calls.lock().unwrap().push(record);
        if let (true, Some(runner)) = (self.beh.emit, runner) {
            emit_pipeline_events(runner, &paths.output_root);
        }
        match &self.beh.pipe {
            Pipe::Raise(message) => Err(RegenError::Invalid((*message).into())),
            Pipe::Result { deployed, failures, warnings } => Ok(RegenResult {
                exit_code: i32::from(!failures.is_empty()),
                output_root: paths.output_root.clone(),
                elapsed_seconds: 12.5,
                deployed: *deployed,
                failures: failures.clone(),
                warnings: warnings.clone(),
            }),
        }
    }
}

impl JobBackend for Fake {
    fn full(&self, paths: &RegenPaths, options: RegenOptions, _: FullRegenArgs, runner: &Runner) -> Result<RegenResult, RegenError> {
        *self.native.lock().unwrap() = Some(options.native_assets);
        self.pipeline(call("run_full_regen"), paths, Some(runner))
    }
    fn resume(&self, paths: &RegenPaths, _: RegenOptions, args: ResumeArgs, runner: &Runner) -> Result<RegenResult, RegenError> {
        let record = Call { start_phase: Some(args.start_phase.as_str().to_owned()), ..call("run_resume_from_phase") };
        self.pipeline(record, paths, Some(runner))
    }
    fn assets_only(&self, paths: &RegenPaths, _: &'static bacup_driver::model::source_pairs::SourcePair, _: RegenOptions, runner: &Runner, clear: bool) -> Result<RegenResult, RegenError> {
        self.pipeline(Call { clear: Some(clear), ..call("run_assets_only") }, paths, Some(runner))
    }
    fn scripts_only(&self, paths: &RegenPaths, _: &'static bacup_driver::model::source_pairs::SourcePair, _: RegenOptions, _: bacup_driver::PapyrusCompiler, runner: &Runner) -> Result<RegenResult, RegenError> {
        self.pipeline(call("run_scripts_only"), paths, Some(runner))
    }
    fn upgrade_materials(&self, paths: &RegenPaths, _: &'static bacup_driver::model::source_pairs::SourcePair, _: usize, runner: &Runner) -> Result<(), RegenError> {
        self.pipeline(call("upgrade_materials"), paths, Some(runner)).map(drop)
    }
    fn tales_features(&self, paths: &RegenPaths, _: RegenOptions, runner: &Runner) -> Result<RegenResult, RegenError> {
        self.pipeline(call("run_tales_features_only"), paths, Some(runner))
    }
    fn deploy_existing(&self, paths: &RegenPaths, _: Vec<String>, _: &RegenOptions, runner: &Runner) -> Result<RegenResult, RegenError> {
        self.pipeline(call("deploy_existing"), paths, Some(runner))
    }
    fn undeploy(&self, paths: &RegenPaths, plugin_names: Vec<String>) -> Result<RegenResult, RegenError> {
        let record = Call { plugin_names: Some(plugin_names), ..call("undeploy") };
        let mut result = self.pipeline(record, paths, None)?;
        result.failures.clear();
        Ok(result)
    }

    fn scan_inputs(
        &self,
        _: &AppPaths,
        _: &RunRequest,
        cancel: &bacup_driver::api::CancelToken,
    ) -> Result<(Vec<MissingInput>, Vec<MissingInput>), DriverError> {
        let fx = self.root.join("fx").join("steam/steamapps/common");
        let missing = |label: &str, path: PathBuf, hint: &str| MissingInput {
            label: label.into(),
            checked_path: path.to_string_lossy().into_owned(),
            fix_hint: hint.into(),
        };
        let optional = missing(
            "FO4 archive (Automatron)",
            fx.join("Fallout 4/Data/DLCRobot - Main.ba2"),
            "Verify the corresponding Fallout 4 base game or DLC files.",
        );
        if self.beh.cancel_in_scan {
            cancel.cancel();
        }
        Ok(match self.beh.scan {
            Scan::Ok => (Vec::new(), Vec::new()),
            Scan::Optional => (Vec::new(), vec![optional]),
            Scan::Required => (
                vec![
                    missing(
                        "FO76 source plugin",
                        fx.join("Fallout76/Data/SeventySix.esm"),
                        "Point the Fallout 76 install path at a valid Fallout 76 Data folder containing SeventySix.esm.",
                    ),
                    missing("FO4 base master", fx.join("Fallout 4/Data/Fallout4.esm"), "Verify the Fallout 4 Data directory contains Fallout4.esm."),
                ],
                vec![optional],
            ),
        })
    }

    fn lod_settings(&self, _: &AppPaths, _: &RunRequest, _: bacup_driver::api::LodMode) -> Result<Value, DriverError> {
        Ok(json!({"stub": true}))
    }

    fn pack_companion(&self, options: &PackOptions) -> Result<(), BuildError> {
        self.calls.lock().unwrap().push(call("pack_mod"));
        if self.beh.pack_makes_nothing {
            return Ok(());
        }
        let mod_dir = options.project_root.as_ref().unwrap().join("mods").join(&options.mod_name);
        fs::write(mod_dir.join(format!("{} - Main.ba2", options.mod_name)), b"BTDX stub main\n").unwrap();
        fs::write(mod_dir.join(format!("{} - Textures.ba2", options.mod_name)), b"BTDX stub textures\n").unwrap();
        Ok(())
    }

    fn logging_scope(&self, _: &Path, sink: &JobSink, body: &mut dyn FnMut(&Runner)) -> std::io::Result<()> {
        self.calls.lock().unwrap().push(call("full_logging_scope"));
        body(sink);
        Ok(())
    }
}

fn copy_tree(from: &Path, to: &Path) {
    for entry in walkdir::WalkDir::new(from).into_iter().flatten() {
        let target = to.join(entry.path().strip_prefix(from).unwrap());
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target).unwrap();
        } else {
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn open_settings(app: &AppPaths) -> ToolkitSettings {
    ToolkitSettings::open(SettingsOptions {
        shared_path: Some(app.shared_settings_path()),
        variant_path: Some(app.variant_settings_path("appalachia")),
        variant_id: "appalachia".into(),
        ..Default::default()
    })
}

pub struct Env {
    _tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub app: AppPaths,
}

impl Env {
    pub fn new(fixture: &Path, app_root_dir: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        // SAFETY: every test in this binary sets the same values.
        unsafe {
            std::env::set_var("USERPROFILE", root.join("home"));
            std::env::set_var("HOME", root.join("home"));
        }
        copy_tree(fixture, &root.join("fx"));
        copy_tree(&root.join("fx").join(app_root_dir), &root.join("app"));
        let app = AppPaths::new(root.join("app"));
        let mut settings = open_settings(&app);
        for (game, rel) in GAME_REL {
            settings.set_game_root_dir(game, &root.join("fx").join(rel).to_string_lossy()).unwrap();
            settings.set_game_extracted_dir(game, &root.join("fx").join("extracted").join(game).to_string_lossy()).unwrap();
        }
        settings.save().unwrap();
        Self { _tmp: tmp, root, app }
    }

    fn owned_extraction(&self) {
        let target = self.root.join("app/extracted/fo76");
        fs::create_dir_all(target.join("Meshes")).unwrap();
        fs::write(target.join("Meshes/a.nif"), b"nif").unwrap();
        let mut settings = open_settings(&self.app);
        settings.set_game_extracted_dir("fo76", &target.to_string_lossy()).unwrap();
        settings.set_workspace_settings(
            "appalachia",
            serde_json::from_value(json!({
                "app_owned_extracted_games": ["fo76"],
                "app_owned_extracted_paths": {"fo76": target.to_string_lossy()},
            }))
            .unwrap(),
        );
        settings.save().unwrap();
    }

    pub fn request(&self, mode: RunMode, pair: PairId) -> RunRequest {
        RunRequest {
            mode,
            pair,
            deploy: true,
            install: InstallTarget {
                location: InstallLocation::Mo2,
                path: Some(self.root.join("fx/mo2/mods/test-mod")),
                mo2_use_profile_ini: true,
                add_archives_to_ini: true,
            },
            workers: Some(8),
            cleanup_mod_output_after_deploy: false,
            // The goldens only offered the optional Fusion installers on Appalachia.
            install_f4fs: pair == PairId::Fo76Fo4,
            ..RunRequest::default()
        }
    }

    fn mod_output(&self, pair: PairId) {
        let spec = get_pair(pair);
        let out = self.root.join("app/mods").join(spec.output_mod_name);
        fs::create_dir_all(out.join("data")).unwrap();
        fs::write(out.join(spec.output_plugin_name()), b"TES4").unwrap();
    }

    fn remove_bundled(&self, mods: &[&str]) {
        for name in mods {
            fs::remove_dir_all(self.root.join("app/mods").join(name)).unwrap();
        }
    }

    fn break_store_install(&self, game: &str) {
        let rel = GAME_REL.iter().find(|(id, _)| *id == game).unwrap().1;
        for entry in fs::read_dir(self.root.join("fx").join(rel)).unwrap().flatten() {
            if entry.file_name().to_string_lossy().starts_with("steam_api") {
                fs::remove_file(entry.path()).unwrap();
            }
        }
    }

    fn seed_deployed(&self) {
        let data = self.root.join("fx/mo2/mods/test-mod");
        for (rel, content) in [
            ("SeventySix.esm", &b"TES4"[..]),
            ("SeventySix - Main.ba2", b"BTDX"),
            ("SeventySix - Textures.ba2", b"BTDX"),
            ("B21_TalesFromAppalachia.esm", b"TES4"),
            ("B21_TalesFromAppalachia - Main.ba2", b"BTDX"),
            ("F4SE/Plugins/B21_TalesFromAppalachia.dll", b"dll"),
            ("F4SE/Plugins/B21_TalesFromAppalachia.toml", b"[General]\r\n"),
            ("F4SE/Plugins/FusionMap.dll", b"dll"),
            ("F4SE/Plugins/FusionTools.dll", b"dll"),
            ("F4SE/Plugins/FusionTools.toml", b"[Hotkeys]\r\n"),
            ("F4SE/Plugins/F4FS.dll", b"dll"),
            ("F4SE/Plugins/F4FS.toml", b"[General]\r\n"),
            ("F4SE/Plugins/F4FS/Shaders/a.hlsli", b"x"),
            ("F4SE/Plugins/Other.dll", b"keep"),
            ("Interface/B21/FullScreenMap.swf", b"swf"),
            ("Interface/B21/TalesFromAppalachia/tales.swf", b"swf"),
            ("Textures/F4FS/t.dds", b"dds"),
            ("Textures/Other/keep.dds", b"keep"),
        ] {
            let path = data.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
    }
}

type Tweak = Box<dyn Fn(&mut RunRequest)>;
type Prep = Box<dyn Fn(&Env)>;

struct Case {
    name: &'static str,
    mode: RunMode,
    pair: PairId,
    beh: Beh,
    tweak: Tweak,
    prep: Prep,
    app_root: &'static str,
}

fn case(name: &'static str, mode: RunMode) -> Case {
    Case {
        name,
        mode,
        pair: PairId::Fo76Fo4,
        beh: Beh::default(),
        tweak: Box::new(|_| {}),
        prep: Box::new(|_| {}),
        app_root: "app_root",
    }
}

impl Case {
    fn pair(mut self, pair: PairId) -> Self {
        self.pair = pair;
        self
    }
    fn beh(mut self, beh: Beh) -> Self {
        self.beh = beh;
        self
    }
    fn tweak(mut self, f: impl Fn(&mut RunRequest) + 'static) -> Self {
        self.tweak = Box::new(f);
        self
    }
    fn prep(mut self, f: impl Fn(&Env) + 'static) -> Self {
        self.prep = Box::new(f);
        self
    }
    fn partial_app(mut self) -> Self {
        self.app_root = "app_root_partial";
        self
    }
}

fn no_install(request: &mut RunRequest) {
    request.install = InstallTarget { location: InstallLocation::None, path: None, ..request.install.clone() };
    request.deploy = false;
}

fn no_folder(request: &mut RunRequest) {
    request.install.path = None;
}

fn cases() -> Vec<Case> {
    use PairId::{FnvFo4, SkyrimSeFo4};
    use RunMode::{DeployCompanions, DeployExisting, Full, RepairTalesFeatures, ResumeFrom, Undeploy, Upgrade, UpgradeToPbr};
    let stop = |request: &mut RunRequest| request.continue_on_error = false;
    let failing_textures = || failing(&["Convert Textures: 3 failed"], true);
    let cleanup_output = |request: &mut RunRequest| request.cleanup_mod_output_after_deploy = true;
    let cleanup_extracted = |request: &mut RunRequest| request.cleanup_extracted_after_deploy = true;
    let fo76_output = |env: &Env| env.mod_output(PairId::Fo76Fo4);
    vec![
        case("full_ok_deployed", Full),
        case("full_ok_deployed_native", Full).tweak(|r| {
            r.native_assets = true;
            r.replace_fo4_materials = true;
        }),
        case("full_ok_deployed_devtools", Full).tweak(|r| r.install_devtools = true),
        case("full_ok_not_deployed", Full)
            .tweak(no_install)
            .beh(Beh { pipe: Pipe::Result { deployed: false, failures: vec![], warnings: vec![] }, ..Beh::default() }),
        case("full_ok_cleanup_mod_output", Full).tweak(cleanup_output).prep(fo76_output),
        case("full_ok_cleanup_extracted", Full).tweak(cleanup_extracted).prep(Env::owned_extraction),
        case("full_ok_cleanup_both", Full).tweak(move |r| {
            cleanup_output(r);
            cleanup_extracted(r);
        })
        .prep(|env| {
            env.mod_output(PairId::Fo76Fo4);
            env.owned_extraction();
        }),
        case("full_ok_full_logging", Full).tweak(|r| r.full_logging = true),
        case("full_ok_warnings", Full).beh(Beh {
            pipe: Pipe::Result {
                deployed: true,
                failures: vec![],
                warnings: vec!["BTO tiles: 2 skipped".into(), "Audio not found".into()],
            },
            ..Beh::default()
        }),
        case("full_failures_continue", Full).beh(failing_textures()).tweak(cleanup_output).prep(fo76_output),
        case("full_failures_stop", Full).beh(failing_textures()).tweak(stop),
        case("full_pipeline_exception", Full).beh(Beh { pipe: Pipe::Raise("boom: out of disk"), ..Beh::default() }),
        case("full_companion_missing_continue", Full).prep(|env| env.remove_bundled(&["fusion-map-fo4"])),
        case("full_companion_missing_stop", Full).tweak(stop).prep(|env| env.remove_bundled(&["fusion-map-fo4"])),
        case("full_companion_pack_missing_archive", Full).beh(Beh { pack_makes_nothing: true, ..Beh::default() }),
        case("full_loose_deploy", Full).tweak(|r| r.deploy_loose = true),
        case("full_non_default_pair_runtime_companion", Full).pair(SkyrimSeFo4),
        case("full_fnv_pair_two_companions", Full).pair(FnvFo4),
        case("full_runtime_companion_missing_warns", Full).pair(FnvFo4).partial_app(),
        case("preflight_required_missing", Full).beh(Beh { scan: Scan::Required, ..Beh::default() }),
        case("preflight_optional_missing_only", Full).beh(Beh { scan: Scan::Optional, ..Beh::default() }),
        case("store_install_failure", Full).prep(|env| env.break_store_install("fo76")),
        case("cancel_during_prepare", Full).beh(Beh { cancel_in_scan: true, ..Beh::default() }),
        case("full_upgrade_not_a_panel_mode", Upgrade).pair(SkyrimSeFo4).tweak(|r| r.workers = Some(4)),
        case("deploy_existing_ok", DeployExisting),
        case("deploy_existing_failures_continue", DeployExisting).beh(failing(&["Pack: Textures archive failed"], false)),
        case("deploy_existing_failures_stop", DeployExisting)
            .beh(failing(&["Pack: Textures archive failed"], false))
            .tweak(stop),
        case("deploy_existing_not_deployed", DeployExisting)
            .tweak(no_install)
            .beh(Beh { pipe: Pipe::Result { deployed: false, failures: vec![], warnings: vec![] }, emit: false, ..Beh::default() }),
        case("companions_ok", DeployCompanions).prep(fo76_output),
        case("companions_runtime_skyrim", DeployCompanions).pair(SkyrimSeFo4).prep(|env| env.mod_output(SkyrimSeFo4)),
        case("companions_nothing_deployed", DeployCompanions).pair(FnvFo4).prep(|env| {
            env.mod_output(FnvFo4);
            env.remove_bundled(&["B21_LegendsOfTheWasteland"]);
        }),
        case("companions_failure_in_thread", DeployCompanions)
            .tweak(|r| r.install_devtools = true)
            .prep(|env| {
                env.mod_output(PairId::Fo76Fo4);
                env.remove_bundled(&["fusion-tools-fo4"]);
            }),
        case("undeploy_default_pair", Undeploy).prep(Env::seed_deployed),
        case("undeploy_non_default_pair", Undeploy).pair(SkyrimSeFo4).prep(Env::seed_deployed),
        case("resume_lodgen", ResumeFrom(ResumePhase::Lodgen)),
        case("resume_pack", ResumeFrom(ResumePhase::Pack)),
        case("resume_records_full_rebuild", ResumeFrom(ResumePhase::Records)),
        // An unknown phase name cannot be written in `ResumePhase`; the UI falls back to lodgen.
        case("resume_invalid_phase_falls_back", ResumeFrom(ResumePhase::Lodgen)),
        case("resume_failures_stop", ResumeFrom(ResumePhase::Lodgen)).beh(failing(&["Generate LOD: failed"], true)).tweak(stop),
        case("resume_failures_continue", ResumeFrom(ResumePhase::Lodgen)).beh(failing(&["Generate LOD: failed"], true)),
        case("resume_full_logging", ResumeFrom(ResumePhase::Deploy)).tweak(|r| r.full_logging = true),
        case("upgrade_to_pbr_ok", UpgradeToPbr),
        case("upgrade_to_pbr_rebuild_fails_stop", UpgradeToPbr).beh(failing(&["Convert NIFs: failed"], true)).tweak(stop),
        case("upgrade_to_pbr_rebuild_fails_continue", UpgradeToPbr).beh(failing(&["Convert NIFs: failed"], true)),
        case("repair_tales_features_ok", RepairTalesFeatures),
        case("repair_tales_features_fails_stop", RepairTalesFeatures).beh(failing(&["Tales UI: failed"], true)).tweak(stop),
    ]
}

/// Cases the goldens raised from before the runner thread existed.
fn sync_cases() -> Vec<Case> {
    use RunMode::{DeployCompanions, DeployExisting, Full, Undeploy};
    vec![
        case("error_no_install_folder", Full).tweak(no_folder),
        case("deploy_existing_store_failure", DeployExisting).prep(|env| env.break_store_install("fo4")),
        case("companions_blocked_none", DeployCompanions).tweak(no_install),
        case("undeploy_no_install_folder", Undeploy).tweak(no_folder),
    ]
}

fn start(case: &Case, env: &Env) -> (Result<bacup_driver::api::RunHandle, DriverError>, Arc<Fake>) {
    (case.prep)(env);
    let fake = Arc::new(Fake { root: env.root.clone(), beh: case.beh.clone(), calls: Mutex::new(Vec::new()), native: Mutex::new(None) });
    let driver = RealDriver::with_backend(env.app.clone(), fake.clone());
    let mut request = env.request(case.mode, case.pair);
    (case.tweak)(&mut request);
    (driver.start_run(request), fake)
}

fn drain(events: &Receiver<RunEvent>) -> Vec<RunEvent> {
    let mut out = Vec::new();
    while let Ok(event) = events.recv_timeout(Duration::from_secs(120)) {
        out.push(event);
    }
    out
}

fn normalise_strings(value: &mut Value, root: &str) {
    match value {
        Value::String(text) => *text = text.replace('\\', "/").replace(root, "<ROOT>"),
        Value::Array(items) => items.iter_mut().for_each(|item| normalise_strings(item, root)),
        Value::Object(map) => map.values_mut().for_each(|item| normalise_strings(item, root)),
        _ => {}
    }
}

/// `elapsed_seconds` and the traceback are the only run-to-run differences.
fn normalise(event: &RunEvent, root: &str) -> Value {
    let mut value = serde_json::to_value(event).unwrap();
    for place in ["data", "summary"] {
        if let Some(elapsed) = value.get_mut(place).and_then(|inner| inner.get_mut("elapsed_seconds"))
            && !elapsed.is_null()
        {
            *elapsed = json!(0.0);
        }
    }
    // The goldens numbered phases per track; `system::phase_numbering`'s tests cover the run-wide index and phase_total.
    if let Some(data) = value.get_mut("data").and_then(Value::as_object_mut)
        && data.contains_key("phase_total")
    {
        data.insert("phase".into(), json!(0));
        data.insert("phase_total".into(), json!(0));
        // A completed phase with no unit of its own reads 1/1, not the goldens' 0/0.
        if value["type"] == "phase_complete"
            && value["data"]["status"] == "completed"
            && value["data"]["total_items"] == 0
            && value["data"]["completed_items"] == 0
        {
            value["data"]["total_items"] = json!(1);
            value["data"]["completed_items"] = json!(1);
        }
    }
    if value["type"] == "error" {
        value["details"] = json!("<traceback>");
    }
    normalise_strings(&mut value, root);
    value
}

fn golden_events(path: &Path) -> Vec<RunEvent> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{}: {e}: {line}", path.display())))
        .collect()
}

fn cases_dir() -> Option<PathBuf> {
    let parity = regen_common::parity_dir()?.join("b8");
    Some(parity.join("cases").join("driver")).filter(|dir| dir.is_dir())
}

#[test]
fn driver_event_streams_equal_the_baseline() {
    let Some(dir) = cases_dir() else {
        eprintln!("driver not compared: MK_PARITY_DIR unset");
        return;
    };
    let fixture = dir.parent().unwrap().parent().unwrap().join("fixture").join("tg3");
    let mut failures = Vec::new();
    let all = cases();
    let total = all.len();
    for case in all {
        let env = Env::new(&fixture, case.app_root);
        let root = env.root.to_string_lossy().replace('\\', "/");
        let (started, fake) = start(&case, &env);
        let handle = match started {
            Ok(handle) => handle,
            Err(error) => {
                failures.push(format!("{}: start_run failed: {error}", case.name));
                continue;
            }
        };
        let actual: Vec<Value> = drain(&handle.events).iter().map(|event| normalise(event, &root)).collect();
        let expected: Vec<Value> =
            golden_events(&dir.join(format!("{}.ndjson", case.name))).iter().map(|event| normalise(event, "\0")).collect();
        if actual != expected {
            let at = actual.iter().zip(&expected).position(|(a, e)| a != e).unwrap_or(actual.len().min(expected.len()));
            failures.push(format!(
                "{}: streams differ at event {at} (actual {} events, golden {})\n  actual:   {}\n  golden:   {}",
                case.name,
                actual.len(),
                expected.len(),
                actual.get(at).map_or("<end>".into(), Value::to_string),
                expected.get(at).map_or("<end>".into(), Value::to_string),
            ));
        }
        check_calls(&case, &dir, &fake, &mut failures);
        check_settings_after(&case, &env, &mut failures);
    }
    assert!(failures.is_empty(), "{} of {total} driver cases differ:\n{}", failures.len(), failures.join("\n"));
    eprintln!("driver: {total} event streams equal");
}

fn check_calls(case: &Case, dir: &Path, fake: &Fake, failures: &mut Vec<String>) {
    let meta: Value = serde_json::from_slice(&fs::read(dir.join(format!("{}.meta.json", case.name))).unwrap()).unwrap();
    let expected: Vec<Call> = meta["calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| Call {
            name: ["run_full_regen", "run_resume_from_phase", "run_assets_only", "run_tales_features_only", "deploy_existing", "undeploy", "pack_mod", "full_logging_scope"]
                .into_iter()
                .find(|name| entry["call"] == *name)
                .unwrap_or_else(|| panic!("{}: unknown call {}", case.name, entry["call"])),
            start_phase: entry["start_phase"].as_str().map(str::to_owned),
            clear: entry["clear"].as_bool(),
            plugin_names: entry["plugin_names"]
                .as_array()
                .map(|names| names.iter().map(|n| n.as_str().unwrap().to_owned()).collect()),
        })
        .collect();
    let actual = fake.calls.lock().unwrap().clone();
    if actual != expected {
        failures.push(format!("{}: calls differ\n  actual:   {actual:?}\n  golden:   {expected:?}", case.name));
    }
}

/// Settings the goldens' flows wrote that the stream does not show.
fn check_settings_after(case: &Case, env: &Env, failures: &mut Vec<String>) {
    let settings = open_settings(&env.app);
    if case.name.starts_with("upgrade_to_pbr") && settings.get_workspace_settings("appalachia")["native_assets"] != json!(true) {
        failures.push(format!("{}: native_assets was not persisted", case.name));
    }
    if matches!(case.name, "full_ok_cleanup_extracted" | "full_ok_cleanup_both") {
        let extracted = settings.get_game_paths("fo76")["extracted_dir"].clone();
        let workspace = settings.get_workspace_settings("appalachia");
        if extracted != json!("") || workspace["app_owned_extracted_games"] != json!([]) || workspace["app_owned_extracted_paths"] != json!({}) {
            failures.push(format!("{}: extraction ownership not cleared ({extracted}, {workspace:?})", case.name));
        }
        if env.root.join("app/extracted/fo76").exists() {
            failures.push(format!("{}: extracted tree not removed", case.name));
        }
    }
}

#[test]
fn synchronous_failures_equal_the_baseline() {
    let Some(dir) = cases_dir() else {
        eprintln!("sync errors not compared: MK_PARITY_DIR unset");
        return;
    };
    let fixture = dir.parent().unwrap().parent().unwrap().join("fixture").join("tg3");
    let golden: Value = serde_json::from_slice(&fs::read(dir.join("sync_errors.json")).unwrap()).unwrap();
    let all = sync_cases();
    assert_eq!(all.len(), golden.as_object().unwrap().len());
    for case in all {
        let env = Env::new(&fixture, case.app_root);
        let (started, fake) = start(&case, &env);
        let message = match started {
            Err(DriverError::InvalidRequest(message)) => message,
            Err(other) => panic!("{}: {other}", case.name),
            Ok(_) => panic!("{}: the run started", case.name),
        };
        assert_eq!(Value::String(message), golden[case.name]["error"]["message"], "{}", case.name);
        assert!(fake.calls.lock().unwrap().is_empty(), "{}: pipeline ran", case.name);
    }
}

/// A backend whose full conversion blocks until released.
struct Gate {
    entered: Mutex<Sender<()>>,
    release: Mutex<Receiver<()>>,
    emit: Option<(LogLevel, &'static str)>,
}

impl JobBackend for Gate {
    fn full(&self, paths: &RegenPaths, _: RegenOptions, _: FullRegenArgs, runner: &Runner) -> Result<RegenResult, RegenError> {
        let _ = self.entered.lock().unwrap().send(());
        let _ = self.release.lock().unwrap().recv();
        if let Some((level, message)) = self.emit {
            runner.emit_log(level, message);
        }
        if runner.is_cancelled() {
            return Err(RegenError::Cancelled);
        }
        Ok(RegenResult {
            exit_code: 0,
            output_root: paths.output_root.clone(),
            elapsed_seconds: 0.0,
            deployed: false,
            failures: vec![],
            warnings: vec![],
        })
    }
    fn resume(&self, _: &RegenPaths, _: RegenOptions, _: ResumeArgs, _: &Runner) -> Result<RegenResult, RegenError> {
        unreachable!()
    }
    fn assets_only(&self, _: &RegenPaths, _: &'static bacup_driver::model::source_pairs::SourcePair, _: RegenOptions, _: &Runner, _: bool) -> Result<RegenResult, RegenError> {
        unreachable!()
    }
    fn scripts_only(&self, _: &RegenPaths, _: &'static bacup_driver::model::source_pairs::SourcePair, _: RegenOptions, _: bacup_driver::PapyrusCompiler, _: &Runner) -> Result<RegenResult, RegenError> {
        unreachable!()
    }
    fn upgrade_materials(&self, _: &RegenPaths, _: &'static bacup_driver::model::source_pairs::SourcePair, _: usize, _: &Runner) -> Result<(), RegenError> {
        unreachable!()
    }
    fn tales_features(&self, _: &RegenPaths, _: RegenOptions, _: &Runner) -> Result<RegenResult, RegenError> {
        unreachable!()
    }
    fn deploy_existing(&self, _: &RegenPaths, _: Vec<String>, _: &RegenOptions, _: &Runner) -> Result<RegenResult, RegenError> {
        unreachable!()
    }
    fn undeploy(&self, _: &RegenPaths, _: Vec<String>) -> Result<RegenResult, RegenError> {
        unreachable!()
    }
    fn scan_inputs(
        &self,
        _: &AppPaths,
        _: &RunRequest,
        _: &bacup_driver::api::CancelToken,
    ) -> Result<(Vec<MissingInput>, Vec<MissingInput>), DriverError> {
        Ok((Vec::new(), Vec::new()))
    }
    fn lod_settings(&self, _: &AppPaths, _: &RunRequest, _: bacup_driver::api::LodMode) -> Result<Value, DriverError> {
        Ok(json!({}))
    }
}

fn gated(emit: Option<(LogLevel, &'static str)>) -> (Arc<Gate>, Receiver<()>, Sender<()>) {
    let (entered_tx, entered_rx) = channel();
    let (release_tx, release_rx) = channel();
    (Arc::new(Gate { entered: Mutex::new(entered_tx), release: Mutex::new(release_rx), emit }), entered_rx, release_tx)
}

fn fixture_env() -> Option<Env> {
    let fixture = regen_common::parity_dir()?.join("b8").join("fixture").join("tg3");
    fixture.is_dir().then(|| Env::new(&fixture, "app_root"))
}

#[test]
fn a_second_run_is_busy_until_the_first_ends() {
    let Some(env) = fixture_env() else { return };
    let (gate, entered, release) = gated(None);
    let driver = RealDriver::with_backend(env.app.clone(), gate);
    let first = driver.start_run(env.request(RunMode::Full, PairId::Fo76Fo4)).unwrap();
    entered.recv_timeout(Duration::from_secs(60)).unwrap();
    assert!(matches!(driver.start_run(env.request(RunMode::Full, PairId::Fo76Fo4)), Err(DriverError::Busy)));
    release.send(()).unwrap();
    let events = drain(&first.events);
    assert!(matches!(events.last(), Some(RunEvent::Complete { .. })), "{events:?}");
    let again = driver.start_run(env.request(RunMode::Full, PairId::Fo76Fo4)).expect("the slot is free after the stream ends");
    entered.recv_timeout(Duration::from_secs(60)).unwrap();
    again.cancel.cancel();
    release.send(()).unwrap();
    assert!(matches!(drain(&again.events).last(), Some(RunEvent::Complete { summary, .. }) if summary.cancelled));
}

#[test]
fn cancel_during_the_pipeline_reports_cancelled() {
    let Some(env) = fixture_env() else { return };
    let (gate, entered, release) = gated(None);
    let driver = RealDriver::with_backend(env.app.clone(), gate);
    let handle = driver.start_run(env.request(RunMode::Full, PairId::Fo76Fo4)).unwrap();
    entered.recv_timeout(Duration::from_secs(60)).unwrap();
    handle.cancel.cancel();
    release.send(()).unwrap();
    let events = drain(&handle.events);
    assert!(
        matches!(events.last(), Some(RunEvent::Complete { summary, mod_path }) if summary.cancelled && mod_path.as_os_str().is_empty()),
        "{:?}",
        events.last()
    );
    assert!(!events.iter().any(|event| matches!(event, RunEvent::Error { .. })));
}

#[test]
fn a_full_disk_stops_the_run_with_its_message() {
    let Some(env) = fixture_env() else { return };
    let (gate, entered, release) = gated(Some((LogLevel::Warn, "copy failed: os error 112 -> Z:\\out\\x.nif")));
    let driver = RealDriver::with_backend(env.app.clone(), gate);
    let handle = driver.start_run(env.request(RunMode::Full, PairId::Fo76Fo4)).unwrap();
    entered.recv_timeout(Duration::from_secs(60)).unwrap();
    release.send(()).unwrap();
    let events = drain(&handle.events);
    let Some(RunEvent::Error { message, .. }) = events.last() else { panic!("{:?}", events.last()) };
    assert!(message.starts_with("Drive Z: is full, so the conversion stopped."), "{message}");
    assert!(handle.cancel.is_cancelled());
}

#[test]
fn a_clean_companion_deploy_clears_the_pending_tales_edits() {
    let Some(env) = fixture_env() else { return };
    let mut settings = open_settings(&env.app);
    settings.set_workspace_settings(
        "appalachia",
        serde_json::from_value(json!({"tales_config_edits": {"General/sLogLevel": "debug"}, "workers": 8})).unwrap(),
    );
    settings.save().unwrap();
    let case = case("tales_edits", RunMode::Full).tweak(|r| {
        r.tales_config_edits.insert("General/sLogLevel".into(), "debug".into());
    });
    let (started, _fake) = start(&case, &env);
    let events = drain(&started.unwrap().events);
    let logged = events.iter().any(|event| matches!(event, RunEvent::Log(log) if log.message.starts_with("Tales settings written (1 change(s)")));
    assert!(logged, "{events:?}");
    let workspace = open_settings(&env.app).get_workspace_settings("appalachia");
    assert_eq!(workspace["tales_config_edits"], json!({}));
    assert_eq!(workspace["workers"], json!(8), "other panel settings are untouched");
}

#[test]
fn a_failed_companion_deploy_keeps_the_pending_tales_edits() {
    let Some(env) = fixture_env() else { return };
    let mut settings = open_settings(&env.app);
    settings.set_workspace_settings("appalachia", serde_json::from_value(json!({"tales_config_edits": {"a": "b"}})).unwrap());
    settings.save().unwrap();
    let case = case("tales_edits_kept", RunMode::Full)
        .tweak(|r| {
            r.tales_config_edits.insert("a".into(), "b".into());
        })
        .prep(|env| env.remove_bundled(&["fusion-map-fo4"]));
    let (started, _fake) = start(&case, &env);
    drain(&started.unwrap().events);
    assert_eq!(open_settings(&env.app).get_workspace_settings("appalachia")["tales_config_edits"], json!({"a": "b"}));
}

/// Fallout 4, Fallout 76 and New Vegas as Steam installs, and an app folder without any companion mod.
fn bare_env() -> Env {
    let fixture = tempfile::tempdir().unwrap();
    let steamapps = fixture.path().join("steam/steamapps");
    for (folder, exe, archive, id) in [
        ("Fallout 4", "Fallout4.exe", "Fallout4 - Main.ba2", 377160),
        ("Fallout76", "Fallout76.exe", "SeventySix - Main.ba2", 1151340),
        ("Fallout New Vegas", "FalloutNV.exe", "Fallout - Meshes.bsa", 22380),
    ] {
        let root = steamapps.join("common").join(folder);
        fs::create_dir_all(root.join("Data")).unwrap();
        for file in [exe, "steam_api.dll", "steam_api64.dll", &format!("Data/{archive}")] {
            fs::write(root.join(file), b"x").unwrap();
        }
        let manifest = format!("\"AppState\"\n{{\n \"appid\" \"{id}\"\n \"installdir\" \"{folder}\"\n}}");
        fs::write(steamapps.join(format!("appmanifest_{id}.acf")), manifest).unwrap();
    }
    fs::create_dir_all(fixture.path().join("app_root")).unwrap();
    Env::new(fixture.path(), "app_root")
}

#[test]
fn without_fusion_shaders_only_the_players_choice_makes_or_installs_pbr_materials() {
    let run_with = |mode: RunMode, old_material: Option<u32>, chosen: bool, prep: &dyn Fn(&Env)| {
        let env = bare_env();
        env.mod_output(PairId::Fo76Fo4);
        if let Some(version) = old_material {
            let materials = env.root.join("app/mods").join(get_pair(PairId::Fo76Fo4).output_mod_name).join("data/materials/lod");
            fs::create_dir_all(&materials).unwrap();
            fs::write(materials.join("a.bgsm"), [b"BGSM".as_slice(), &version.to_le_bytes()].concat()).unwrap();
        }
        prep(&env);
        let not_deployed = Beh { pipe: Pipe::Result { deployed: false, failures: vec![], warnings: vec![] }, ..Beh::default() };
        let case = case("shaders", mode).beh(not_deployed).tweak(move |r| {
            r.native_assets = true;
            r.pbr_without_shaders = chosen;
        });
        let (started, fake) = start(&case, &env);
        let events = started.map(|handle| drain(&handle.events));
        let calls: Vec<&str> = fake.calls.lock().unwrap().iter().map(|call| call.name).collect();
        (events, calls, *fake.native.lock().unwrap())
    };
    let run = |mode: RunMode, old_material: Option<u32>, prep: &dyn Fn(&Env)| run_with(mode, old_material, false, prep);
    let warned = |events: &[RunEvent], text: &str| events.iter().any(|e| matches!(e, RunEvent::Log(log) if log.message.contains(text)));

    let (events, calls, native) = run(RunMode::Full, None, &|_| {});
    assert_eq!((calls, native), (vec!["run_full_regen"], Some(false)), "{events:?}");
    assert!(warned(&events.unwrap(), "converting to normal Fallout 4 materials instead"));
    for mode in [RunMode::UpgradeToPbr, RunMode::UpgradeMaterialsOnly] {
        let (events, calls, _) = run(mode, None, &|_| {});
        assert!(matches!(&events, Err(DriverError::InvalidRequest(text)) if text.contains("need Fusion Shaders")), "{events:?}");
        assert!(calls.is_empty());
    }

    // An earlier conversion's PBR materials are not installed again; an upgrade would keep them, so it converts everything.
    for mode in [RunMode::DeployExisting, RunMode::ScriptsOnly, RunMode::ResumeFrom(ResumePhase::Pack)] {
        let (events, calls, _) = run(mode, Some(22), &|_| {});
        assert!(matches!(events.as_deref().unwrap().last(), Some(RunEvent::Error { message, .. }) if message.contains("Run a full conversion")), "{events:?}");
        assert!(calls.is_empty(), "{calls:?}");
    }
    let (events, calls, _) = run(RunMode::Upgrade, Some(22), &|_| {});
    assert_eq!(calls, ["run_full_regen"], "{events:?}");
    assert!(warned(&events.unwrap(), "full conversion instead of an upgrade"));
    assert_eq!(run(RunMode::DeployExisting, Some(2), &|_| {}).1, ["deploy_existing"]);
    assert_eq!(run(RunMode::AssetsOnly, Some(22), &|_| {}).1, ["run_assets_only", "run_resume_from_phase"]);

    // The player's own choice makes and keeps them.
    let (events, _, native) = run_with(RunMode::Full, None, true, &|_| {});
    assert!(native == Some(true) && warned(&events.unwrap(), "as chosen"));
    assert_eq!(run_with(RunMode::DeployExisting, Some(22), true, &|_| {}).1, ["deploy_existing"]);
    assert!(run_with(RunMode::UpgradeToPbr, None, true, &|_| {}).0.is_ok());

    // Installed beside the install folder, or in the mods folder the player picked: everything stays as it is.
    let put_dll = |folder: PathBuf| {
        fs::create_dir_all(folder.join("F4SE/Plugins")).unwrap();
        fs::write(folder.join("F4SE/Plugins/F4FS.dll"), b"dll").unwrap();
    };
    let installed = |env: &Env| put_dll(env.root.join("fx/mo2/mods/Fusion Shaders"));
    let picked = |env: &Env| {
        put_dll(env.root.join("elsewhere/Fusion Shaders"));
        let mut settings = open_settings(&env.app);
        settings.set_game_master_path("fo4", "mods_dir", &env.root.join("elsewhere").to_string_lossy()).unwrap();
        settings.save().unwrap();
    };
    for prep in [&installed as &dyn Fn(&Env), &picked] {
        let (events, _, native) = run(RunMode::Full, None, prep);
        assert_eq!(native, Some(true), "{events:?}");
        assert_eq!(run(RunMode::DeployExisting, Some(22), prep).1, ["deploy_existing"]);
        assert!(run(RunMode::UpgradeToPbr, None, prep).0.is_ok());
    }
}

#[cfg(windows)]
#[test]
fn a_temporary_folder_that_cannot_be_deleted_is_a_warning_of_a_finished_run() {
    use std::os::windows::fs::OpenOptionsExt;
    let env = bare_env();
    env.mod_output(PairId::FnvFo4);
    let spec = get_pair(PairId::FnvFo4);
    let output = env.root.join("app").join("mods").join(spec.output_mod_name);
    let open_elsewhere = fs::OpenOptions::new().read(true).share_mode(0).open(output.join(spec.output_plugin_name())).unwrap();
    let case = case("locked", RunMode::Full).pair(PairId::FnvFo4).tweak(|r| r.cleanup_mod_output_after_deploy = true);
    let events = drain(&start(&case, &env).0.unwrap().events);
    let Some(RunEvent::Complete { summary, .. }) = events.last() else { panic!("{:?}", events.last()) };
    assert!(summary.deployed && summary.exit_code == 0 && summary.failures.is_empty(), "{summary:?}");
    assert!(summary.cleanup_removed.is_empty(), "{summary:?}");
    let [warning] = summary.warnings.as_slice() else { panic!("{summary:?}") };
    assert!(warning.contains(&output.display().to_string()), "{warning}");
    drop(open_elsewhere);

    let events = drain(&start(&case, &env).0.unwrap().events);
    let Some(RunEvent::Complete { summary, .. }) = events.last() else { panic!("{:?}", events.last()) };
    assert!(summary.warnings.is_empty() && summary.cleanup_removed.len() == 1 && !output.exists(), "{summary:?}");
}

#[cfg(windows)]
#[test]
fn an_install_folder_that_refuses_files_stops_the_run_before_it_converts() {
    let env = bare_env();
    let install = env.root.join("fx/mo2/mods/test-mod");
    fs::create_dir_all(&install).unwrap();
    let everyone_may_not_add_files = "*S-1-1-0:(WD)";
    let denied = std::process::Command::new("icacls").arg(&install).args(["/deny", everyone_may_not_add_files]).output().unwrap();
    assert!(denied.status.success(), "{denied:?}");
    let (started, fake) = start(&case("denied", RunMode::Full).pair(PairId::FnvFo4), &env);
    let events = drain(&started.unwrap().events);
    let Some(RunEvent::Error { message, .. }) = events.last() else { panic!("{:?}", events.last()) };
    assert!(message.contains(&install.display().to_string()) && message.contains("Choose another install folder"), "{message}");
    assert!(fake.calls.lock().unwrap().is_empty());
}
