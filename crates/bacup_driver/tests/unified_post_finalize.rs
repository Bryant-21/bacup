mod unified_common;

use conversion_native::game::Game;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use unified_common::RecordingSink;
use bacup_driver::LogLevel;
use bacup_driver::model::models::{ConversionContext, PluginPortRequest};
use bacup_driver::unified::context::UnifiedCtx;
use bacup_driver::unified::error::{UnifiedError, UnifiedResult};
use bacup_driver::unified::post::collision::{
    CollisionSummary, collision_meshes_root, run_collision_validation, validate_collision_root,
};
use bacup_driver::unified::post::plugin_finalize::{
    FinalizeEnv, PluginSession, finalize_builds_object_lod_proxies, finalize_held_plugin_via, finalize_plugin_records_via, held_final_plugin,
    holds_final_plugin, regenerate_modt_via, rebuild_cell_offsets_via, write_esm_via, write_unfinalized_plugin,
};
use conversion_native::phase::final_plugin::EsmPatch;
use conversion_native::phase::final_plugin::FinalPlugin;
use conversion_native::run::OwnedPluginHandle;
use bacup_driver::unified::post::precombine_previs::{
    PrecombineState, build_precombines, generate_previs, reuse_previous_precombines_via,
};
use conversion_native::phase::{PhaseId, PhaseReport};
use conversion_native::run::{OwnedRun, RunConfig, RunParams, create_run};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fail {
    None,
    Offset,
    Save,
    CancelAfterPhase,
    CancelAfterSave,
    CancelDuringPhase,
}

struct FakeSession<'a> {
    calls: &'a Mutex<Vec<String>>,
    params: &'a Mutex<Vec<(String, Value)>>,
    fail: Fail,
    runner: &'a RecordingSink,
    native_cancelled: AtomicBool,
}

impl PluginSession for FakeSession<'_> {
    fn share_output_nif_dependencies(&self, source_run: &OwnedRun) -> UnifiedResult<()> {
        self.calls.lock().unwrap().push(format!("share:{}", source_run.id()));
        Ok(())
    }

    fn attach_sink(&self, sink_id: u64) -> UnifiedResult<()> {
        self.calls.lock().unwrap().push(format!("sink:{sink_id}"));
        Ok(())
    }

    fn run_phase(&self, name: PhaseId, params: Value, _mod_root: &Path) -> UnifiedResult<PhaseReport> {
        let name = name.name();
        self.calls.lock().unwrap().push(format!("phase:{name}"));
        self.params.lock().unwrap().push((name.to_string(), params));
        let finalizing = name == "finalize_plugin_records";
        if finalizing && self.fail == Fail::CancelDuringPhase {
            for _ in 0..100 {
                if self.native_cancelled.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            return Err(UnifiedError::Native("cancelled".into()));
        }
        if finalizing && self.fail == Fail::CancelAfterPhase {
            self.runner.cancel();
        }
        let records_changed = if name == "emit_modt_manifest" { 12 } else { 5 };
        Ok(PhaseReport { records_changed, warnings: u32::from(name != "emit_modt_manifest"), ..Default::default() })
    }

    fn drain_logs(&self) -> Vec<(LogLevel, String)> {
        vec![(LogLevel::Info, "final plugin child reports".into())]
    }

    fn save_target(&self, path: &Path, rebuild_offsets: bool) -> UnifiedResult<PhaseReport> {
        if rebuild_offsets && self.fail == Fail::Offset {
            return Err(UnifiedError::Native("rebuild cell offsets failed".into()));
        }
        self.calls.lock().unwrap().push("save".into());
        let strings = path.parent().unwrap().join("Strings");
        fs::create_dir_all(&strings)?;
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        fs::write(strings.join(format!("{stem}_en.STRINGS")), b"orphan")?;
        if self.fail == Fail::Save {
            return Err(UnifiedError::Native("save failed".into()));
        }
        fs::write(path, b"final plugin")?;
        if self.fail == Fail::CancelAfterSave {
            self.runner.cancel();
        }
        Ok(PhaseReport { records_changed: if rebuild_offsets { 2 } else { 0 }, ..Default::default() })
    }

    fn cancel(&self) {
        self.calls.lock().unwrap().push("cancel".into());
        self.native_cancelled.store(true, Ordering::SeqCst);
    }

    fn apply_esm_patch(&self, patch: &EsmPatch) -> UnifiedResult<usize> {
        self.calls.lock().unwrap().push(format!("patch:{}", patch.records.len()));
        Ok(patch.dated_cells.len())
    }
}

struct Harness {
    request: PluginPortRequest,
    ctx: UnifiedCtx,
    config: RunConfig,
    runner: RecordingSink,
    calls: Mutex<Vec<String>>,
    params: Mutex<Vec<(String, Value)>>,
    opens: Mutex<usize>,
}

impl Harness {
    fn new(source_game: &str) -> Self {
        nif_run(); // built here so its creation time cannot race the cancel timing
        let mut request = PluginPortRequest::new(Game::from_str(source_game).unwrap(), Game::Fo4, Vec::new(), PathBuf::new());
        request.options.build_esp = true;
        let conversion = ConversionContext { output_plugin_name: "Output.esm".into(), ..Default::default() };
        Self {
            request,
            ctx: UnifiedCtx::new(conversion, PathBuf::from("Source.esm")),
            config: RunConfig::default(),
            runner: RecordingSink::default(),
            calls: Mutex::default(),
            params: Mutex::default(),
            opens: Mutex::default(),
        }
    }

    fn env(&self, label: Option<&'static str>, nif_run: Option<&'static OwnedRun>) -> FinalizeEnv<'_> {
        FinalizeEnv { request: &self.request, ctx: &self.ctx, run_config: &self.config, nif_run, progress_label: label, keep_lod_records: false, sink_id: None }
    }

    fn session(&self, fail: Fail) -> UnifiedResult<FakeSession<'_>> {
        *self.opens.lock().unwrap() += 1;
        Ok(FakeSession {
            calls: &self.calls,
            params: &self.params,
            fail,
            runner: &self.runner,
            native_cancelled: AtomicBool::new(false),
        })
    }

    fn calls(&self, prefix: &str) -> Vec<String> {
        self.calls.lock().unwrap().iter().filter(|c| c.starts_with(prefix)).cloned().collect()
    }

    fn logs(&self) -> Vec<String> {
        self.runner
            .events()
            .iter()
            .filter(|e| e["type"] == "log")
            .map(|e| e["message"].as_str().unwrap().to_string())
            .collect()
    }
}

fn built_mod(dir: &Path) -> PathBuf {
    let output = dir.join("Output.esm");
    fs::write(&output, b"built plugin").unwrap();
    fs::write(dir.join("Source.esm"), b"source plugin").unwrap();
    fs::create_dir_all(dir.join("Strings")).unwrap();
    fs::write(dir.join("Strings").join("Output_en.STRINGS"), b"built strings").unwrap();
    output
}

fn assert_no_temp_leftovers(dir: &Path) {
    let leftovers: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".Output.esm."))
        .collect();
    assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
    let strings = dir.join("Strings");
    let orphans: Vec<_> = fs::read_dir(&strings)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".Output.esm."))
        .collect();
    assert!(orphans.is_empty(), "temp strings left: {orphans:?}");
    assert_eq!(fs::read(strings.join("Output_en.STRINGS")).unwrap(), b"built strings");
}

fn nif_run() -> &'static OwnedRun {
    static RUN: std::sync::OnceLock<OwnedRun> = std::sync::OnceLock::new();
    RUN.get_or_init(|| {
        let params = RunParams {
            source: Game::Fo4,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: Vec::new(),
            config: RunConfig::default(),
        };
        create_run(params).unwrap()
    })
}

fn share_call() -> String {
    format!("share:{}", nif_run().id())
}

fn finalize(h: &Harness, dir: &Path, fail: Fail, label: Option<&'static str>) -> UnifiedResult<()> {
    finalize_plugin_records_via(&h.env(label, Some(nif_run())), &h.runner, dir, &dir.join("Source.esm"), |_| h.session(fail))
}

#[test]
fn final_batch_uses_one_session_and_preserves_operation_flags() {
    for (source, expect_term) in [("fo76", true), ("skyrimse", false)] {
        let dir = tempfile::tempdir().unwrap();
        let output = built_mod(dir.path());
        let h = Harness::new(source);
        finalize(&h, dir.path(), Fail::None, Some("Finalize Plugin Records")).unwrap();

        assert_eq!(*h.opens.lock().unwrap(), 1);
        let share = share_call();
        let mut expected = vec![share.as_str(), "phase:emit_modt_manifest", "phase:finalize_plugin_records", "save"];
        if expect_term {
            // FO76 models at an indexed connect point, and backpack ground models, get their copies before the manifest.
            expected.splice(1..1, ["phase:index_mod_connect_points", "phase:emit_backpack_ground_models"]);
        }
        assert_eq!(h.calls(""), expected);
        let params = h.params.lock().unwrap();
        if expect_term {
            assert_eq!(params[0].1["source_plugin_path"], json!(dir.path().join("Source.esm").to_string_lossy()));
        }
        let p = &params.last().unwrap().1;
        assert_eq!(p["manifest_entries"], 12);
        assert_eq!(p["repair_term_markers"], expect_term);
        assert_eq!(p["rebuild_cell_offsets"], false);
        assert_eq!(p["fail_on_duplicate_form_ids"], false);
        assert_eq!(p["convert_legacy_landscape_specular"], false);
        let expected_source = expect_term.then(|| dir.path().join("Source.esm").to_string_lossy().into_owned());
        assert_eq!(p["source_plugin_path"], json!(expected_source));
        assert_eq!(p["regenerate_modt"], true);
        assert_eq!(p["is_upgrade"], false);
        assert_eq!(fs::read(&output).unwrap(), b"final plugin");
        assert_no_temp_leftovers(dir.path());
        assert_eq!(h.logs().last().unwrap(), "final plugin records published atomically: records_changed=7 warnings=1");
        assert!(h.logs().contains(&"final plugin child reports".to_string()));

        let items: Vec<(u64, u64)> = h
            .runner
            .events()
            .iter()
            .filter(|e| e["type"] == "item_progress")
            .map(|e| (e["data"]["completed_items"].as_u64().unwrap(), e["data"]["total_items"].as_u64().unwrap()))
            .collect();
        assert_eq!(items, [(0, 3), (1, 3), (2, 3), (3, 3)]);
    }
}

/// The record track only plans the object-LOD proxies: they are decimated from the converted models,
/// which the asset waves write after it, so Finalize Plugin Records builds them, on the run's sink.
#[test]
fn object_lod_proxies_are_built_in_finalize_after_the_asset_waves() {
    let dir = tempfile::tempdir().unwrap();
    built_mod(dir.path());
    let mut h = Harness::new("fnv");
    h.request.options.synthesize_object_lod = true;
    assert!(finalize_builds_object_lod_proxies(&h.request));
    let env = FinalizeEnv { sink_id: Some(7), ..h.env(None, Some(nif_run())) };
    finalize_plugin_records_via(&env, &h.runner, dir.path(), &dir.path().join("Source.esm"), |_| h.session(Fail::None)).unwrap();

    let share = share_call();
    assert_eq!(
        h.calls(""),
        [share.as_str(), "sink:7", "phase:synthesize_object_lod", "phase:emit_modt_manifest", "phase:finalize_plugin_records", "save"]
    );
    assert_eq!(h.params.lock().unwrap()[0].1["proxy_plan"], true);

    h.request.options.post_phases_skip = vec!["Finalize Plugin Records".into()];
    assert!(!finalize_builds_object_lod_proxies(&h.request), "without finalize the record track builds them itself");
}

#[test]
fn landscape_specular_runs_only_for_legacy_sources_with_texture_conversion() {
    for source in ["fnv", "fo3", "skyrimse", "oblivion", "fo76"] {
        let dir = tempfile::tempdir().unwrap();
        built_mod(dir.path());
        let mut h = Harness::new(source);
        h.request.options.convert_textures = true;
        finalize(&h, dir.path(), Fail::None, None).unwrap();
        let params = h.params.lock().unwrap();
        assert_eq!(params.last().unwrap().1["convert_legacy_landscape_specular"], source != "fo76", "{source}");
        assert_eq!(fs::read(dir.path().join("Output.esm")).unwrap(), b"final plugin");
    }
}

#[test]
fn final_batch_failure_keeps_built_plugin_and_cleans_temps() {
    for (fail, label) in [(Fail::Offset, "rebuild cell offsets failed"), (Fail::Save, "save failed")] {
        let dir = tempfile::tempdir().unwrap();
        let output = built_mod(dir.path());
        let h = Harness::new("fo76");
        let error = finalize(&h, dir.path(), fail, None).unwrap_err();
        assert!(error.message().contains(label), "{}", error.message());
        assert_eq!(fs::read(&output).unwrap(), b"built plugin");
        assert_eq!(*h.opens.lock().unwrap(), 1);
        assert_eq!(h.calls("phase:finalize_plugin_records").len(), 1);
        assert_eq!(h.calls("save").len(), usize::from(fail == Fail::Save));
        assert_no_temp_leftovers(dir.path());
    }
}

#[test]
#[allow(clippy::permissions_set_readonly_false)]
fn final_batch_publish_failure_keeps_built_plugin_and_cleans_temps() {
    let dir = tempfile::tempdir().unwrap();
    let output = built_mod(dir.path());
    let mut permissions = fs::metadata(&output).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&output, permissions).unwrap();
    let h = Harness::new("fo76");
    let result = finalize(&h, dir.path(), Fail::None, None);
    let mut permissions = fs::metadata(&output).unwrap().permissions();
    permissions.set_readonly(false);
    fs::set_permissions(&output, permissions).unwrap();
    // A read-only target blocks the rename on Windows; elsewhere rename replaces it regardless.
    if cfg!(windows) {
        assert!(matches!(result, Err(UnifiedError::Io(_))));
        assert_eq!(fs::read(&output).unwrap(), b"built plugin");
    }
    assert_no_temp_leftovers(dir.path());
}

#[test]
fn cancellation_before_publication_keeps_built_plugin() {
    for fail in [Fail::CancelAfterPhase, Fail::CancelAfterSave] {
        let dir = tempfile::tempdir().unwrap();
        let output = built_mod(dir.path());
        let h = Harness::new("fo76");
        let error = finalize(&h, dir.path(), fail, None).unwrap_err();
        assert!(matches!(error, UnifiedError::Cancelled(_)));
        assert!(error.message().contains("conversion cancelled"));
        assert_eq!(fs::read(&output).unwrap(), b"built plugin");
        assert_eq!(h.calls("save").len(), usize::from(fail == Fail::CancelAfterSave));
        assert_no_temp_leftovers(dir.path());
    }
}

#[test]
fn cancellation_is_forwarded_to_the_running_native_phase() {
    let dir = tempfile::tempdir().unwrap();
    let output = built_mod(dir.path());
    let h = Harness::new("fo76");
    let error = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(20));
            h.runner.cancel();
        });
        finalize(&h, dir.path(), Fail::CancelDuringPhase, None).unwrap_err()
    });
    assert!(error.message().contains("cancelled"));
    assert!(h.calls("cancel").len() == 1);
    assert_eq!(fs::read(&output).unwrap(), b"built plugin");
    assert_no_temp_leftovers(dir.path());
}

#[test]
fn modt_and_offsets_have_their_own_gates_and_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let output = built_mod(dir.path());
    let mut h = Harness::new("fo76");
    regenerate_modt_via(&h.env(None, None), &h.runner, dir.path(), |_| h.session(Fail::None)).unwrap();
    assert_eq!(h.calls("phase"), ["phase:emit_modt_manifest", "phase:regenerate_modt"]);
    assert_eq!(h.params.lock().unwrap()[1].1["is_upgrade"], false);
    assert_eq!(h.logs().last().unwrap(), "post-asset MODT regeneration: manifest_entries=12 records_changed=5");
    assert_eq!(fs::read(&output).unwrap(), b"final plugin");

    fs::write(&output, b"built plugin").unwrap();
    rebuild_cell_offsets_via(&h.env(None, None), &h.runner, dir.path(), |_| h.session(Fail::None)).unwrap();
    assert_eq!(h.logs().last().unwrap(), "cell offset tables rebuilt: worldspaces=2 warnings=0");

    let opened = *h.opens.lock().unwrap();
    h.request.target_game = Game::SkyrimSe;
    regenerate_modt_via(&h.env(None, None), &h.runner, dir.path(), |_| h.session(Fail::None)).unwrap();
    assert_eq!(*h.opens.lock().unwrap(), opened, "gated calls must not open a run");

    fs::remove_file(&output).unwrap();
    h.request.target_game = Game::Fo4;
    let error = regenerate_modt_via(&h.env(None, None), &h.runner, dir.path(), |_| h.session(Fail::None)).unwrap_err();
    assert!(matches!(error, UnifiedError::Io(_)));
    assert!(error.message().contains("MODT regeneration requires the built output plugin"));
}

#[test]
fn held_final_plugin_is_written_once_with_its_string_tables() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new("fo76");
    finalize_held_plugin_via(&h.env(None, Some(nif_run())), &h.runner, dir.path(), &dir.path().join("Source.esm"), || {
        h.session(Fail::None)
    })
    .unwrap();
    assert_eq!(*h.opens.lock().unwrap(), 1);
    assert_eq!(
        h.calls(""),
        [
            share_call().as_str(),
            "phase:index_mod_connect_points",
            "phase:emit_backpack_ground_models",
            "phase:emit_modt_manifest",
            "phase:finalize_plugin_records",
            "save"
        ]
    );
    assert_eq!(fs::read(dir.path().join("Output.esm")).unwrap(), b"final plugin");
    // The fake save writes "orphan" string tables beside the temp file; a held plugin's travel with it.
    assert_eq!(fs::read(dir.path().join("Strings").join("Output_en.STRINGS")).unwrap(), b"orphan");
    let temps = || {
        [dir.path().to_path_buf(), dir.path().join("Strings")]
            .iter()
            .flat_map(|d| fs::read_dir(d).unwrap().flatten())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".Output.esm."))
            .count()
    };
    assert_eq!(temps(), 0);

    let error = finalize_held_plugin_via(&h.env(None, None), &h.runner, dir.path(), Path::new("S.esm"), || {
        h.session(Fail::Offset)
    })
    .unwrap_err();
    assert!(error.message().contains("rebuild cell offsets failed"));
    assert_eq!(temps(), 0);
}


#[test]
fn a_run_ending_before_finalize_writes_the_held_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new("fo76");
    let path = dir.path().join("Held.esp");
    *h.ctx.final_plugin.lock().unwrap() = Some(FinalPlugin { handle: OwnedPluginHandle::new("Held.esp", "fo4"), path: path.clone() });
    assert!(held_final_plugin(&h.ctx).is_some());
    write_unfinalized_plugin(&h.ctx, &h.runner);
    assert!(h.ctx.final_plugin.lock().unwrap().is_none());
    assert_eq!(&fs::read(&path).unwrap()[..4], b"TES4");
    assert!(h.logs().last().unwrap().starts_with("unfinalized plugin written"));
    write_unfinalized_plugin(&h.ctx, &h.runner);
    assert_eq!(h.logs().len(), 1, "nothing held, nothing written");
}

#[test]
fn build_esp_holds_the_plugin_only_when_finalize_writes_it_and_nothing_reads_the_file_first() {
    let mut h = Harness::new("fo76");
    assert!(holds_final_plugin(&h.request, false));
    assert!(!holds_final_plugin(&h.request, true), "authoring YAML");
    h.request.options.post_phases_skip = vec!["Finalize Plugin Records".into()];
    assert!(!holds_final_plugin(&h.request, false));
    h.request.options.post_phases_skip.clear();
    h.request.options.validate_output = true;
    assert!(!holds_final_plugin(&h.request, false));
    h.request.options.validate_output = false;
    h.request.target_game = Game::Starfield;
    assert!(!holds_final_plugin(&h.request, false));
}

fn reuse_workspace(root: &Path, with_vis: bool) -> (PathBuf, PathBuf) {
    let mod_root = root.join("SeventySix");
    fs::create_dir_all(mod_root.join("data/Meshes/Precombined/SeventySix.esm")).unwrap();
    if with_vis {
        fs::create_dir_all(mod_root.join("data/Vis/SeventySix.esm")).unwrap();
    }
    for name in ["SeventySix - Geometry.csg", "SeventySix.cdx"] {
        fs::write(mod_root.join(name), b"old").unwrap();
    }
    fs::write(mod_root.join("SeventySix.esm"), b"new").unwrap();
    fs::write(mod_root.join(".upgrade_previous.esm"), b"previous").unwrap();
    (mod_root.clone(), mod_root.join(".upgrade_previous.esm"))
}

#[test]
fn reuse_falls_back_when_files_are_missing_or_stamps_do_not_fit() {
    let dir = tempfile::tempdir().unwrap();
    let (mod_root, previous) = reuse_workspace(dir.path(), false);
    let plugin = mod_root.join("SeventySix.esm");
    let mut h = Harness::new("fo76");
    h.request.options.generate_previs = true;
    let reuse = |h: &Harness| {
        reuse_previous_precombines_via(&h.env(None, None), &h.runner, &mod_root, &plugin, &previous, || {
            previs_native::plugin::Plugin::open(&plugin)
        })
        .unwrap()
        .is_some()
    };
    assert!(!reuse(&h));
    assert!(h.logs().last().unwrap().contains("Vis UVDs"), "{:?}", h.logs());
    assert!(h.logs().last().unwrap().starts_with("precombine: regenerating; nothing to reuse for"));

    fs::create_dir_all(mod_root.join("data/Vis/SeventySix.esm")).unwrap();
    assert!(!reuse(&h));
    assert_eq!(fs::read(&plugin).unwrap(), b"new");
    assert!(!mod_root.join("SeventySix.esm.grafted").exists());
    assert!(h.logs().last().unwrap().contains("do not fit"), "{:?}", h.logs());
    assert_eq!(fs::read(mod_root.join("SeventySix - Geometry.csg")).unwrap(), b"old");
}

// A plugin with one precombined REFR in one CELL, stamped or not.
fn reuse_plugin(x: u8, stamped: bool) -> Vec<u8> {
    fn sub(signature: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        [&signature[..], &(payload.len() as u16).to_le_bytes(), payload].concat()
    }
    fn rec(signature: &[u8; 4], form_id: u32, payload: &[u8]) -> Vec<u8> {
        let mut bytes = signature.to_vec();
        bytes.extend((payload.len() as u32).to_le_bytes());
        bytes.extend([0; 4]);
        bytes.extend(form_id.to_le_bytes());
        bytes.extend([0; 8]);
        bytes.extend(payload);
        bytes
    }
    fn grup(kind: u32, label: u32, body: &[u8]) -> Vec<u8> {
        let mut bytes = b"GRUP".to_vec();
        bytes.extend((24 + body.len() as u32).to_le_bytes());
        bytes.extend(label.to_le_bytes());
        bytes.extend(kind.to_le_bytes());
        bytes.extend([0; 8]);
        bytes.extend(body);
        bytes
    }
    let xcri = [1u32, 2, 5, 0x801, 5].iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
    let cell_fields = if stamped { [sub(b"DATA", &[1, 0]), sub(b"PCMB", &[9, 9]), sub(b"XCRI", &xcri)].concat() } else { sub(b"DATA", &[1, 0]) };
    let stat = grup(0, u32::from_le_bytes(*b"STAT"), &rec(b"STAT", 0x810, &sub(b"MODL", b"a.nif\0")));
    let reference = rec(b"REFR", 0x801, &[sub(b"NAME", &0x810u32.to_le_bytes()), sub(b"DATA", &[x; 24])].concat());
    let cell = [rec(b"CELL", 0x800, &cell_fields), grup(6, 0x800, &grup(9, 0x800, &reference))].concat();
    [rec(b"TES4", 0, &sub(b"HEDR", &[0; 12])), stat, grup(0, u32::from_le_bytes(*b"CELL"), &grup(2, 0, &grup(3, 0, &cell)))].concat()
}

fn reuse_only_harness(root: &Path, previous: Option<Vec<u8>>, built: Vec<u8>) -> (Harness, PathBuf) {
    let mod_root = root.join("Mod");
    fs::create_dir_all(mod_root.join("data/Meshes/Precombined/Output.esm")).unwrap();
    fs::create_dir_all(mod_root.join("data/Vis/Output.esm")).unwrap();
    for name in ["Output - Geometry.csg", "Output.cdx"] {
        fs::write(mod_root.join(name), b"old").unwrap();
    }
    fs::write(mod_root.join("Output.esm"), built).unwrap();
    let staged = mod_root.join(".upgrade_previous.esm");
    if let Some(bytes) = previous {
        fs::write(&staged, bytes).unwrap();
    }
    let mut h = Harness::new("fnv");
    h.request.options.build_precombines = true;
    h.request.options.generate_previs = true;
    h.request.options.precombine_reuse_only = true;
    h.request.options.reuse_precombines_from = Some(staged);
    (h, mod_root)
}

fn stamp_count(h: &Harness) -> usize {
    h.ctx.esm_patches.lock().unwrap().iter().map(|patch| patch.records.len()).sum()
}

#[test]
fn reuse_only_grafts_unchanged_stamps_without_generating() {
    let dir = tempfile::tempdir().unwrap();
    let (h, mod_root) = reuse_only_harness(dir.path(), Some(reuse_plugin(1, true)), reuse_plugin(1, false));
    let state = build_precombines(&h.env(None, None), &h.runner, &mod_root).unwrap();
    assert!(state.reused, "{:?}", h.logs());
    assert_eq!(stamp_count(&h), 1, "{:?}", h.logs());
    assert!(h.logs().iter().any(|line| line.contains("reused the previous precombines and previs on 1 CELL")), "{:?}", h.logs());
}

fn assert_refused(h: &Harness, mod_root: &Path, reason: &str) {
    let state = build_precombines(&h.env(None, None), &h.runner, mod_root).unwrap();
    assert!(!state.reused);
    generate_previs(&h.env(None, None), &h.runner, mod_root, state).unwrap();
    assert_eq!(stamp_count(h), 0, "{:?}", h.logs());
    assert!(h.logs().iter().any(|line| line.contains(reason)), "wanted {reason}: {:?}", h.logs());
    assert!(h.logs().iter().any(|line| line.contains("this plugin carries none")), "{:?}", h.logs());
    assert_eq!(fs::read(mod_root.join("Output - Geometry.csg")).unwrap(), b"old", "a refused reuse keeps the previous build's files");
}

#[test]
fn reuse_only_refuses_moved_geometry_and_a_missing_unreadable_or_unstamped_previous_esm() {
    let cases = [
        (Some(reuse_plugin(1, true)), reuse_plugin(2, false), "reference 00000801 moved or re-based"),
        (None, reuse_plugin(1, false), "previous ESM"),
        (Some(b"garbage".to_vec()), reuse_plugin(1, false), "do not fit"),
        (Some(reuse_plugin(1, false)), reuse_plugin(1, false), "no precombine or previs stamps"),
    ];
    for (previous, built, reason) in cases {
        let dir = tempfile::tempdir().unwrap();
        let (h, mod_root) = reuse_only_harness(dir.path(), previous, built);
        assert_refused(&h, &mod_root, reason);
    }
}

#[test]
fn previs_is_skipped_after_reuse_and_needs_the_built_plugin_otherwise() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::new("fo76");
    h.request.options.generate_previs = true;
    h.ctx = UnifiedCtx::new(
        ConversionContext { output_plugin_name: "Missing.esm".into(), ..Default::default() },
        PathBuf::new(),
    );
    let error = generate_previs(&h.env(None, None), &h.runner, dir.path(), PrecombineState::default()).unwrap_err();
    assert!(matches!(error, UnifiedError::Io(ref e) if e.kind() == std::io::ErrorKind::NotFound));
    generate_previs(&h.env(None, None), &h.runner, dir.path(), PrecombineState { reused: true, ..PrecombineState::default() })
        .unwrap();
    h.request.options.generate_previs = false;
    generate_previs(&h.env(None, None), &h.runner, dir.path(), PrecombineState::default()).unwrap();
}

#[test]
fn collision_validation_reports_bad_nifs_and_writes_the_report() {
    let dir = tempfile::tempdir().unwrap();
    let meshes = dir.path().join("data").join("meshes");
    fs::create_dir_all(meshes.join("sub")).unwrap();
    let truncated = |tail: u8| [b"Gamebryo File Format, Version 20.2.0.7\n".as_slice(), &[tail]].concat();
    fs::write(meshes.join("sub").join("Bad.NIF"), truncated(0)).unwrap();
    fs::write(meshes.join("a.nif"), truncated(1)).unwrap();
    fs::write(meshes.join("skip.txt"), b"x").unwrap();
    assert!(collision_meshes_root(dir.path()).is_dir());

    let report = dir.path().join("report");
    for workers in [1, 4] {
        let summary = validate_collision_root(&meshes, Some(&report), Some(workers)).unwrap();
        assert_eq!(
            summary,
            CollisionSummary {
                errors: 2,
                warnings: 0,
                by_rule: vec![("nif_parse_error".into(), 2)],
                nifs: 2,
                blobs: 0,
                workers
            }
        );
        let lines = fs::read_to_string(report.join("report.jsonl")).unwrap();
        let rows: Vec<Value> = lines.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["nif"], "a.nif");
        assert_eq!(rows[1]["nif"], "sub/Bad.NIF");
        assert!(lines.starts_with(r#"{"message": ""#), "keys must be sorted: {lines}");
        let summary_text = fs::read_to_string(report.join("summary.txt")).unwrap();
        let parsed: Value = serde_json::from_str(&summary_text).unwrap();
        assert_eq!(parsed["by_rule"]["nif_parse_error"], 2);
        assert_eq!(parsed["workers"], workers);
    }

    run_collision_validation(&meshes, &report, &RecordingSink::default(), Some(1));
}

#[test]
fn collision_validation_never_fails_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let runner = RecordingSink::default();
    // A report directory that cannot be created (a file is in the way) is logged, not raised.
    let blocker = dir.path().join("blocker");
    fs::write(&blocker, b"file").unwrap();
    run_collision_validation(&dir.path().join("none"), &blocker.join("report"), &runner, Some(1));
    let events = runner.events();
    assert_eq!(events[0]["level"], "WARN");
    assert!(events[0]["message"].as_str().unwrap().starts_with("collision validation skipped: "));

    let runner = RecordingSink::default();
    run_collision_validation(&dir.path().join("none"), &dir.path().join("report"), &runner, Some(1));
    let message = runner.events()[0]["message"].as_str().unwrap().to_string();
    assert!(message.starts_with("collision validation: 0 NIFs / 0 blobs / 0 errors / 0 warnings (1 workers, report: "));
    assert!(fs::read_to_string(dir.path().join("report").join("summary.txt")).unwrap().contains("\"nifs\": 0"));
}

#[test]
fn write_esm_applies_every_queued_patch_in_one_open_and_save() {
    let dir = tempfile::tempdir().unwrap();
    let output = built_mod(dir.path());
    let h = Harness::new("fo76");
    let env = h.env(None, None);
    write_esm_via(&env, &h.runner, dir.path(), |_| h.session(Fail::None)).unwrap();
    assert_eq!(*h.opens.lock().unwrap(), 0, "nothing queued: no open");

    let patch = |records: usize, cells: &[u32]| EsmPatch {
        records: (0..records as u32).map(|id| (id, Vec::new())).collect(),
        dated_cells: cells.iter().copied().collect(),
        date: 1,
    };
    h.ctx.esm_patches.lock().unwrap().extend([patch(2, &[1, 2]), patch(1, &[3])]);
    write_esm_via(&env, &h.runner, dir.path(), |_| h.session(Fail::None)).unwrap();
    assert_eq!(*h.opens.lock().unwrap(), 1);
    assert_eq!(h.calls(""), ["patch:2", "patch:1", "save"]);
    assert!(h.ctx.esm_patches.lock().unwrap().is_empty());
    assert_eq!(fs::read(&output).unwrap(), b"final plugin");
    assert!(h.logs().iter().any(|line| line.starts_with("final plugin written with 3 stamped CELL record(s)")));
    assert_no_temp_leftovers(dir.path());
}
