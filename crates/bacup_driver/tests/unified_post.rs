mod unified_common;

use conversion_native::game::Game;
use std::fs;
use std::path::PathBuf;

use unified_common::{RecordingSink, parity_dir};
use bacup_driver::model::models::{ConversionContext, PluginPortRequest};
use bacup_driver::unified::post::catalogs::{copy_vaultboy_swfs, remove_legacy_tales_catalogs};
use bacup_driver::unified::post::inputs::PostInputs;
use bacup_driver::unified::post::table::{Body, PostEnv, PostGate, label_selected, planned_labels, post_steps, run_body};
use serde_json::Value;

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

fn case_inputs(case: &Value) -> (PluginPortRequest, PostGate) {
    let name = case["name"].as_str().unwrap();
    let pair = case["pair"].as_str().unwrap();
    let (source, target) = pair.split_once(':').unwrap();
    let mut request = PluginPortRequest::new(Game::from_str(source).unwrap(), Game::from_str(target).unwrap(), Vec::new(), PathBuf::new());
    let overrides = &case["request_option_overrides"];
    let flag = |key: &str| overrides[key].as_bool();
    let options = &mut request.options;
    if let Some(only) = overrides.get("post_phases_only") {
        options.post_phases_only = Some(strings(only));
    }
    options.post_phases_skip = strings(&overrides["post_phases_skip"]);
    options.upgrade_fo4_materials = flag("upgrade_fo4_materials").unwrap_or(false);
    options.validate_collision = flag("validate_collision").unwrap_or(false);
    options.build_precombines = flag("build_precombines").unwrap_or(options.build_precombines);
    options.generate_previs = flag("generate_previs").unwrap_or(options.generate_previs);
    let kwargs = &case["run_kwargs"];
    let mut gate = PostGate::for_request(
        &request,
        case["driver_ctx_present"].as_bool().unwrap(),
        kwargs["lod_hook"] == "present",
        kwargs["enable_ba2"].as_bool().unwrap_or(true),
    );
    // The anim-text gate comes from ctx state the case names set up.
    let weapon_profiles = name.contains("weapon_profiles");
    gate.anim_text = weapon_profiles || flag("generate_anim_text_data").unwrap_or(false);
    (request, gate)
}

#[test]
fn post_sequence_labels_match_the_baseline() {
    let Some(root) = parity_dir() else {
        eprintln!("MK_PARITY_DIR not set; skipping post_sequence");
        return;
    };
    let dir = root.join("b7/cases/post_sequence");
    let steps = post_steps();
    let mut checked = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let case: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        // The stream-archive rejections raise before any post phase; that is the driver's check.
        if !case["error"].is_null() {
            continue;
        }
        let (request, gate) = case_inputs(&case);
        let mut actual = planned_labels(&steps, &gate, &request.options);
        // Listed delta: the legacy Pip-Boy, weapon-mod, battle music, clouds and precipitation stages postdate the goldens.
        actual.retain(|label| !matches!(*label, "Convert Legacy Pip-Boy" | "Convert Legacy Weapon Mods" | "Emit Battle Music Catalog" | "Emit Clouds Catalog" | "Emit Precipitation Materials" | "Emit F4FS Water Optics"));
        let mut expected = strings(&case["post_phase_labels"]);
        // Listed delta: off fo76:fo4 the goldens also listed the FO76-only stages, whose bodies no-op there.
        if !gate.fo76_fo4 {
            let fo76_only = planned_labels(&steps, &PostGate { fo76_fo4: true, ..gate.clone() }, &request.options);
            expected.retain(|label| actual.contains(&label.as_str()) || !fo76_only.contains(&label.as_str()));
        }
        assert_eq!(actual, expected, "case {}", case["name"]);
        checked += 1;
    }
    assert!(checked >= 30, "only {checked} post_sequence cases ran");
}

#[test]
fn legacy_pairs_list_no_fo76_tales_stages() {
    let request = PluginPortRequest::new(Game::Fnv, Game::Fo4, Vec::new(), PathBuf::new());
    let labels = planned_labels(&post_steps(), &PostGate::for_request(&request, true, false, true), &request.options);
    assert!(!labels.contains(&"Convert Emotes"));
    assert!(labels.contains(&"Emit Animation Bridge Catalog"));
    let pipboy = labels.iter().position(|l| *l == "Convert Legacy Pip-Boy").expect("legacy Pip-Boy stage planned");
    assert!(labels.iter().position(|l| *l == "Emit Animation Bridge Catalog").is_some_and(|bridge| pipboy < bridge));
    let fo76 = PluginPortRequest::new(Game::Fo76, Game::Fo4, Vec::new(), PathBuf::new());
    assert!(!planned_labels(&post_steps(), &PostGate::for_request(&fo76, true, false, true), &fo76.options).contains(&"Convert Legacy Pip-Boy"));
}

#[test]
fn only_then_skip_filters_apply_in_that_order() {
    let mut request = PluginPortRequest::new(Game::Fo76, Game::Fo4, Vec::new(), PathBuf::new());
    assert!(label_selected(&request.options, "Pack BA2"));
    request.options.post_phases_only = Some(vec!["Pack BA2".into(), "Convert Emotes".into()]);
    request.options.post_phases_skip = vec!["Convert Emotes".into()];
    assert!(label_selected(&request.options, "Pack BA2"));
    assert!(!label_selected(&request.options, "Convert Emotes"));
    assert!(!label_selected(&request.options, "Generate LOD"));
}

fn fo76_context(root: &std::path::Path) -> (PluginPortRequest, ConversionContext) {
    let request = PluginPortRequest::new(Game::Fo76, Game::Fo4, vec![root.join("SeventySix.esm")], root.join("out"));
    let ctx = ConversionContext {
        mod_path: root.join("out"),
        output_plugin_name: "SeventySix.esm".into(),
        source_data_dir: Some(root.join("src")),
        ..ConversionContext::default()
    };
    (request, ctx)
}

#[test]
fn write_lodl_finds_the_btd_the_terrain_step_found() {
    let dir = tempfile::tempdir().unwrap();
    let (request, mut ctx) = fo76_context(dir.path());
    // A real run's options: no .btd path set, the BTD sits in the source Data's Terrain folder.
    ctx.terrain_options = Some(bacup_driver::model::models::TerrainOptions::default());
    fs::create_dir_all(dir.path().join("src/Terrain")).unwrap();
    fs::write(dir.path().join("src/Terrain/Appalachia.btd"), b"not a btd").unwrap();
    let sink = RecordingSink::default();
    let inputs = PostInputs::new(&request, &ctx);
    let env = PostEnv { request: &request, ctx: &ctx, runner: &sink, native_overwrite_paths: &[], target_asset_store: None, inputs: &inputs, archive: None, converter_ids: &Default::default() };
    bacup_driver::unified::post::lodl::write_lodl(&env).unwrap();
    let messages: Vec<String> = sink.events().iter().filter_map(|e| e["message"].as_str().map(str::to_owned)).collect();
    assert!(!messages.iter().any(|m| m.contains("no FO76 .btd")), "{messages:?}");
}

#[test]
fn remaster_creature_catalog_respects_disabled_audio() {
    use conv_core::plugin::{Plugin, Rec, Sub};
    let dir = tempfile::tempdir().unwrap();
    let (mut request, mut ctx) = fo76_context(dir.path());
    request.source_game = Game::Oblivion;
    request.options.copy_sounds = false;
    ctx.source_game = "oblivion".into();
    fs::write(&request.source_plugins[0], Plugin::from_records("SeventySix.esm", &[], &[]).unwrap().bytes()).unwrap();
    fs::create_dir_all(&ctx.mod_path).unwrap();
    let sound = Rec { sig: *b"SNDR", form_id: 0x800, flags: 0, version_control: 0, form_version: 131, version2: 0,
        subs: vec![Sub { sig: *b"EDID", data: b"MissingCreatureSound\0".to_vec() }, Sub { sig: *b"ANAM", data: b"data\\Sound\\B21Legacy\\oblivion\\missing\\00.wav\0".to_vec() }] };
    fs::write(ctx.mod_path.join(&ctx.output_plugin_name), Plugin::from_records("SeventySix.esm", &[], &[sound]).unwrap().bytes()).unwrap();
    let sink = RecordingSink::default();
    let inputs = PostInputs::new(&request, &ctx);
    let env = PostEnv { request: &request, ctx: &ctx, runner: &sink, native_overwrite_paths: &[], target_asset_store: None, inputs: &inputs, archive: None, converter_ids: &Default::default() };
    assert_eq!(bacup_driver::unified::post::catalogs::emit_animation_bridge_catalog(&env).unwrap(), 0);
    assert!(!ctx.mod_path.join("data/Sound").exists());
    request.options.copy_sounds = true;
    let env = PostEnv { request: &request, ctx: &ctx, runner: &sink, native_overwrite_paths: &[], target_asset_store: None, inputs: &inputs, archive: None, converter_ids: &Default::default() };
    // Missing legacy audio is a warning for every legacy game, so the catalog still emits.
    assert!(bacup_driver::unified::post::catalogs::emit_animation_bridge_catalog(&env).is_ok());
}

#[test]
fn vaultboy_swfs_copy_with_sorted_tree_and_log() {
    let dir = tempfile::tempdir().unwrap();
    let (request, ctx) = fo76_context(dir.path());
    let tree = dir.path().join("src/interface/components/vaultboys/sub");
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("a.swf"), b"a").unwrap();
    fs::write(tree.join("b.txt"), b"b").unwrap();
    let sink = RecordingSink::default();
    let inputs = PostInputs::new(&request, &ctx);
    let env = PostEnv { request: &request, ctx: &ctx, runner: &sink, native_overwrite_paths: &[], target_asset_store: None, inputs: &inputs, archive: None, converter_ids: &Default::default() };
    assert_eq!(copy_vaultboy_swfs(&env).unwrap(), 1);
    assert!(dir.path().join("out/data/Interface/Components/VaultBoys/sub/a.swf").is_file());
    let messages: Vec<String> = sink.events().iter().map(|e| e["message"].as_str().unwrap().to_owned()).collect();
    assert!(messages[0].starts_with("FO76 VaultBoy SWF tree not found"), "{messages:?}");
    assert_eq!(messages[1], "Copied 1 FO76 VaultBoy SWF asset(s)");

    let mut other = request;
    other.source_game = Game::SkyrimSe;
    let env = PostEnv { request: &other, ctx: &ctx, runner: &sink, native_overwrite_paths: &[], target_asset_store: None, inputs: &inputs, archive: None, converter_ids: &Default::default() };
    assert_eq!(copy_vaultboy_swfs(&env).unwrap(), 0);
}

#[test]
fn legacy_catalogs_are_removed_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("F4SE/Plugins/B21_TalesFromAppalachia");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("emotes.json"), "{}").unwrap();
    fs::write(root.join("keep.json"), "{}").unwrap();
    assert_eq!(remove_legacy_tales_catalogs(dir.path()).len(), 1);
    assert!(root.join("keep.json").is_file());
}

#[test]
fn tales_phase_declares_its_data_outputs_to_the_receipt_store() {
    use bacup_driver::unified::post::table::{PostPhase, TALES_OUTPUTS};
    let dir = tempfile::tempdir().unwrap();
    let (request, ctx) = fo76_context(dir.path());
    let data = dir.path().join("out/data");
    fs::create_dir_all(data.join("Interface")).unwrap();
    fs::write(data.join("Interface/gone.swf"), b"old").unwrap();
    fs::write(data.join("Interface/kept.swf"), b"kept").unwrap();
    let sink = RecordingSink::default();
    let inputs = PostInputs::new(&request, &ctx);
    let env = PostEnv { request: &request, ctx: &ctx, runner: &sink, native_overwrite_paths: &[], target_asset_store: None, inputs: &inputs, archive: None, converter_ids: &Default::default() };
    let phase = PostPhase {
        id: regen_core::StageId::ConvertFishingUi,
        label: "Convert Fishing UI",
        gate: |_| true,
        body: Body::Run(|env| {
            let data = env.ctx.mod_path.join("data");
            fs::create_dir_all(data.join("Textures/interface")).unwrap();
            fs::write(data.join("Textures/interface/new.dds"), b"dds").unwrap();
            fs::write(data.join("Interface/kept.swf"), b"rewritten").unwrap();
            fs::remove_file(data.join("Interface/gone.swf")).unwrap();
            fs::write(env.ctx.mod_path.join("outside.json"), b"{}").unwrap();
            Ok(())
        }),
        reads: &[],
        writes: TALES_OUTPUTS,
    };
    run_body(&phase, &env).unwrap();
    let receipts = regen_core::sink::load_receipts(&dir.path().join("out")).unwrap();
    let paths: Vec<&str> = receipts.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["Interface/kept.swf", "Textures/interface/new.dds"]);
    assert_eq!(receipts[0].size, 9);
}

#[test]
fn post_inputs_open_once_and_keep_the_open_error() {
    let dir = tempfile::tempdir().unwrap();
    let (request, ctx) = fo76_context(dir.path());
    let inputs = PostInputs::new(&request, &ctx);
    let first = inputs.converted().err().unwrap().to_string();
    fs::create_dir_all(dir.path().join("out")).unwrap();
    fs::write(dir.path().join("out/SeventySix.esm"), b"not a plugin").unwrap();
    assert_eq!(inputs.converted().err().unwrap().to_string(), first);
    assert!(inputs.source_sha256().is_err());
}

#[derive(Default)]
struct RecordingArchive(std::sync::Mutex<Vec<String>>);

impl regen_core::ArchiveSink for RecordingArchive {
    fn placement(&self, _: &regen_core::DataPath) -> regen_core::Placement {
        regen_core::Placement::Both
    }
    fn add_file(&self, at: &regen_core::DataPath, _: &std::path::Path) -> Result<(), regen_core::BoxError> {
        Ok(self.0.lock().unwrap().push(format!("add {at}")))
    }
    fn add_bytes(&self, at: &regen_core::DataPath, _: &[u8]) -> Result<(), regen_core::BoxError> {
        Ok(self.0.lock().unwrap().push(format!("add {at}")))
    }
    fn replace_bytes(&self, at: &regen_core::DataPath, _: &[u8]) -> Result<(), regen_core::BoxError> {
        Ok(self.0.lock().unwrap().push(format!("replace {at}")))
    }
}

fn write_action_boy(env: &PostEnv, bytes: &[u8]) {
    let dir = env.ctx.mod_path.join("data/Interface/Components/VaultBoys/Perks");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("ActionBoy.swf"), bytes).unwrap();
}

#[test]
fn a_later_phase_rewriting_an_earlier_phase_output_replaces_its_archive_entry() {
    use bacup_driver::unified::post::table::{PostPhase, TALES_OUTPUTS};
    let dir = tempfile::tempdir().unwrap();
    let (request, ctx) = fo76_context(dir.path());
    fs::create_dir_all(dir.path().join("out/data")).unwrap();
    let archive = std::sync::Arc::new(RecordingArchive::default());
    let sink = RecordingSink::default();
    let inputs = PostInputs::new(&request, &ctx);
    let env = PostEnv {
        request: &request,
        ctx: &ctx,
        runner: &sink,
        native_overwrite_paths: &[],
        target_asset_store: None,
        inputs: &inputs,
        archive: Some(archive.clone()),
        converter_ids: &Default::default(),
    };
    let phase = |id, label, body| PostPhase { id, label, gate: |_| true, body: Body::Run(body), reads: &[], writes: TALES_OUTPUTS };
    let copy = phase(regen_core::StageId::CopyVaultBoySwfs, "Copy VaultBoy SWFs", |env| Ok(write_action_boy(env, b"source")));
    let convert = phase(regen_core::StageId::ConvertPerkVaultBoys, "Convert Perk Vault Boys", |env| Ok(write_action_boy(env, b"converted")));
    run_body(&copy, &env).unwrap();
    run_body(&convert, &env).unwrap();
    let entry = "Interface/Components/VaultBoys/Perks/ActionBoy.swf";
    assert_eq!(*archive.0.lock().unwrap(), [format!("add {entry}"), format!("replace {entry}")]);
}
