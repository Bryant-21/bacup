use super::*;
use crate::phase::{Phase, materials_v2::ConvertMaterialsV2Phase, textures_v2::ConvertTexturesV2Phase};
use crate::run::{RunConfig, RunError, RunParams, create_run};
use crate::sinks::SinkSet;
use std::sync::{Arc, atomic::AtomicBool};

fn put(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

fn run_phase(
    source: &Path,
    output: &Path,
    native: bool,
    params: Value,
    phase: &dyn Phase,
    sink: Option<Arc<SinkSet>>,
) -> Result<PhaseReport, RunError> {
    let owned = create_run(RunParams {
        source: Game::Starfield,
        target: Game::Fo4,
        source_handle_id: 9999,
        target_handle_id: 9998,
        master_handle_ids: vec![],
        config: RunConfig {
            output_plugin_name: "Output.esp".into(),
            native_assets: native,
            source_extracted_dir: Some(source.into()),
            ..Default::default()
        },
    })
    .unwrap();
    let fo4 = output.join("fo4");
    let result = owned.with(|run| {
        run.output_sink = sink;
        let cancel = AtomicBool::new(false);
        let mut ctx = PhaseCtx {
            run,
            mod_path: output,
            source_extracted_dir: source,
            target_extracted_dir: None,
            target_data_dir: Some(&fo4),
            params: &params,
            cancel: &cancel,
        };
        phase
            .run(&mut ctx)
            .map_err(|error| RunError::InvalidConfig(error.to_string()))
    });
    drop(owned);
    result
}

#[test]
fn standalone_textures_are_byte_exact_even_when_skip_existing_is_set() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let output = temp.path().join("mod");
    let texture = put(&source, "textures/test/rough.dds", b"authored DDS bytes");
    put(&output, "data/textures/test/rough.dds", b"converted bytes");
    let report = run_phase(
        &source,
        &output,
        true,
        serde_json::json!({"textures":[texture],"skip_existing":true}),
        &ConvertTexturesV2Phase,
        None,
    )
    .unwrap();
    assert_eq!(report.assets_written, 1);
    assert_eq!(
        source_vfs::read(output.join("data/textures/test/rough.dds")).unwrap(),
        b"authored DDS bytes"
    );
    assert!(!output.join("data/textures/test/rough_s.dds").exists());
}

#[test]
fn terrain_bakes_reach_the_layer_paths_their_txsts_name() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let output = temp.path().join("mod");
    let baked = |suffix: &str| put(temp.path(), &format!("bake/rock_{suffix}.dds"), suffix.as_bytes());
    let job = serde_json::json!({
        "diffuse_path": baked("d"), "normal_path": baked("n"), "reflectivity_path": baked("s"),
        "lighting_path": "", "output_prefix": "textures/terrain/starfield/LRock",
    });
    // Two worldspaces naming the same layer share one set.
    let params = serde_json::json!({"textures": [], "terrain_jobs": [job.clone(), job]});
    let report = run_phase(&source, &output, true, params, &ConvertTexturesV2Phase, None).unwrap();
    assert_eq!((report.assets_written, report.items_failed), (3, 0));
    for suffix in ["d", "n", "s"] {
        assert_eq!(
            source_vfs::read(output.join(format!("data/textures/terrain/starfield/lrock_{suffix}.dds"))).unwrap(),
            suffix.as_bytes()
        );
    }
}

#[test]
fn control_chars_in_mat_strings_are_tolerated_and_garbage_mat_only_warns() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let good = put(&source, "materials/raw.mat", b"{\"Name\":\"a\\\\b\tc\n\",\"Index\":3}");
    let bad = put(&source, "materials/bad.mat", b"not json");
    let params = serde_json::json!({"materials":[
        {"source_path":"materials/raw.mat","resolved_path":good},
        {"source_path":"materials/bad.mat","resolved_path":bad}]});
    let out = temp.path().join("out");
    let report = run_phase(&source, &out, true, params, &ConvertMaterialsV2Phase, None).unwrap();
    assert_eq!((report.assets_written, report.warnings), (1, 1));
    let written: Value = serde_json::from_slice(&source_vfs::read(out.join("data/materials/Starfield/raw.mat")).unwrap()).unwrap();
    assert_eq!(written["Name"], "a\\bc");
    assert_eq!(written["Index"], 3);
}

#[test]
fn apparel_and_skin_layer_blends_ship_as_modes_fusion_shaders_reads() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let blender = |mode: &str| serde_json::json!({"Blender": {"BlendMode": mode, "MaskIntensity": 1}});
    let material = serde_json::json!({
        "Objects": [{"Components": [{"Data": {"Value": "CharacterCombine"}, "Type": "BSMaterial::BlendModeComponent"}]}],
        "Summary": {"Layer1": {"Blender": null}, "Layer2": blender("CharacterCombine"), "Layer3": blender("Skin"),
            "Layer4": blender("Additive"), "Layer5": blender("PositionContrast")}});
    let mat = put(&source, "materials/clothes/suit.mat", &serde_json::to_vec(&material).unwrap());
    let params = serde_json::json!({"materials":[{"source_path":"materials/clothes/suit.mat","resolved_path":mat}]});
    let out = temp.path().join("out");
    run_phase(&source, &out, true, params, &ConvertMaterialsV2Phase, None).unwrap();
    let written: Value =
        serde_json::from_slice(&source_vfs::read(out.join("data/materials/Starfield/clothes/suit.mat")).unwrap()).unwrap();
    let modes: Vec<&Value> = (1..=5).map(|layer| &written["Summary"][format!("Layer{layer}")]["Blender"]["BlendMode"]).collect();
    assert_eq!(modes, [&Value::Null, &"Linear".into(), &"Linear".into(), &"Additive".into(), &"PositionContrast".into()]);
    assert_eq!(written["Summary"]["Layer2"]["Blender"]["MaskIntensity"], 1);
    assert_eq!(written["Objects"], material["Objects"], "only the Summary Fusion Shaders reads changes");
}

#[test]
fn a_texture_ships_once_under_its_own_path_unless_fallout_4_has_one_there() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let mat = put(&source, "materials/wall.mat", br#"{"A":"Data\\Textures\\Wall\\W_color.dds","B":"textures/shared/noise.dds"}"#);
    put(&source, "textures/wall/w_color.dds", b"wall");
    put(&source, "textures/shared/noise.dds", b"noise");
    for textures_copied in [false, true] {
        let out = temp.path().join(format!("out{textures_copied}"));
        put(&out, "fo4/textures/shared/noise.dds", b"Fallout 4's own");
        let params = serde_json::json!({"materials":[{"source_path":"materials/wall.mat","resolved_path":mat}], "textures_copied": textures_copied});
        run_phase(&source, &out, true, params, &ConvertMaterialsV2Phase, None).unwrap();
        let written: Value = serde_json::from_slice(&source_vfs::read(out.join("data/materials/Starfield/wall.mat")).unwrap()).unwrap();
        assert_eq!(written, serde_json::json!({"A": "textures/wall/w_color.dds", "B": "textures/Starfield/shared/noise.dds"}));
        assert_eq!(out.join("data/textures/wall/w_color.dds").is_file(), !textures_copied, "the texture stage copies it");
        assert!(out.join("data/textures/Starfield/shared/noise.dds").is_file());

        run_phase(&source, &out, true, serde_json::json!({"textures": [], "convert_all": true}), &ConvertTexturesV2Phase, None).unwrap();
        assert!(out.join("data/textures/wall/w_color.dds").is_file());
        assert!(!out.join("data/textures/shared/noise.dds").exists(), "Fallout 4's own file is not replaced");
        assert!(!out.join("data/textures/Starfield/wall/w_color.dds").exists());
    }
}

#[test]
fn missing_dependencies_warn_without_failing_and_paths_cannot_escape_data() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let mat = put(
        &source,
        "materials/test.mat",
        br#"{"Parent":"materials/missing.mat"}"#,
    );
    let params =
        serde_json::json!({"materials":[{"source_path":"materials/test.mat","resolved_path":mat}]});
    let out = temp.path().join("out");
    let report = run_phase(&source, &out, true, params, &ConvertMaterialsV2Phase, None).unwrap();
    assert_eq!((report.assets_written, report.warnings), (1, 1));
    let written: Value = serde_json::from_slice(&source_vfs::read(out.join("data/materials/Starfield/test.mat")).unwrap()).unwrap();
    assert_eq!(written["Parent"], "materials/Starfield/missing.mat", "the reference still names the namespaced path");
    for path in [
        "../test.mat",
        "materials/../../test.mat",
        "C:/test.mat",
        "/test.mat",
    ] {
        assert!(resource_path(path, "materials").is_err());
    }
    assert_eq!(
        resource_path("../../pc/data/textures/rock/a_normal.dds", "textures").unwrap(),
        "textures/rock/a_normal.dds"
    );
}

/// Some records name `.mat`s by the build machine's absolute path.
#[test]
fn absolute_build_tree_paths_normalise_and_bad_paths_fail_only_their_item() {
    for path in [
        "materials\\W:\\Projects\\Genesis\\Build\\PC\\Data\\Materials\\Architecture\\Opi\\Deck02.mat",
        "W:\\projects\\Genesis\\Build\\PC\\Data\\Materials\\Architecture\\Opi\\Deck02.mat",
        "w:/projects/data/materials/architecture/opi/deck02.mat",
    ] {
        assert_eq!(resource_path(path, "materials").unwrap(), "materials/architecture/opi/deck02.mat", "{path}");
    }
    assert!(resource_path("materials/npc/data/x.mat", "materials").unwrap().starts_with("materials/npc/data/"));

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let good = put(&source, "materials/good.mat", br#"{"Index":1}"#);
    let escaping = put(&source, "materials/escaping.mat", br#"{"Parent":"../../../outside.mat"}"#);
    let params = serde_json::json!({"materials":[
        {"source_path":"materials/good.mat","resolved_path":good},
        {"source_path":"C:/elsewhere/x.mat","resolved_path":""},
        {"source_path":"materials/escaping.mat","resolved_path":escaping}]});
    let out = temp.path().join("out");
    let report = run_phase(&source, &out, true, params, &ConvertMaterialsV2Phase, None).unwrap();
    assert_eq!((report.assets_written, report.items_failed), (1, 2));
    assert!(out.join("data/materials/Starfield/good.mat").is_file());
}

fn tree_hashes(root: &Path) -> std::collections::BTreeMap<String, blake3::Hash> {
    fn walk(dir: &Path, root: &Path, out: &mut std::collections::BTreeMap<String, blake3::Hash>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if source_vfs::is_dir(&path) {
                walk(&path, root, out);
            } else {
                out.insert(path.strip_prefix(root).unwrap().to_string_lossy().to_ascii_lowercase(), blake3::hash(&source_vfs::read(&path).unwrap()));
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// The copy stages on one worker and on 16 write the same tree. 16 runs first, so any page-cache advantage goes to the
/// one-worker side. `MK_SF_TEXTURE_STEP` picks every n-th texture (default 40).
#[test]
#[ignore = "perf: requires extracted Starfield textures and materials"]
fn real_native_copies_on_the_worker_pool_match_one_worker() {
    let source = std::env::var("MK_EXTRACTED_DIR").map_or_else(|_| starfield_root(), |dir| PathBuf::from(dir).join("starfield")).canonicalize().unwrap();
    let step = std::env::var("MK_SF_TEXTURE_STEP").ok().and_then(|s| s.parse().ok()).unwrap_or(40);
    let mut textures: Vec<String> = Inventory::default()
        .files(&source.join("textures"), &[".dds".into()], true, true, false);
    textures.sort_by_key(|path| path.to_ascii_lowercase());
    let textures: Vec<String> = textures.into_iter().step_by(step).collect();
    let mats = sample_mats(&source, 400);
    let material_params = serde_json::json!({"materials": mats.iter().map(|m| serde_json::json!({"source_path": m, "resolved_path": ""})).collect::<Vec<_>>()});
    let texture_params = serde_json::json!({"textures": textures});
    let temp = tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../logs")).unwrap();
    // Both sides read warm sources, so the timings compare the copy loops, not the page cache.
    crate::worker_pool::install(Some(16), || {
        use rayon::prelude::*;
        textures.par_iter().for_each(|path| drop(source_vfs::read(path)));
    })
    .unwrap();
    let mut trees = Vec::new();
    for workers in [16, 1] {
        let output = temp.path().join(format!("w{workers}"));
        let started = std::time::Instant::now();
        let textures = crate::worker_pool::install(Some(workers), || {
            run_phase(&source, &output, true, texture_params.clone(), &ConvertTexturesV2Phase, None).unwrap()
        })
        .unwrap();
        let texture_s = started.elapsed().as_secs_f64();
        let started = std::time::Instant::now();
        let materials = crate::worker_pool::install(Some(workers), || {
            run_phase(&source, &output, true, material_params.clone(), &ConvertMaterialsV2Phase, None).unwrap()
        })
        .unwrap();
        println!(
            "workers={workers}: copy_textures {} files {texture_s:.2}s; copy_materials {} files {:.2}s",
            textures.assets_written,
            materials.assets_written,
            started.elapsed().as_secs_f64()
        );
        trees.push(tree_hashes(&output.join("data")));
    }
    assert!(!trees[0].is_empty());
    assert_eq!(trees[0].keys().collect::<Vec<_>>(), trees[1].keys().collect::<Vec<_>>());
    assert!(trees[0] == trees[1], "one worker and 16 workers wrote different bytes");
}

fn starfield_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted/starfield")
}

/// Every 1/count-th `.mat` under `<root>/materials`, sorted case-insensitively (same sample as the materials crate's legacy probe).
fn sample_mats(root: &Path, count: usize) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if source_vfs::is_dir(&path) {
                walk(&path, root, out);
            } else if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("mat")) {
                out.push(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut all = Vec::new();
    walk(&root.join("materials"), root, &mut all);
    all.sort_by_key(|path| path.to_ascii_lowercase());
    let step = (all.len() / count).max(1);
    all.into_iter().step_by(step).take(count).collect()
}

