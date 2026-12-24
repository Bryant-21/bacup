mod tales_ui_replay_common;

use tales_ui_replay_common::Step;
use bacup_driver::tales_ui::daily_ops;

#[test]
fn daily_ops_ui_matches_the_baseline() {
    let Some(step) = Step::load("daily_ops") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let output_data = mod_dir.path().join("data");
    let result = daily_ops::convert(&step.inputs().source_data, &output_data).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}

#[test]
fn daily_ops_voice_matches_the_baseline() {
    let Some(step) = Step::load("daily_ops_voice") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let result = daily_ops::convert_voice(&step.inputs().source_data, mod_dir.path()).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
