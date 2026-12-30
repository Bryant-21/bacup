//! `_deploy_post_steps` and `deploy_existing` against `<MK_PARITY_DIR>/b8/cases/deploy/*`
//! (skipped when `MK_PARITY_DIR` is unset). The always-loose file is written by `write_always_loose`;
//! here a fake makes `deploy_always_loose.json` match the golden (the gate test runs the real body).

mod regen_common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use regen_common::{FakeRegenBackend, parity_dir, temp_root};
use bacup_driver::system::memory_report::MemoryReport;
use bacup_driver::model::models::PluginPortRequest;
use bacup_driver::regen::existing_post::{DeployPostArgs as ExistingDeployArgs, ExistingLodgen, ExistingPostStage, error_text};
use bacup_driver::regen::deploy::{DeployPostArgs, deploy_existing_with_pack, deploy_post_steps};
use bacup_driver::regen::{Ba2Mode, NativeRegenBackend, RegenBackend, RegenError, RegenOptions, RegenPaths, SharedTiming, deploy_existing};
use bacup_driver::system::run_diagnostics::RunnerSink;
use bacup_driver::unified::pack::PackProgressEvent;
use bacup_driver::unified::{PackOptions, Runner, UnifiedCtx, UnifiedOptions, UnifiedRunResult};
use bacup_driver::util::timing_report::TimingReport;
use bacup_driver::{FinalReport, LogLevel, PhaseProgress};
use conversion_native::api::sinks::SinkConfig;
use conversion_native::merge_sources::{MergeOptions, MergeReport};
use lodgen_native::audit::{AuditSummary, TileAudit};
use lodgen_native::progress::{LodGenStats, LodJobs, LodPaths, Progress};
use lodgen_native::settings::LodSettings;
use regex::{Captures, Regex};
use serde_json::{Value, json};

const LISTING: &str = "project/mods/SeventySix/deploy_always_loose.json";

struct DeployBackend {
    real_always_loose: bool,
    inner: FakeRegenBackend,
    listing: Option<Vec<u8>>,
    failure: Option<String>,
}

impl RegenBackend for DeployBackend {
    fn write_always_loose(&self, mod_dir: &Path) -> Result<usize, RegenError> {
        if self.real_always_loose {
            return bacup_driver::tales_ui::menu_presentation::deploy::write_always_loose(mod_dir)
                .map_err(|error| RegenError::NotFound(error.to_string()));
        }
        if let Some(message) = &self.failure {
            return Err(RegenError::NotFound(message.clone()));
        }
        let listing = mod_dir.join("deploy_always_loose.json");
        match &self.listing {
            Some(bytes) => fs::write(&listing, bytes)?,
            None => {
                let _ = fs::remove_file(&listing);
            }
        }
        Ok(0)
    }
    fn run_unified(&self, a: &mut PluginPortRequest, b: &Runner, c: UnifiedOptions) -> Result<UnifiedRunResult, RegenError> {
        self.inner.run_unified(a, b, c)
    }
    fn merge_sources(&self, a: &MergeOptions) -> Result<MergeReport, RegenError> {
        self.inner.merge_sources(a)
    }
    fn preflight_legacy_packs(&self, a: &PluginPortRequest, b: &Runner) -> Result<(), RegenError> {
        self.inner.preflight_legacy_packs(a, b)
    }
    fn generate_lod(
        &self,
        a: &str,
        b: &LodSettings,
        c: Option<&Path>,
        d: Option<&Path>,
        held: Option<&dyn lodgen_native::LodWorldSource>,
        e: &LodPaths,
        jobs: &LodJobs,
        f: &mut dyn Progress,
    ) -> Result<LodGenStats, RegenError> {
        self.inner.generate_lod(a, b, c, d, held, e, jobs, f)
    }
    fn count_fo76_bto_tiles(&self, a: &Path, b: &str) -> Result<usize, RegenError> {
        self.inner.count_fo76_bto_tiles(a, b)
    }
    fn audit_object_lod_tiles(&self, a: &Path) -> Result<(AuditSummary, Vec<TileAudit>), RegenError> {
        self.inner.audit_object_lod_tiles(a)
    }
    fn discover_worldspaces(&self, a: &Path, b: &str) -> Result<Vec<String>, RegenError> {
        self.inner.discover_worldspaces(a, b)
    }
    fn extract_archive(&self, a: &Path, b: &Path, c: usize) -> Result<usize, RegenError> {
        self.inner.extract_archive(a, b, c)
    }
    fn list_archive(&self, a: &Path) -> Result<Vec<String>, RegenError> {
        self.inner.list_archive(a)
    }
    fn extract_one(&self, a: &Path, b: &str, c: &Path) -> Result<PathBuf, RegenError> {
        self.inner.extract_one(a, b, c)
    }
    fn save_target(&self, a: &conversion_native::run::OwnedRun, b: &Path) -> Result<(), RegenError> {
        self.inner.save_target(a, b)
    }
    fn open_session(&self, a: &mut PluginPortRequest, b: &str, c: &Path, d: &Runner) -> Result<(), RegenError> {
        self.inner.open_session(a, b, c, d)
    }
    fn post_phase(&self, a: ExistingPostStage, b: &mut PluginPortRequest, c: &Path, d: &Runner, e: bool) -> Result<(), RegenError> {
        self.inner.post_phase(a, b, c, d, e)
    }
    fn repair_term_markers(&self, a: &PluginPortRequest, b: &Runner) -> Result<(), RegenError> {
        self.inner.repair_term_markers(a, b)
    }
    fn close_session(&self, a: &PluginPortRequest) {
        self.inner.close_session(a)
    }
    fn run_existing_lodgen(&self, a: &ExistingLodgen<'_>, b: &Runner) -> Result<(), RegenError> {
        self.inner.run_existing_lodgen(a, b)
    }
    fn create_sink(&self, a: SinkConfig) -> Result<u64, RegenError> {
        self.inner.create_sink(a)
    }
    fn finalize_sinks(
        &self,
        a: u64,
        b: &Path,
        c: &str,
        d: &UnifiedOptions,
        e: &PackOptions,
        f: &mut dyn FnMut(&PackProgressEvent) -> bool,
    ) -> Result<(), RegenError> {
        self.inner.finalize_sinks(a, b, c, d, e, f)
    }
    fn drop_sink(&self, a: u64) -> bool {
        self.inner.drop_sink(a)
    }
    fn check_run_invariants(&self, a: &Path, r: bool, b: &[String], c: usize, d: bool) -> Result<(Vec<String>, Vec<String>), RegenError> {
        self.inner.check_run_invariants(a, r, b, c, d)
    }
    fn deploy_post_steps(&self, a: &RegenPaths, b: &[String], c: &SharedTiming, d: &ExistingDeployArgs) -> Result<(), RegenError> {
        self.inner.deploy_post_steps(a, b, c, d)
    }
    fn write_conversion_reports(&self, a: &SharedTiming, m: Option<&MemoryReport>, b: &Path, c: f64) -> Result<(), RegenError> {
        self.inner.write_conversion_reports(a, m, b, c)
    }
    fn convert_scripts(&self, a: &mut UnifiedCtx, b: &PluginPortRequest, c: &Runner) -> Result<(), RegenError> {
        self.inner.convert_scripts(a, b, c)
    }
    fn finalize_pipboy_map(&self, a: &PluginPortRequest, b: &UnifiedCtx, c: &Runner) -> Result<(), RegenError> {
        self.inner.finalize_pipboy_map(a, b, c)
    }
}

#[derive(Default)]
struct EventSink {
    events: Mutex<Vec<Value>>,
}

impl RunnerSink for EventSink {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn emit_log(&self, level: LogLevel, message: &str) {
        let name = match level {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARNING",
            LogLevel::Error => "ERROR",
        };
        self.events.lock().unwrap().push(json!(["log", name, message]));
    }
    fn emit_status(&self, message: &str) {
        self.events.lock().unwrap().push(json!(["status", message]));
    }
    fn emit_phase_start(&self, _: &PhaseProgress) {}
    fn emit_item_progress(&self, _: &PhaseProgress) {}
    fn emit_phase_complete(&self, _: &PhaseProgress) {}
    fn emit_complete(&self, _: &str, _: &FinalReport) {}
}

fn copy_tree(from: &Path, to: &Path) {
    for entry in walkdir::WalkDir::new(from) {
        let entry = entry.unwrap();
        let target = to.join(entry.path().strip_prefix(from).unwrap());
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target).unwrap();
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// The temp root (any separators, any case) becomes `<ROOT>` and the path after it uses `/`.
struct Normaliser {
    root: Regex,
    written_at: Regex,
    deployed_at: Regex,
}

impl Normaliser {
    fn new(root: &Path) -> Self {
        let pieces: Vec<String> = root
            .to_string_lossy()
            .split(['\\', '/'])
            .filter(|piece| !piece.is_empty())
            .map(regex::escape)
            .collect();
        let sep = r"(?:\\\\|\\|/)";
        let prefix = if root.to_string_lossy().starts_with(['\\', '/']) { sep } else { "" };
        let pattern = format!(r#"(?i){prefix}{}((?:{sep}[^"\\/\s,]+)*)"#, pieces.join(sep));
        Self {
            root: Regex::new(&pattern).unwrap(),
            written_at: Regex::new(r#""written_at": "[^"]*""#).unwrap(),
            deployed_at: Regex::new(r#""deployed_at": "[^"]*""#).unwrap(),
        }
    }

    fn text(&self, text: &str) -> String {
        let rooted = self.root.replace_all(text, |caps: &Captures| {
            let tail = caps[1].replace("\\\\", "/").replace('\\', "/");
            format!("<ROOT>{tail}")
        });
        let stamped = self.written_at.replace_all(&rooted, r#""written_at": "1970-01-01T00:00:00Z""#);
        self.deployed_at.replace_all(&stamped, r#""deployed_at": "1970-01-01T00:00:00""#).into_owned()
    }

    fn normalise_tree_in_place(&self, root: &Path) {
        for entry in walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok) {
            let is_text = entry
                .path()
                .extension()
                .is_some_and(|ext| ["ini", "json", "md", "txt"].iter().any(|k| ext.eq_ignore_ascii_case(k)));
            if !entry.file_type().is_file() || !is_text {
                continue;
            }
            let bytes = fs::read(entry.path()).unwrap();
            if let Ok(text) = String::from_utf8(bytes) {
                let normalised = self.text(&text);
                if normalised != text {
                    fs::write(entry.path(), normalised).unwrap();
                }
            }
        }
    }
}

fn files_tsv(root: &Path) -> Vec<String> {
    let mut rows: Vec<String> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            let bytes = fs::read(entry.path()).unwrap();
            let rel = entry.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            format!("{rel}\t{}\t{}", bytes.len(), blake3::hash(&bytes).to_hex())
        })
        .collect();
    rows.sort_by(|a, b| a.split('\t').next().cmp(&b.split('\t').next()));
    rows
}

fn dirs_text(root: &Path) -> Vec<String> {
    let mut dirs: Vec<String> = walkdir::WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_dir())
        .map(|e| e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    dirs.sort();
    dirs
}

fn lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path).unwrap().lines().filter(|l| !l.is_empty()).map(str::to_owned).collect()
}

fn paths_for(root: &Path, name: &str, plugin_names: &[String]) -> RegenPaths {
    let alias = plugin_names.first().is_some_and(|p| p != "SeventySix.esm");
    let mod_name = if alias { "FNV_FO3" } else { "SeventySix" };
    let virtual_deploy = name.contains("mo2_virtual");
    let runtime_ini = virtual_deploy && (name.starts_with("mo2_virtual_runtime_ini") || name.starts_with("swap_labels_mo2"));
    let mut paths = RegenPaths::new(
        root.join("fo76_extracted"),
        root.join("fo76/Data"),
        root.join("Fallout4/Data"),
        root.join("Fallout4/CreationKitCustom.ini"),
        root.join("MyGames/Fallout4Custom.ini"),
        root.join("MyGames/Fallout4.ini"),
        root.join("project/mods").join(mod_name),
    );
    paths.target_extracted_dir = Some(root.join("fo4_extracted"));
    paths.mod_name = mod_name.into();
    paths.resource_dir = Some(root.join("resource"));
    if virtual_deploy {
        paths.deploy_data_dir = Some(root.join("mo2/mods").join(mod_name));
    }
    if runtime_ini {
        paths.runtime_ini_path = Some(root.join("mo2/profiles/Default/fallout4custom.ini"));
    }
    if alias {
        paths.archive_base_name = "FalloutNV".into();
    }
    paths
}

fn existing_options(name: &str) -> Option<RegenOptions> {
    let base = RegenOptions::default();
    match name {
        "deploy_existing_loose_options" => Some(RegenOptions { deploy_loose: true, update_runtime_ini: false, ..base }),
        "deploy_existing_pack_failure_continue" => {
            Some(RegenOptions { workers: Some(3), continue_on_error: true, ba2_mode: Ba2Mode::Expanded, ..base })
        }
        "deploy_existing_pack_failure_raise" => Some(RegenOptions { workers: Some(3), continue_on_error: false, ..base }),
        "deploy_existing_pack_ok_packed_mode" => Some(RegenOptions { workers: Some(2), ..base }),
        _ => None,
    }
}

fn strs(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect()
}

fn zero_elapsed(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map.iter_mut() {
                if key == "elapsed_seconds" {
                    *inner = json!(0.0);
                } else {
                    zero_elapsed(inner);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(zero_elapsed),
        _ => {}
    }
}

pub fn run_case_with(name: &str, real_always_loose: bool) {
    let Some(parity) = parity_dir() else { return };
    let case_dir = parity.join("b8/cases/deploy").join(name);
    let fixture = parity.join("b8/fixture/tg2/deploy").join(name);
    let case: Value = serde_json::from_str(&fs::read_to_string(case_dir.join("case.json")).unwrap()).unwrap();
    let golden: Value = serde_json::from_str(&fs::read_to_string(case_dir.join("result.json")).unwrap()).unwrap();
    let golden_after = lines(&case_dir.join("after.tsv"));

    let temp = temp_root();
    let root = temp.path().to_path_buf();
    copy_tree(&fixture, &root);
    let norm = Normaliser::new(&root);

    let call = &case["call"];
    let is_post = call["fn"] == "_deploy_post_steps";
    let plugin_names = if is_post { strs(&call["plugin_names"]) } else { vec!["SeventySix.esm".to_owned()] };
    let mut paths = paths_for(&root, name, &plugin_names);
    if name == "deploy_existing_source_game_overlap" {
        paths.target_data_dir = root.join("fo76/Data/Out");
    }

    let listing_in_golden = golden_after.iter().any(|row| row.starts_with(&format!("{LISTING}\t")));
    let backend = DeployBackend {
        real_always_loose,
        inner: FakeRegenBackend::default(),
        listing: listing_in_golden.then(|| fs::read(case_dir.join("text").join(LISTING)).unwrap()),
        failure: golden["calls"][0]["error"]["message"]
            .as_str()
            .filter(|message| message.starts_with("Converted startup asset unavailable"))
            .map(str::to_owned),
    };

    let sink = Arc::new(EventSink::default());
    let timing: SharedTiming = Arc::new(Mutex::new(TimingReport::new()));
    let runner: &Runner = sink.as_ref();
    let outcome: Result<Value, RegenError> = if is_post {
        let kwargs = &call["kwargs"];
        let args = DeployPostArgs {
            archives_already_deployed: kwargs["archives_already_deployed"].as_bool().unwrap_or(false),
            update_runtime_ini: kwargs["update_runtime_ini"].as_bool().unwrap_or(true),
            register_runtime_archives: kwargs["register_runtime_archives"].as_bool().unwrap_or(true),
            swap_labels: kwargs.get("swap_labels").map(strs),
            deploy_loose: kwargs["deploy_loose"].as_bool().unwrap_or(false),
            no_plugin: false,
        };
        if real_always_loose {
            NativeRegenBackend::default().deploy_post_steps(&paths, &plugin_names, &timing, &args).map(|()| Value::Null)
        } else {
            let mut report = timing.lock().unwrap();
            deploy_post_steps(&paths, &plugin_names, &mut report, &args, &backend).map(|()| Value::Null)
        }
    } else {
        let options = existing_options(name);
        let result = match name {
            "deploy_existing_pack_failure_continue" | "deploy_existing_pack_failure_raise" => deploy_existing_with_pack(
                &paths,
                None,
                true,
                options.as_ref(),
                Some(timing.clone()),
                Some(runner),
                &backend,
                &mut |_| Err(RegenError::Native("synthetic pack failure".into())),
            ),
            "deploy_existing_pack_ok_packed_mode" => deploy_existing_with_pack(
                &paths,
                None,
                true,
                options.as_ref(),
                Some(timing.clone()),
                Some(runner),
                &backend,
                &mut |_| Ok(true),
            ),
            _ => deploy_existing(&paths, None, true, options.as_ref(), Some(timing.clone()), Some(runner), &backend),
        };
        result.map(|r| {
            json!({"exit_code": r.exit_code, "output_root": norm.text(&r.output_root.to_string_lossy()),
                   "deployed": r.deployed, "failures": r.failures.iter().map(|f| norm.text(f)).collect::<Vec<_>>(),
                   "warnings": r.warnings})
        })
    };

    let expected_call = &golden["calls"][0];
    match (&outcome, expected_call.get("error")) {
        (Err(err), Some(expected)) => {
            let message = norm.text(&error_text(err));
            let wanted = expected["message"].as_str().unwrap();
            assert_eq!(message, wanted, "{name}: error message");
        }
        (Ok(value), None) => {
            if !is_post {
                let mut want = expected_call["returned"].clone();
                let mut got = value.clone();
                zero_elapsed(&mut want);
                zero_elapsed(&mut got);
                if let Some(map) = got.as_object_mut() {
                    map.remove("elapsed_seconds");
                }
                if let Some(map) = want.as_object_mut() {
                    map.remove("elapsed_seconds");
                }
                assert_eq!(got, want, "{name}: result");
            }
        }
        (got, want) => panic!("{name}: outcome {got:?} vs golden {want:?}"),
    }

    let mut events = timing.lock().unwrap().events.clone();
    let mut want_events = golden["timing_records"][0].clone();
    events.iter_mut().for_each(zero_elapsed);
    want_events.as_array_mut().unwrap().iter_mut().for_each(zero_elapsed);
    let events: Vec<Value> = events
        .into_iter()
        .map(|mut e| {
            if let Some(dir) = e["deploy_data_dir"].as_str() {
                e["deploy_data_dir"] = json!(norm.text(dir));
            }
            e
        })
        .collect();
    assert_eq!(Value::Array(events), want_events, "{name}: timing records");

    let got_runner: Vec<Value> = sink.events.lock().unwrap().iter().map(|e| json!(e.as_array().unwrap().iter().map(|v| v.as_str().map_or(v.clone(), |s| json!(norm.text(s)))).collect::<Vec<_>>())).collect();
    assert_eq!(Value::Array(got_runner), golden["runner_events"], "{name}: runner events");

    norm.normalise_tree_in_place(&root);
    assert_eq!(files_tsv(&root), golden_after, "{name}: file tree");
    assert_eq!(dirs_text(&root), lines(&case_dir.join("after_dirs.txt")), "{name}: directories");
}

macro_rules! cases {
    ($($case:ident),* $(,)?) => {
        $(
            #[test]
            fn $case() {
                run_case_with(stringify!($case), false);
            }
        )*
    };
}

cases!(
    always_loose_asset_unavailable,
    always_loose_catalog,
    always_loose_stale_listing_removed,
    deploy_existing_loose_options,
    deploy_existing_missing_plugin,
    deploy_existing_no_options,
    deploy_existing_no_options_no_archives,
    deploy_existing_pack_failure_continue,
    deploy_existing_pack_failure_raise,
    deploy_existing_pack_ok_packed_mode,
    deploy_existing_source_game_overlap,
    game_ini_archives_already_deployed,
    game_ini_base_absent,
    game_ini_expanded_register,
    game_ini_files_absent,
    game_ini_lf_custom_ini,
    game_ini_packed_no_register,
    game_ini_update_runtime_ini_off,
    legacy_catalogs_and_fog_bundle,
    loose_corrupt_previous_manifest,
    loose_first_deploy,
    loose_mo2_virtual,
    loose_with_previous_manifest,
    mo2_virtual_no_ini,
    mo2_virtual_runtime_ini,
    mo2_virtual_runtime_ini_new_file,
    plugin_alias_exposed_name_exists,
    plugin_alias_legacy_only_kept,
    plugin_alias_missing_mod_dir,
    plugin_alias_missing_plugin_binary,
    plugin_alias_sweeps_legacy_archives,
    plugin_alias_unregistered_plugin,
    plugin_stem_equals_mod_no_alias,
    precombine_sidecars_absent_removes_stale,
    precombine_sidecars_only_under_data_subdir,
    precombine_sidecars_present,
    swap_labels_meshes,
    swap_labels_mo2_virtual_ini,
    swap_labels_no_existing_lod,
    swap_labels_textures_only,
    swap_labels_unreadable_outgoing_archive,
    swap_labels_with_deploy_loose,
);
