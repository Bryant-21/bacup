use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mk_core::settings::ToolkitSettings;
use toolkit_shell_modding::db_builder::{IndexBackend, Progress, VoiceInputs};
use toolkit_shell_modding::setup_wizard::{
    STEP_BUILD, STEP_EXTRACT, STEP_GAME_PATHS, STEP_GAME_SELECT, STEP_MOD_PREFIX, SetupWizard, validate_extracted,
};
use toolkit_shell_modding::settings::indexes::IndexKey;

#[derive(Default)]
struct Fake {
    swf_games: Mutex<Vec<String>>,
}

impl IndexBackend for Fake {
    fn build_swf(&self, game: &str, _: Option<&Path>, _: &Path, _: &dyn Fn(&str)) -> Result<(), String> {
        self.swf_games.lock().unwrap().push(game.to_string());
        Ok(())
    }
    fn voice_cache_path(&self, inputs: &VoiceInputs) -> Result<Option<PathBuf>, String> {
        Ok(Some(inputs.db_dir.join(format!("{}_voice_reference.db", inputs.game))))
    }
    fn build_voice_reference(&self, _: &VoiceInputs, _: bool, _: Progress) -> Result<usize, String> {
        Ok(1)
    }
}

struct Env {
    dir: tempfile::TempDir,
    settings: ToolkitSettings,
    fake: Arc<Fake>,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let settings = ToolkitSettings::from_path(dir.path().join("settings.json"), dir.path().join("variant.json"));
        fs::create_dir_all(dir.path().join("data")).unwrap();
        Self { dir, settings, fake: Arc::new(Fake::default()) }
    }

    fn wizard(&self, env_path: Option<PathBuf>, detect: impl Fn(&str) -> Option<String>) -> SetupWizard {
        let root = self.dir.path();
        SetupWizard::with_detector(&self.settings, root, root.join("data"), env_path, self.fake.clone(), detect)
    }

    fn fo4_install(&self) -> String {
        let root = self.dir.path().join("Fallout 4");
        fs::create_dir_all(root.join("Data")).unwrap();
        fs::write(root.join("Fallout4.exe"), b"").unwrap();
        fs::write(root.join("Data").join("Fallout4 - Main.ba2"), b"").unwrap();
        root.display().to_string()
    }

    fn extracted(&self) -> String {
        let dir = self.dir.path().join("extracted").join("fo4");
        fs::create_dir_all(dir.join("Meshes")).unwrap();
        dir.display().to_string()
    }
}

#[test]
fn navigation_requires_a_valid_game_and_skips_extract_when_not_needed() {
    let mut env = Env::new();
    let (install, extracted) = (env.fo4_install(), env.extracted());
    let mut wizard = env.wizard(None, |_| None);
    let settings = &mut env.settings;
    wizard.next(settings);
    assert_eq!(wizard.step(), STEP_GAME_SELECT);
    wizard.games.iter_mut().for_each(|g| g.selected = false);
    assert!(!wizard.can_advance());
    wizard.games[0].selected = true;
    wizard.next(settings);
    assert_eq!(wizard.step(), STEP_GAME_PATHS);
    assert!(!wizard.can_advance(), "no valid install yet");

    wizard.set_game_path("fo4", &install);
    assert!(wizard.can_advance());
    assert_eq!(wizard.games_needing_extraction(), ["fo4"]);
    wizard.next(settings);
    assert_eq!(wizard.step(), STEP_EXTRACT);
    assert!(!wizard.can_advance(), "extract or confirm the skip first");
    wizard.skip_extract_confirmed = true;
    wizard.next(settings);
    assert_eq!(wizard.step(), STEP_MOD_PREFIX);
    wizard.back();
    assert_eq!(wizard.step(), STEP_EXTRACT);
    wizard.back();

    wizard.set_extracted_dir("fo4", &extracted);
    assert!(wizard.games_needing_extraction().is_empty());
    wizard.next(settings);
    assert_eq!(wizard.step(), STEP_MOD_PREFIX, "nothing to extract");
    wizard.back();
    assert_eq!(wizard.step(), STEP_GAME_PATHS, "Back skips Extract too");
}

#[test]
fn finish_saves_choices_exports_env_and_offers_the_voice_index() {
    let mut env = Env::new();
    let install = env.fo4_install();
    let extracted = env.extracted();
    let env_file = env.dir.path().join(".env");
    fs::write(&env_file, "").unwrap();
    let mut wizard = env.wizard(Some(env_file.clone()), |_| None);
    wizard.set_game_path("fo4", &install);
    wizard.set_extracted_dir("fo4", &extracted);
    wizard.mod_prefix = "ABC".into();
    wizard.set_step(STEP_MOD_PREFIX, &mut env.settings);
    wizard.next(&mut env.settings);
    assert_eq!(wizard.step(), STEP_BUILD);

    let paths = env.settings.get_game_paths("fo4");
    assert_eq!(paths["root_dir"], install.as_str());
    assert_eq!(paths["extracted_dir"], extracted.as_str());
    assert!(env.settings.setup_complete);
    assert_eq!(env.settings.mod_prefix, "ABC");
    assert_eq!(env.settings.get_active_game(), "fo4");
    assert!(env.dir.path().join("settings.json").is_file());
    assert!(fs::read_to_string(&env_file).unwrap().contains("MOD_PREFIX=\"ABC\""));
    assert_eq!(wizard.build_indexes, [("fo4", IndexKey::VoiceReference, true)]);
}

#[test]
fn build_runs_the_checked_indexes_and_enables_done() {
    let mut env = Env::new();
    let install = env.fo4_install();
    let mut wizard = env.wizard(None, |_| None);
    wizard.set_game_path("fo4", &install);
    wizard.set_step(STEP_BUILD, &mut env.settings);
    assert!(!wizard.build_done());
    wizard.build_indexes.push(("fo4", IndexKey::Swf, true));
    for row in &mut wizard.build_indexes {
        row.2 = row.1 == IndexKey::Swf;
    }
    wizard.start_build(&mut env.settings);
    let start = Instant::now();
    while !wizard.build_done() {
        wizard.poll_build();
        assert!(start.elapsed() < Duration::from_secs(20), "build did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(*env.fake.swf_games.lock().unwrap(), ["fo4"]);

    let mut skipped = env.wizard(None, |_| None);
    skipped.set_step(STEP_BUILD, &mut env.settings);
    skipped.build_skipped = true;
    assert!(skipped.build_done());
}

#[test]
fn extracted_dirs_need_meshes() {
    let env = Env::new();
    assert!(!validate_extracted(""));
    assert!(!validate_extracted(&env.dir.path().display().to_string()));
    fs::create_dir_all(env.dir.path().join("Data").join("Meshes")).unwrap();
    assert!(validate_extracted(&env.dir.path().display().to_string()));
}
