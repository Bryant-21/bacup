mod unified_common;

use conversion_native::game::Game;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use bacup_driver::api::PairId;
use bacup_driver::model::models::{AssetProvenance, AssetRef, ConversionContext, PluginPortRequest};
use bacup_driver::model::source_pairs::{STARFIELD_EXCLUDE_SIGNATURES, pair_exclude_signatures};
use bacup_driver::assets::weapon_report::MetadataRow;
use bacup_driver::asset_plan::AssetPolicy;
use bacup_driver::unified::context::UnifiedCtx;
use bacup_driver::unified::error::UnifiedError;
use bacup_driver::unified::record::setup::native_run_config;
use bacup_driver::unified::pair_policy::{
    PairPolicyDriver, PolicyPhaseInputs, PolicyRun, is_world_only_asset_path, is_world_only_audio_path,
};
use bacup_driver::unified::UnifiedResult;
use conversion_native::phase::{DispatchParams, PhaseId, PhaseReport};
use serde_json::{Value, json};

use unified_common::RecordingSink;

fn driver_from(request: &PluginPortRequest) -> Result<PairPolicyDriver, UnifiedError> {
    let mut ctx = UnifiedCtx::new(ConversionContext::default(), PathBuf::new());
    native_run_config(request, &mut ctx)?;
    Ok(PairPolicyDriver::new(request, &ctx.policies))
}

fn row(value: Value) -> MetadataRow {
    value.as_object().unwrap().clone()
}

fn nif(path: &str, resolved: &str) -> AssetRef {
    AssetRef { asset_type: "nif".into(), source_path: path.into(), resolved_path: Some(resolved.into()), ..AssetRef::default() }
}

fn provenance(sig: &str, form_key: &str) -> Option<AssetProvenance> {
    Some(AssetProvenance { added_by_record_sig: sig.into(), added_by_record_fk: form_key.into(), ..AssetProvenance::default() })
}

fn request(source: &str, excludes: &[&str]) -> PluginPortRequest {
    let mut request = PluginPortRequest { source_game: Game::from_str(source).unwrap(), target_game: Game::Fo4, ..PluginPortRequest::default() };
    request.options.exclude_signatures = excludes.iter().map(|s| s.to_string()).collect();
    request
}

fn skyrim_request() -> PluginPortRequest {
    request("skyrimse", &[])
}

/// The normal FNV run: no fence, the creature corpus policy on.
fn fnv_request() -> PluginPortRequest {
    request("fnv", &[])
}

#[derive(Default)]
struct FakeRun {
    calls: Mutex<Vec<(String, Value)>>,
    report: PhaseReport,
    rows: Vec<MetadataRow>,
    fail: Option<&'static str>,
}

impl PolicyRun for FakeRun {
    fn run_phase(&self, phase: PhaseId, dispatch: DispatchParams) -> UnifiedResult<PhaseReport> {
        let phase = phase.name();
        self.calls.lock().unwrap().push((
            phase.to_string(),
            json!({
                "mod_path": dispatch.mod_path, "source": dispatch.source_extracted_dir,
                "target": dispatch.target_extracted_dir, "target_data": dispatch.target_data_dir,
                "params": dispatch.params,
            }),
        ));
        match self.fail {
            Some(message) => Err(UnifiedError::Native(message.into())),
            None => Ok(self.report.clone()),
        }
    }

    fn weapon_metadata(&self) -> UnifiedResult<Vec<MetadataRow>> {
        Ok(self.rows.clone())
    }
}

fn inputs<'a>(source: &'a str, mod_path: &'a Path, assets: &'a [AssetRef], dirs: &'a [PathBuf; 3]) -> PolicyPhaseInputs<'a> {
    PolicyPhaseInputs {
        source_game: source,
        target_game: "fo4",
        mod_path,
        assets,
        source_data_dir: Some(&dirs[0]),
        target_extracted_dir: Some(&dirs[1]),
        target_store: None,
        target_data_dir: Some(&dirs[2]),
    }
}

#[test]
fn a_melee_weapons_files_convert_over_a_vanilla_file_at_the_same_path() {
    let weapon = |key: &str, role: &str, model: &str| row(json!({"source_form_key": key, "weapon_role": role, "base_model": model}));
    let rows = vec![weapon("000010@FalloutNV.esm", "melee", "Weapons/Knife.nif"), weapon("000011@FalloutNV.esm", "gun", "Weapons/Rifle.nif")];
    let assets = [nif("Weapons/Knife.nif", "K.nif"), nif("Weapons/Rifle.nif", "R.nif")];
    let run = FakeRun { rows, ..FakeRun::default() };
    let mut driver = driver_from(&fnv_request()).unwrap();
    assert_eq!(driver.plan_weapon_assets(&run, &assets).unwrap().len(), 2);
    assert_eq!(assets.each_ref().map(|asset| driver.closure_allows(asset)), [true, false]);

    let mut fo76 = driver_from(&request("fo76", &[])).unwrap();
    assert!(fo76.plan_weapon_assets(&run, &assets).unwrap().is_empty());
    let mut loose = fnv_request();
    (loose.user_mod, loose.user_mod_assets_only) = (true, true);
    assert!(driver_from(&loose).unwrap().plan_weapon_assets(&run, &assets).unwrap().is_empty());
}

#[test]
fn fnv_and_skyrim_run_their_policies_without_a_fence() {
    for (request, pair) in [(fnv_request(), PairId::FnvFo4), (request("fo3", &[]), PairId::Fo3Fo4), (skyrim_request(), PairId::SkyrimSeFo4)] {
        let driver = driver_from(&request).unwrap();
        assert_eq!(driver.creature_corpus_policy.as_ref().unwrap().policy_id, "all_creatures_v1");
        assert!(!driver.exclusions_active());
        assert!(pair_exclude_signatures(pair).is_none());
    }
}

#[test]
fn a_user_mod_converts_its_creatures() {
    for source in ["fnv", "fo3", "skyrimse"] {
        let mut mod_request = request(source, &[]);
        mod_request.user_mod = true;
        let driver = driver_from(&mod_request).unwrap();
        assert_eq!(driver.creature_corpus_policy.as_ref().unwrap().policy_id, "all_creatures_v1", "{source}");
        // A folder of loose assets has no creature records.
        mod_request.user_mod_assets_only = true;
        let assets_only = driver_from(&mod_request).unwrap();
        assert!(assets_only.creature_corpus_policy.is_none(), "{source}");
    }
}

fn corpus_dirs(root: &Path) -> [PathBuf; 3] {
    [root.join("source"), root.join("target"), root.join("target_data")]
}

#[test]
fn all_creatures_discovers_and_executes_on_retained_record_run() {
    let temp = tempfile::tempdir().unwrap();
    let mod_path = temp.path().join("mod");
    let dirs = corpus_dirs(temp.path());
    fs::create_dir_all(&dirs[1]).unwrap();
    let mut driver = driver_from(&fnv_request()).unwrap();
    let run = FakeRun { report: PhaseReport { records_deferred: 44, ..PhaseReport::default() }, ..FakeRun::default() };
    let sink = RecordingSink::default();
    let inputs = inputs("fnv", &mod_path, &[], &dirs);

    driver.run_creature_dependency_plan(&run, &sink, &inputs).unwrap();
    driver.run_creature_corpus_discovery(&run, &sink, &inputs).unwrap();
    driver.run_creature_corpus_execution(&run, &sink, &inputs).unwrap();

    let calls = run.calls.lock().unwrap();
    let phases: Vec<_> = calls.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(phases, ["plan_creature_dependencies", "discover_creature_corpus", "execute_creature_corpus"]);
    assert_eq!(calls[0].1["params"], json!({"debug_dir": "debug/creature_corpus"}));
    assert_eq!(calls[0].1["source"], json!(dirs[0]));
    assert_eq!(calls[0].1["target"], json!(dirs[1]), "the human skeleton for scripted idles");
    assert_eq!(calls[1].1["params"], json!({"profile": "all_creatures_v1", "debug_dir": "debug/creature_corpus"}));
    assert_eq!(calls[1].1["target"], json!(dirs[1]));
    assert_eq!(calls[1].1["target_data"], json!(dirs[2]));
    assert_eq!(calls[2].1["params"], json!({"plan_path": "debug/creature_corpus/plan.json", "mode": "strict"}));
    assert_eq!(calls[2].1["target"], json!(dirs[1]));
    assert!(driver.creature_corpus_discovered() && driver.creature_corpus_has_jobs() && driver.creature_corpus_executed());
}

#[test]
fn a_file_missing_from_the_creature_step_tells_the_player_what_to_do() {
    let temp = tempfile::tempdir().unwrap();
    let mod_path = temp.path().join("mod");
    let dirs = corpus_dirs(temp.path());
    fs::create_dir_all(&dirs[1]).unwrap();
    let sink = RecordingSink::default();
    let inputs = inputs("fnv", &mod_path, &[], &dirs);
    let failing = |message| {
        let mut driver = driver_from(&fnv_request()).unwrap();
        driver.run_creature_corpus_discovery(&FakeRun::default(), &sink, &inputs).unwrap();
        let run = FakeRun { fail: Some(message), ..FakeRun::default() };
        driver.run_creature_corpus_execution(&run, &sink, &inputs).unwrap_err().message()
    };
    let missing = failing("read converted artifact C:/BACUP/mods/FNV/debug/a.nif: The system cannot find the file specified. (os error 2)");
    assert!(missing.contains("debug/a.nif") && missing.contains("Exclude the whole BACUP folder"), "{missing}");
    assert_eq!(failing("creature family gecko is broken"), "creature family gecko is broken");
}

#[test]
fn creature_corpus_execution_guards() {
    let temp = tempfile::tempdir().unwrap();
    let mod_path = temp.path().join("mod");
    let dirs = corpus_dirs(temp.path());
    fs::create_dir_all(&dirs[1]).unwrap();
    let sink = RecordingSink::default();
    let inputs = inputs("fnv", &mod_path, &[], &dirs);
    let message = |r: UnifiedResult<Option<PhaseReport>>| match r {
        Err(UnifiedError::Invalid(m)) => m,
        other => panic!("expected an Invalid error, got {other:?}"),
    };

    let mut driver = driver_from(&fnv_request()).unwrap();
    let run = FakeRun::default();
    assert!(message(driver.run_creature_corpus_execution(&run, &sink, &inputs)).contains("discovery did not complete"));

    // No prepared jobs (Oblivion: all 992 creatures rejected): execution still runs, since it nulls the references to the creatures nobody wrote.
    driver.run_creature_corpus_discovery(&run, &sink, &inputs).unwrap();
    assert!(!driver.creature_corpus_has_jobs());
    assert!(driver.run_creature_corpus_execution(&run, &sink, &inputs).unwrap().is_some());
    assert!(driver.creature_corpus_executed());
    assert!(message(driver.run_creature_corpus_execution(&run, &sink, &inputs)).contains("already completed"));
    let phases: Vec<_> = run.calls.lock().unwrap().iter().map(|c| c.0.clone()).collect();
    assert_eq!(phases, ["discover_creature_corpus", "execute_creature_corpus"]);

    let mut none = driver_from(&request("fo76", &[])).unwrap();
    assert!(none.run_creature_dependency_plan(&run, &sink, &inputs).unwrap().is_none());
    assert!(none.run_creature_corpus_discovery(&run, &sink, &inputs).unwrap().is_none());
}

#[test]
fn world_only_audio_and_asset_paths() {
    assert!(is_world_only_audio_path("Music/Explore/x.xwm"));
    assert!(is_world_only_audio_path("Sound/FX/wind/loop.wav"));
    assert!(!is_world_only_audio_path("Sound/Voice/Skyrim.esm/npc.fuz"));
    assert!(is_world_only_audio_path("Sound/FX/UI/UI_LoadScreen_x.wav"));
    assert!(!is_world_only_audio_path(""));

    let fence: BTreeSet<String> = STARFIELD_EXCLUDE_SIGNATURES.iter().map(|s| s.to_string()).collect();
    assert!(!is_world_only_asset_path("Meshes/Actors/Wolf/w.nif", "nif", Some(&fence)));
    assert!(is_world_only_asset_path("Meshes/DLC01/Weapons/axe.nif", "nif", Some(&fence)), "weapons convert: their meshes go");
    assert!(is_world_only_asset_path("Meshes/DLC01/Clothes/hat.nif", "nif", Some(&fence)), "armor converts: its meshes go");
    assert!(!is_world_only_asset_path("Meshes/creationclub/xyz/armor/a.nif", "nif", None));
    assert!(is_world_only_asset_path("Meshes/Architecture/wall.nif", "nif", Some(&fence)));
    assert!(is_world_only_asset_path("Meshes/Weapons/axe.nif", "nif", Some(&BTreeSet::new())));
    assert!(is_world_only_asset_path("Textures/Landscape/grass.dds", "texture", Some(&fence)));
}

/// starfield:fo4's fence drops only fenced records' models: the REV-8 (FURN 3FFDB8) and its turret live
/// under `actors/`, as do creature skins; only files no record references (FaceGen) stay out there.
#[test]
fn starfield_fence_keeps_models_of_converted_records_under_actors() {
    let driver = driver_from(&request("starfield", &[])).unwrap();
    let owned = |sig: &str, path: &str| AssetRef { provenance: provenance(sig, "3FFDB8@Starfield.esm"), ..nif(path, "x") };
    for (sig, path) in [
        ("FURN", r"Actors\sfbgs004\RoverA\Mesh\Rev8\Rev8.nif"),
        ("WEAP", r"Actors\SFBGS004\sfbgs004_laserturret_rev8\Mesh\SFBGS_LaserTurret_Rev8.nif"),
        ("ARMA", r"Actors\Terrormorph\Mesh\terrormorph_base\Terrormorph_Base.nif"),
    ] {
        assert!(driver.is_selected_asset(&owned(sig, path)), "{sig} {path}");
    }
    assert!(!driver.is_selected_asset(&owned("BIOM", r"Actors\Terrormorph\Mesh\x.nif")), "a fenced record's model");
    assert!(!driver.is_selected_asset(&nif("Meshes/actors/character/facegendata/facegeom/starfield.esm/0001a2b3.nif", "x")));
    assert!(driver.is_selected_asset(&nif("Meshes/Architecture/wall.nif", "x")));
}
