mod tales_ui_replay_common;

use tales_ui_replay_common::Step;
use bacup_driver::tales_ui::fishing::convert;

#[test]
fn fishing_step_matches_baseline() {
    let Some(step) = Step::load("fishing") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let result = convert(&step.inputs().source_data, &mod_dir.path().join("data")).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
