//! BACUP writes FusionHUD's v2 `fo76_power_armor.json` keyed to the converted ARMOs, so this checks that contract
//! instead of recorded bytes.

mod tales_ui_replay_common;

use std::path::PathBuf;

use tales_ui_replay_common::Step;
use bacup_driver::tales_ui::power_armor_icons::{CATALOG, generate};

#[test]
fn power_armor_icons_write_the_v2_catalog_for_seventysix_armor() {
    let Some(step) = Step::load("power_armor_icons") else { return };
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let fo4 = PathBuf::from(std::env::var("FO4_DATA_DIR").unwrap_or(r"C:\Games\Fallout 4\Data".into()));
    let masters: Vec<PathBuf> = ["Fallout4.esm"].iter().map(|n| fo4.join(n)).filter(|p| p.is_file()).collect();
    let output = generate(&step.inputs().source_data, mod_dir.path(), "SeventySix.esm", &masters).unwrap();
    assert_eq!(output, mod_dir.path().join(CATALOG));
    let catalog: serde_json::Value = serde_json::from_slice(&std::fs::read(&output).unwrap()).unwrap();
    assert_eq!((&catalog["format"], &catalog["version"]), (&"fusion-item-icons".into(), &2.into()));
    assert!(!catalog["icons"].as_array().unwrap().is_empty());
    let plugins: Vec<_> = catalog["forms"].as_object().unwrap().keys().collect();
    assert_eq!(plugins, ["SeventySix.esm"]);
}
