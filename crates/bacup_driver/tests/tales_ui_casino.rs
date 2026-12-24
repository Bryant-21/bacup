mod tales_ui_replay_common;

use bacup_driver::tales_ui::casino;
use tales_ui_replay_common::Step;

#[test]
fn casino_replays_the_baseline_step() {
    let Some(step) = Step::load("37_casino") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let result = casino::convert(&step.inputs().source_data, &mod_dir.path().join("data")).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
