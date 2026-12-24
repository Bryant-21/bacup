mod tales_ui_replay_common;

use std::path::Path;

use tales_ui_replay_common::{Step, parity_root};
use bacup_driver::tales_ui::raid_rewards::convert;

const TRANSLATIONS: &str = "F4SE/Plugins/B21_TalesFromAppalachia_en.txt";
// Step 31's changed.tsv row for the translation accumulator: the state step 32 starts from.
const TRANSLATIONS_BEFORE_RAID: &str = "ff41e0116cf094b273f614dbc957c1966b61fc4529554af4e0c6a90ea31c691f";

/// `Step::seed` cannot place this file: step 32 read-modifies it, so `prior.tsv` records the hash after the step.
/// Seed the pre-step copy and check it against the hash step 31 recorded for it instead.
fn seed_translation_accumulator(mod_dir: &Path) {
    let root = parity_root().expect("MK_PARITY_DIR checked by Step::load");
    let bytes = std::fs::read(root.join("steps/31_expedition_results/out").join(TRANSLATIONS)).unwrap();
    assert_eq!(blake3::hash(&bytes).to_hex().as_str(), TRANSLATIONS_BEFORE_RAID);
    let target = mod_dir.join(TRANSLATIONS);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(target, bytes).unwrap();
}

#[test]
fn raid_rewards_replays_golden_step() {
    let Some(step) = Step::load("32_raid_rewards") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    seed_translation_accumulator(mod_dir.path());
    let result = convert(&step.inputs().source_data, &mod_dir.path().join("data")).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
