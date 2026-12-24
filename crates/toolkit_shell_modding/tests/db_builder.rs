use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use toolkit_shell_modding::db_builder::{
    DbBuilder, DbBuilderConfig, IndexBackend, Progress, VoiceInputs, parse_line_ratio, progress_ranges,
};
use toolkit_shell_modding::settings::indexes::IndexKey;

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    swf_extracted_dirs: Mutex<Vec<Option<PathBuf>>>,
    fail_swf: bool,
}

impl Fake {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl IndexBackend for Fake {
    fn build_swf(&self, game: &str, extracted_dir: Option<&Path>, _db_dir: &Path, log: &dyn Fn(&str)) -> Result<(), String> {
        log("5/10 files");
        self.swf_extracted_dirs.lock().unwrap().push(extracted_dir.map(Path::to_path_buf));
        self.calls.lock().unwrap().push(format!("swf {game}"));
        if self.fail_swf { Err("no Interface".into()) } else { Ok(()) }
    }

    fn voice_cache_path(&self, _inputs: &VoiceInputs) -> Result<Option<PathBuf>, String> {
        Ok(None)
    }

    fn build_voice_reference(&self, _inputs: &VoiceInputs, _force: bool, progress: Progress) -> Result<usize, String> {
        progress(1, 2, "half");
        self.calls.lock().unwrap().push("voice".into());
        Ok(7)
    }
}

fn config(game: &str, enabled: &[IndexKey], dir: &Path) -> DbBuilderConfig {
    let mut c = DbBuilderConfig::new(game, dir.join("data"));
    fs::create_dir_all(&c.db_dir).unwrap();
    c.enabled = enabled.to_vec();
    c
}

fn builder(c: DbBuilderConfig) -> (DbBuilder, Arc<Fake>) {
    let fake = Arc::new(Fake::default());
    (DbBuilder::new(c, fake.clone()), fake)
}

#[test]
fn progress_ranges_split_the_run_evenly_in_canonical_order() {
    assert_eq!(
        progress_ranges(&[IndexKey::VoiceReference, IndexKey::Swf]),
        vec![(IndexKey::Swf, (0.0, 0.5)), (IndexKey::VoiceReference, (0.5, 1.0))]
    );
    assert_eq!(progress_ranges(&[IndexKey::Swf]), vec![(IndexKey::Swf, (0.0, 1.0))]);
    assert!(progress_ranges(&[]).is_empty());
}

#[test]
fn line_ratio_parsing() {
    assert_eq!(parse_line_ratio("1,234/5,000 files"), Some(0.2468));
    assert_eq!(parse_line_ratio("done (42%)"), Some(0.42));
    assert_eq!(parse_line_ratio("at 7% now"), Some(0.07));
    assert_eq!(parse_line_ratio("a/b then 50%"), Some(0.5));
    assert_eq!(parse_line_ratio("0/0"), None);
    assert_eq!(parse_line_ratio("x100% y"), None);
    assert_eq!(parse_line_ratio("nothing here"), None);
}

#[test]
fn swf_phase_routes_through_the_backend_with_the_extracted_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let mut c = config("fo4", &[IndexKey::Swf], tmp.path());
    c.extracted_dir = "X:/extracted/fo4".into();
    let (b, fake) = builder(c);
    b.run_phase(IndexKey::Swf).unwrap();
    assert_eq!(fake.calls(), vec!["swf fo4"]);
    assert_eq!(*fake.swf_extracted_dirs.lock().unwrap(), vec![Some(PathBuf::from("X:/extracted/fo4"))]);
    assert_eq!((b.status().as_str(), b.phase().as_str()), ("swf build complete", "swf"));
    assert_eq!(b.progress(), 1.0);
}

#[test]
fn swf_extracted_dir_falls_back_to_the_game_data_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let mut c = config("fo4", &[IndexKey::Swf], tmp.path());
    c.game_root = "X:/Games/Fallout 4".into();
    let (b, fake) = builder(c);
    b.run_phase(IndexKey::Swf).unwrap();
    assert_eq!(*fake.swf_extracted_dirs.lock().unwrap(), vec![Some(PathBuf::from("X:/Games/Fallout 4").join("Data"))]);
}

#[test]
fn forced_swf_rebuild_deletes_the_old_database_first() {
    let tmp = tempfile::tempdir().unwrap();
    let mut c = config("fo4", &[IndexKey::Swf], tmp.path());
    c.force_rebuild = true;
    let old = c.db_dir.join("fo4_swf_shapes.db");
    fs::write(&old, b"old").unwrap();
    let (b, _) = builder(c);
    b.run_phase(IndexKey::Swf).unwrap();
    assert!(!old.exists());
}

#[test]
fn a_failed_swf_build_is_reported_and_the_run_carries_on() {
    let tmp = tempfile::tempdir().unwrap();
    let mut c = config("fo4", &[IndexKey::Swf, IndexKey::VoiceReference], tmp.path());
    let root = tmp.path().join("fo4");
    fs::create_dir_all(root.join("Data")).unwrap();
    c.game_root = root.to_string_lossy().into_owned();
    let fake = Arc::new(Fake { fail_swf: true, ..Fake::default() });
    let b = DbBuilder::new(c, fake.clone());
    b.run_blocking();
    assert_eq!(fake.calls(), vec!["swf fo4", "voice"]);
    let s = b.snapshot();
    assert!(s.done && s.error.is_empty() && s.progress == 1.0);
}

#[test]
fn full_run_walks_phases_in_order_and_reaches_one() {
    let tmp = tempfile::tempdir().unwrap();
    let mut c = config("fo4", &IndexKey::ALL, tmp.path());
    let root = tmp.path().join("fo4");
    fs::create_dir_all(root.join("Data")).unwrap();
    c.game_root = root.to_string_lossy().into_owned();
    let (mut b, fake) = builder(c);
    b.start();
    b.join();
    assert_eq!(fake.calls(), vec!["swf fo4", "voice"]);
    let s = b.snapshot();
    assert!(s.done && s.progress == 1.0 && s.status == "All databases built successfully.");
}

#[test]
fn voice_phase_skips_without_data_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let (b, fake) = builder(config("fo4", &[IndexKey::VoiceReference], tmp.path()));
    b.run_phase(IndexKey::VoiceReference).unwrap();
    assert_eq!(b.status(), "No game Data folder found - skipping voice reference index.");
    assert!(fake.calls().is_empty());
}
