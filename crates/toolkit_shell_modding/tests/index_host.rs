use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mk_core::settings::ToolkitSettings;
use mk_index::extraction::{build_manifest, save_manifest};
use toolkit_shell_modding::db_builder::{IndexBackend, Progress, VoiceInputs};
use toolkit_shell_modding::index_host::ToolkitIndexHost;
use toolkit_shell_modding::settings::indexes::{IndexHost, IndexKey, RebuildProgress};

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    voice_db_dirs: Mutex<Vec<PathBuf>>,
}

impl IndexBackend for Fake {
    fn build_swf(&self, game: &str, _: Option<&Path>, _: &Path, _: &dyn Fn(&str)) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("swf {game}"));
        Ok(())
    }
    fn voice_cache_path(&self, inputs: &VoiceInputs) -> Result<Option<PathBuf>, String> {
        self.voice_db_dirs.lock().unwrap().push(inputs.db_dir.to_path_buf());
        Ok(Some(inputs.db_dir.join(format!("{}_voice_reference.db", inputs.game))))
    }
    fn build_voice_reference(&self, _: &VoiceInputs, _: bool, _: Progress) -> Result<usize, String> {
        Ok(0)
    }
}

struct Env {
    dir: tempfile::TempDir,
    settings: ToolkitSettings,
    fake: Arc<Fake>,
    host: ToolkitIndexHost,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let settings = ToolkitSettings::from_path(dir.path().join("s.json"), dir.path().join("e.json"));
        let fake = Arc::new(Fake::default());
        let host = ToolkitIndexHost::new(dir.path(), dir.path().join("data"), fake.clone());
        fs::create_dir_all(dir.path().join("data")).unwrap();
        Self { dir, settings, fake, host }
    }

    fn db(&self, name: &str) -> PathBuf {
        self.dir.path().join("data").join(name)
    }

    fn game_root(&mut self) -> PathBuf {
        let root = self.dir.path().join("Fallout 4");
        fs::create_dir_all(root.join("Data")).unwrap();
        self.settings.set_game_root_dir("fo4", &root.display().to_string()).unwrap();
        root
    }

    fn wait_rebuild(&mut self) -> RebuildProgress {
        let start = Instant::now();
        loop {
            let progress = self.host.rebuild_progress().expect("a rebuild is running");
            if progress.done {
                return progress;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "rebuild did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn voice_reference_status_checks_the_index_in_db_dir() {
    let mut env = Env::new();
    let status = |env: &Env| env.host.index_status("fo4", IndexKey::VoiceReference, &env.settings);
    assert_eq!(status(&env).detail, "No game path");

    env.settings.set_game_root_dir("fo4", &env.dir.path().join("missing").display().to_string()).unwrap();
    assert_eq!(status(&env).detail, "No Data folder");

    env.game_root();
    assert_eq!(status(&env).detail, "Not built");
    fs::write(env.db("fo4_voice_reference.db"), b"").unwrap();
    let built = status(&env);
    assert!(built.built);
    assert_eq!(built.detail, "0 MB");
    assert!(env.fake.voice_db_dirs.lock().unwrap().iter().all(|d| *d == env.dir.path().join("data")));
}

#[test]
fn rebuild_one_index_reports_progress_then_clears() {
    let mut env = Env::new();
    env.game_root();
    let settings = env.settings.clone();
    assert!(env.host.rebuild_progress().is_none());
    env.host.start_rebuild("fo4", &settings, Some(IndexKey::Swf), &[IndexKey::VoiceReference]);
    let done = env.wait_rebuild();
    assert!(done.error.is_none(), "{:?}", done.error);
    assert!(env.host.rebuild_progress().is_none(), "dropped once done was reported");
    assert_eq!(*env.fake.calls.lock().unwrap(), ["swf fo4"]);

    env.host.start_rebuild("fo4", &settings, None, &[IndexKey::Swf]);
    env.wait_rebuild();
    assert_eq!(env.fake.calls.lock().unwrap()[1..], ["swf fo4"]);
}

#[test]
fn smart_extraction_records_the_output_dir_once() {
    let mut env = Env::new();
    let settings = env.settings.clone();
    env.host.start_archive_extraction("fo4", &settings, true, 3);
    assert_eq!(env.host.extract_snapshot().error, "No game path set.");

    let root = env.game_root();
    let archive = root.join("Data").join("Fallout4 - Main.ba2");
    fs::write(&archive, b"archive").unwrap();
    let out_dir = env.host.extracted_output_dir("fo4");
    assert_eq!(out_dir, env.dir.path().join("extracted").join("fo4"));
    fs::create_dir_all(&out_dir).unwrap();
    save_manifest(&out_dir, &build_manifest("fo4", &root.join("Data"), &[archive], None)).unwrap();

    let settings = env.settings.clone();
    env.host.start_archive_extraction("fo4", &settings, true, 3);
    let start = Instant::now();
    while env.host.extract_snapshot().extracting {
        assert!(start.elapsed() < Duration::from_secs(20), "extraction did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    let run = env.host.extract_snapshot();
    assert_eq!((run.error.as_str(), run.workers), ("", 3), "{}", run.status);
    assert!(env.host.apply_finished(&mut env.settings));
    assert!(!env.host.apply_finished(&mut env.settings));
    let extracted = env.settings.get_game_paths("fo4")["extracted_dir"].as_str().unwrap().to_owned();
    assert_eq!(PathBuf::from(extracted), out_dir);
    assert!(env.host.extract_status("fo4", &env.settings.clone()).up_to_date);
}
