//! Item-icon catalog replay on a seeded mod. Heavy (renders every item); run with `--ignored`.
//! BACUP writes FusionHUD's v2 `fo76.json` for SeventySix.esm only, so this checks that contract instead of recorded
//! bytes.

mod tales_ui_replay_common;

use std::path::PathBuf;

use tales_ui_replay_common::Step;
use bacup_driver::tales_ui::item_icons::{generate, master_strings, GameData, CATALOG, FO4_MASTERS};

const FO4_DATA: &str = r"C:\Games\Fallout 4\Data";
const WORKERS: usize = 8;

#[test]
#[ignore = "heavy: renders every item icon"]
fn item_icons_render_only_seventysix_into_the_v2_catalog() {
    let Some(step) = Step::load("item_icons") else { return };
    let Some(repo_root) = std::env::var_os("MK_REPO_ROOT") else {
        eprintln!("skipped item_icons_render_only_seventysix_into_the_v2_catalog: MK_REPO_ROOT is not set");
        return;
    };
    let dist_data = PathBuf::from(repo_root).join("dist/BACUP/mods/SeventySix/data").to_string_lossy().into_owned();
    let mod_dir = tempfile::tempdir().unwrap();
    // The replay's initial work/mod also holds the converted plugin's Strings\; prior.tsv (what Step::seed places) lists only the plugin.
    let g1_strings = PathBuf::from(std::env::var("MK_PARITY_DIR").unwrap()).join("regen/g1/full/plugins/Strings");
    std::fs::create_dir_all(mod_dir.path().join("Strings")).unwrap();
    for entry in std::fs::read_dir(g1_strings).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), mod_dir.path().join("Strings").join(entry.file_name())).unwrap();
    }
    step.seed(mod_dir.path());
    let data = GameData { directories: vec![dist_data, FO4_DATA.into()], archive_directories: vec![FO4_DATA.into()] };
    let masters: Vec<PathBuf> = FO4_MASTERS.iter().map(|n| PathBuf::from(FO4_DATA).join(n)).filter(|p| p.is_file()).collect();
    let strings = tempfile::tempdir().unwrap();
    master_strings(&data, &masters, strings.path()).unwrap();
    let mut plugins: Vec<_> = masters.into_iter().map(|m| (m, Some(strings.path().to_path_buf()))).collect();
    plugins.push((mod_dir.path().join("SeventySix.esm"), Some(mod_dir.path().join("Strings"))));
    let summary = generate(&plugins, &data, mod_dir.path(), "SeventySix.esm", Some(WORKERS)).unwrap();
    assert_eq!(PathBuf::from(summary["output"].as_str().unwrap()), mod_dir.path().join(CATALOG));
    let catalog: serde_json::Value = serde_json::from_slice(&std::fs::read(mod_dir.path().join(CATALOG)).unwrap()).unwrap();
    assert_eq!((&catalog["format"], &catalog["version"]), (&"fusion-item-icons".into(), &2.into()));
    assert!(!catalog["icons"].as_array().unwrap().is_empty());
    for section in ["forms", "fallback_forms"] {
        let plugins: Vec<_> = catalog[section].as_object().unwrap().keys().collect();
        assert!(plugins.iter().all(|p| *p == "SeventySix.esm"), "{section}: {plugins:?}");
    }
}
