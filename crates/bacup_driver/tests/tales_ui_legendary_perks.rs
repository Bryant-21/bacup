mod tales_ui_replay_common;

use bacup_driver::tales_ui::legendary_perks::convert;
use tales_ui_replay_common::Step;

#[test]
fn legendary_perks_replays_baseline_step() {
    let Some(step) = Step::load("legendary_perks") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let result = convert(&step.inputs().source_data, &mod_dir.path().join("data")).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
