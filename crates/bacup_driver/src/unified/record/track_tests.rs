use std::sync::Mutex;

use conversion_native::api::run::{CreateRunParams, RunTarget};
use conversion_native::game::Game;

use super::*;
use crate::api::{FinalReport, PhaseProgress};
use crate::model::models::ConversionContext;
use crate::system::run_diagnostics::RunnerSink;
use crate::unified::events::PhaseFailures;
use crate::unified::run_handle::RecordRun;
use crate::unified::signals::TrackSignals;

#[derive(Default)]
struct Sink(Mutex<Vec<String>>);

impl RunnerSink for Sink {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn emit_log(&self, level: LogLevel, message: &str) {
        self.0.lock().unwrap().push(format!("{level:?} {message}"));
    }
    fn emit_status(&self, _: &str) {}
    fn emit_phase_start(&self, p: &PhaseProgress) {
        self.0.lock().unwrap().push(format!("start {}", p.phase_name));
    }
    fn emit_item_progress(&self, _: &PhaseProgress) {}
    fn emit_phase_complete(&self, p: &PhaseProgress) {
        self.0.lock().unwrap().push(format!("complete {} {:?}", p.phase_name, p.status));
    }
    fn emit_complete(&self, _: &str, _: &FinalReport) {}
}

/// The `.modprefix` row of the recorded output tree (`path\tsize\tblake3`).
fn baseline_modprefix_row() -> Option<String> {
    let root = PathBuf::from(std::env::var_os("MK_PARITY_DIR")?);
    let tsv = source_vfs::read_to_string(root.join("regen/g1/full/manifests/output_tree.tsv")).ok()?;
    tsv.lines().find(|l| l.starts_with(".modprefix\t")).map(String::from)
}

// "Scaffold Mod" runs `run_phase(PhaseId::Scaffold, mod_prefix = the mod folder name)` on the native run.
#[test]
fn scaffold_mod_runs_through_the_record_dispatcher() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_path = tmp.path().join("SeventySix");
    std::fs::create_dir_all(&mod_path).unwrap();
    let conversion = ConversionContext {
        mod_path: mod_path.clone(),
        output_plugin_name: "SeventySix.esm".into(),
        ..Default::default()
    };
    let mut ctx = UnifiedCtx::new(conversion, PathBuf::new());
    let config = json!({"output_plugin_name": "SeventySix.esm", "mod_path": mod_path.to_string_lossy()});
    let run = RecordRun::create(CreateRunParams {
        source: Game::Fo76,
        target: Game::Fo4,
        source_plugin_path: None,
        target_plugin: RunTarget::New { plugin_name: "SeventySix.esm".into() },
        master_plugin_paths: Vec::new(),
        source_strings_dir: None,
        config: conversion_native::json_inputs::config_from_json(&config.to_string()).unwrap(),
    })
    .unwrap();

    let request = PluginPortRequest::default();
    let (signals, seams, failures, sink) = (TrackSignals::new(), NativeSeams::default(), PhaseFailures::new(), Sink::default());
    let mut bodies = NativeRecordBodies::new(&request, &signals, &seams, &failures);
    bodies.run = Some(run);
    let spec = PhaseSpec {
        phase_no: 40,
        label: "Scaffold Mod",
        raise_on_error: true,
        body: PhaseBody::ScaffoldMod { emit_authoring_yaml: false },
    };
    let mut assets = Vec::new();
    let mut state = TrackState { ctx: &mut ctx, assets: &mut assets, source_plugin: Path::new("") };
    let runner: &Runner = &sink;
    bodies.phase(&mut state, &spec, runner).unwrap();

    assert!(failures.snapshot().is_empty(), "{:?}", failures.snapshot());
    let events = sink.0.lock().unwrap().clone();
    assert!(events.contains(&"start Scaffold Mod".to_string()), "{events:?}");
    assert!(events.contains(&"complete Scaffold Mod Completed".to_string()), "{events:?}");

    for dir in ["Meshes", "Textures", "Materials", "Sound", "Scripts"] {
        assert!(mod_path.join("data").join(dir).is_dir(), "data/{dir} missing");
    }
    assert!(!mod_path.join("yaml").exists());
    let prefix = source_vfs::read(mod_path.join(".modprefix")).unwrap();
    assert_eq!(prefix, b"SeventySix");

    match baseline_modprefix_row() {
        Some(row) => {
            let expected = format!(".modprefix\t{}\t{}", prefix.len(), blake3::hash(&prefix).to_hex());
            assert_eq!(row, expected);
        }
        None => eprintln!("skipped .modprefix compare: MK_PARITY_DIR unset or manifest missing"),
    }
}

struct NoSeams(PathBuf);

#[test]
fn skyrim_magic_runtime_dispatches_source_and_target_asset_roots() {
    use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
    use conv_legacy_model::ids::FormKey;
    use esp_authoring_core::plugin_runtime::{
        insert_authoring_record_value, plugin_handle_close_native, plugin_handle_new_native,
        plugin_handle_save_no_py,
    };

    let tmp = tempfile::tempdir().unwrap();
    let source_root = tmp.path().join("source");
    let target_root = tmp.path().join("target");
    let mod_path = tmp.path().join("out");
    std::fs::create_dir_all(target_root.join("Scripts")).unwrap();
    for name in ["ScriptObject", "Form", "ObjectReference", "Debug"] {
        let compiled = papyrus_core::compiler::compile_source(
            &format!("Scriptname {name} Native\n"), &[], papyrus_core::profile::Game::Fo4, None,
        );
        assert!(compiled.ok, "{:?}", compiled.diagnostics);
        std::fs::write(target_root.join(format!("Scripts/{name}.pex")), compiled.pex_bytes.unwrap()).unwrap();
    }
    let trap = |class: &str, version: u16| {
        let mut bytes = version.to_le_bytes().to_vec();
        bytes.extend_from_slice(&[2, 0, 1, 0]);
        bytes.extend_from_slice(&(class.len() as u16).to_le_bytes());
        bytes.extend_from_slice(class.as_bytes());
        bytes.extend_from_slice(&[0, 0, 0]);
        let raw_hex = bytes.iter().map(|byte| format!("{byte:02X}")).collect::<String>();
        json!({
            "signature": "ACTI", "form_id": "000800", "eid": "DispatchTrap",
            "fields": [{"VMAD": {"raw_hex": raw_hex}}],
        })
    };
    let source_path = tmp.path().join("Skyrim.esm");
    let source_handle = plugin_handle_new_native("Skyrim.esm", Some("skyrimse")).unwrap();
    insert_authoring_record_value(source_handle, &trap("DLC2VahlokstombTrapPlateSCRIPT", 5)).unwrap();
    plugin_handle_save_no_py(source_handle, &source_path.to_string_lossy()).unwrap();
    plugin_handle_close_native(source_handle);

    for use_context in [true, false] {
        let mut ctx = UnifiedCtx::new(ConversionContext {
            mod_path: mod_path.clone(), output_plugin_name: "Out.esp".into(),
            source_data_dir: use_context.then(|| source_root.clone()),
            target_extracted_dir: use_context.then(|| target_root.clone()),
            ..Default::default()
        }, source_path.clone());
        let request = PluginPortRequest {
            source_data_dir: Some(if use_context { tmp.path().join("wrong-source") } else { source_root.clone() }),
            target_extracted_dir: Some(if use_context { tmp.path().join("wrong-target") } else { target_root.clone() }),
            ..Default::default()
        };
        let run = RecordRun::create(CreateRunParams {
            source: Game::SkyrimSe, target: Game::Fo4,
            source_plugin_path: Some(source_path.clone()),
            target_plugin: RunTarget::New { plugin_name: "Out.esp".into() },
            master_plugin_paths: vec![], source_strings_dir: None,
            config: conversion_native::run::RunConfig { output_plugin_name: "Out.esp".into(), ..Default::default() },
        }).unwrap();
        run.owned().with(|native| {
            insert_authoring_record_value(native.target_handle_id, &trap("B21_SkyrimVahloksTrapPlate", 6)).unwrap();
            let mut mapper = MapperState::new([], MapperOptions::default());
            mapper.source_to_target.insert(
                FormKey::parse("000800@Skyrim.esm", &native.interner).unwrap(),
                FormKey::parse("000800@Out.esp", &native.interner).unwrap(),
            );
            native.mapper_state = Some(mapper);
            Ok::<_, conversion_native::run::RunError>(())
        }).unwrap();
        let (signals, seams, failures, sink) = (TrackSignals::new(), NativeSeams::default(), PhaseFailures::new(), Sink::default());
        let mut bodies = NativeRecordBodies::new(&request, &signals, &seams, &failures);
        bodies.run = Some(run);
        let spec = PhaseSpec {
            phase_no: 1, label: "Skyrim Creature Magic Runtime", raise_on_error: true,
            body: PhaseBody::SkyrimCreatureMagicRuntime,
        };
        let mut assets = vec![];
        let mut state = TrackState { ctx: &mut ctx, assets: &mut assets, source_plugin: &source_path };
        let error = bodies.phase(&mut state, &spec, &sink).unwrap_err();
        let expected = source_root.join("Scripts/dlc2vahlokstombtrapplatescript.pex");
        assert!(error.to_string().contains(&format!("read {}:", expected.display())), "{error}");
        assert!(target_root.join("Scripts/GeneratedHeaders/Form.psc").is_file());
    }
}

impl RecordSeams for NoSeams {
    fn world_phase(&self, _: &SeamEnv<'_>, _: &PhaseBody, _: &mut PhaseProgress) -> UnifiedResult<()> {
        unreachable!()
    }
    fn synthesize_object_lod_existing_output(&self, _: &SeamEnv<'_>) -> UnifiedResult<()> {
        unreachable!()
    }
    fn apply_placed_record_position_offset(&self, _: &SeamEnv<'_>) -> UnifiedResult<()> {
        unreachable!()
    }
    fn patch_projected_worldspace_subrecords(&self, _: &SeamEnv<'_>) -> UnifiedResult<()> {
        unreachable!()
    }
    fn convert_scripts(&self, _: &SeamEnv<'_>) -> UnifiedResult<()> {
        unreachable!()
    }
    fn companion_search_start(&self) -> &Path {
        &self.0
    }
    fn resources_root(&self) -> PathBuf {
        self.0.clone()
    }
    fn translation_maps_dir(&self) -> UnifiedResult<PathBuf> {
        Ok(self.0.clone())
    }
    fn face_resource_dirs(&self) -> UnifiedResult<crate::unified::record::legacy::FaceResourceDirs> {
        unreachable!()
    }
}

// The wave fixups ask the target asset index first and, for nif/behavior, trust a miss instead of
// falling back to the base-game path lists.
#[test]
fn asset_seed_dedupe_answers_from_the_target_asset_index() {
    let tmp = tempfile::tempdir().unwrap();
    let extracted = tmp.path().join("extracted");
    std::fs::create_dir_all(extracted.join("Meshes/SetDressing")).unwrap();
    std::fs::write(extracted.join("Meshes/SetDressing/BaseOnly.nif"), b"nif").unwrap();
    let index = conversion_native::target_preflight::build_asset_index(&[extracted.to_string_lossy().into_owned()], 1)
        .unwrap();

    let mut ctx = UnifiedCtx::new(ConversionContext::default(), PathBuf::new());
    ctx.target_asset_index = Some(Arc::new(crate::unified::context::TargetAssetPreflight::from_files(index)));
    let request = PluginPortRequest::default();
    let (signals, seams, failures) = (TrackSignals::new(), NoSeams(tmp.path().to_path_buf()), PhaseFailures::new());
    let mut bodies = NativeRecordBodies::new(&request, &signals, &seams, &failures);
    let seed = bodies.asset_seed(&ctx, &[], None).unwrap();
    let dedupe = (seed.dedupe.expect("dedupe factory"))();
    assert!(dedupe.target_index.is_some());

    let nif = |path: &str| AssetRef { asset_type: "nif".into(), source_path: path.into(), ..Default::default() };
    assert!(dedupe.has_asset(&nif(r"Data\Meshes\SetDressing\BASEONLY.nif")));
    assert!(dedupe.has_asset(&nif("SetDressing/BaseOnly.nif")));
    assert!(!dedupe.has_asset(&nif("SetDressing/NotInTarget.nif")));

    ctx.conversion.source_game = "fo76".into();
    ctx.conversion.target_game = "fo4".into();
    ctx.conversion.native_assets = true;
    ctx.conversion.replace_fo4_materials = true;
    for records in [true, false] {
        let mut request = request.clone();
        request.options.translate_records = records;
        let mut bodies = NativeRecordBodies::new(&request, &signals, &seams, &failures);
        let mut dedupe = (bodies.asset_seed(&ctx, &[], None).unwrap().dedupe.unwrap())();
        assert!(dedupe.has_asset(&nif(r"Data\Meshes\SetDressing\BASEONLY.nif")));
        dedupe.native_overwrite.insert("meshes/setdressing/baseonly.nif".into());
        assert!(!dedupe.has_asset(&nif("SetDressing/BaseOnly.nif")));
    }
}

fn new_record_run(mod_path: &Path) -> RecordRun {
    let config = json!({"output_plugin_name": "W.esp", "mod_path": mod_path.to_string_lossy()});
    RecordRun::create(CreateRunParams {
        source: Game::Fo76,
        target: Game::Fo4,
        source_plugin_path: None,
        target_plugin: RunTarget::New { plugin_name: "W.esp".into() },
        master_plugin_paths: Vec::new(),
        source_strings_dir: None,
        config: conversion_native::json_inputs::config_from_json(&config.to_string()).unwrap(),
    })
    .unwrap()
}

fn queue_warnings(run: &RecordRun, warnings: &[&str]) {
    run.owned().with(|native| {
        for warning in warnings {
            let sym = native.interner.intern(warning);
            native.warnings.push(sym);
        }
        Ok::<_, conversion_native::run::RunError>(())
    })
    .unwrap();
}

// The phase runner never drains warnings; the inline emit logs and counts what it drains and the final
// drain counts only what is left (into log_lines, not the runner): each warning once.
#[test]
fn run_warnings_are_logged_and_counted_once() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = UnifiedCtx::new(ConversionContext::default(), PathBuf::new());
    ctx.memory = Some(crate::system::memory_report::MemoryReport::with(1.0, None, Arc::new(|| 0.0)));
    let request = PluginPortRequest::default();
    let (signals, seams, failures, sink) =
        (TrackSignals::new(), NoSeams(tmp.path().to_path_buf()), PhaseFailures::new(), Sink::default());
    let mut bodies = NativeRecordBodies::new(&request, &signals, &seams, &failures);
    let run = new_record_run(tmp.path());
    let runner: &Runner = &sink;

    queue_warnings(&run, &["inline a", "inline a"]);
    RecordPhase { run: &run, runner, failures: &failures }.run_body_with_ctx(&ctx, 1, "Quiet", |_| Ok(())).unwrap();
    let warn_lines = |sink: &Sink| sink.0.lock().unwrap().iter().filter(|l| l.starts_with("Warn ")).cloned().collect::<Vec<_>>();
    assert!(warn_lines(&sink).is_empty(), "a phase envelope must not drain warnings");

    let emitted = run.emit_warnings_inline(runner).unwrap();
    ctx.summary.lock().unwrap().records_warnings += emitted as u64;
    assert_eq!(warn_lines(&sink), ["Warn inline a (2 occurrences)"]);

    queue_warnings(&run, &["left over"]);
    bodies.run = Some(run);
    bodies.drain_and_drop_rust_run(&mut ctx);
    assert_eq!(ctx.summary.lock().unwrap().records_warnings, 3);
    assert_eq!(warn_lines(&sink).len(), 1, "drain-and-drop warnings go to log_lines only");
    assert_eq!(bodies.log_lines, ["[WARN] left over"]);
}

/// Starfield's sounds, voice and particles write during Translate Records, so the run holds the spill from the moment
/// it exists. A sink that does not spill attaches after that phase.
#[test]
fn a_new_record_run_holds_the_spill_at_once() {
    use conversion_native::api::sinks::{SinkConfig, create_sink, drop_sink};
    let tmp = tempfile::tempdir().unwrap();
    let request = PluginPortRequest::default();
    let (signals, seams, failures) = (TrackSignals::new(), NoSeams(tmp.path().to_path_buf()), PhaseFailures::new());
    let attached = |spill: bool| {
        let sink = create_sink(SinkConfig {
            mod_root: tmp.path().to_path_buf(),
            emit_loose: true,
            enable_ba2: spill,
            spill_dir: Some(tmp.path().join("_sink_spills")),
            stream_archives: None,
            asset_cache: regen_core::CacheMode::Off,
        })
        .unwrap();
        let mut bodies = NativeRecordBodies::new(&request, &signals, &seams, &failures).with_sink(Some(sink));
        bodies.hold_run(new_record_run(tmp.path())).unwrap();
        let run = bodies.run.take().unwrap();
        let attached = run.owned().with(|native| Ok::<_, conversion_native::run::RunError>(native.output_sink.is_some())).unwrap();
        drop(run);
        drop_sink(sink).unwrap();
        attached
    };
    assert!(attached(true), "the spill is behind the run before any phase runs");
    assert!(!attached(false));
}
