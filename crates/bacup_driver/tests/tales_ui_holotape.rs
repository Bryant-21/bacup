mod tales_ui_replay_common;

use bacup_driver::tales_ui::holotape::copy_fo76_holotape_programs;
use serde_json::Value;

#[test]
fn holotape_programs_match_the_baseline() {
    let Some(step) = tales_ui_replay_common::Step::load("holotape") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let copied = copy_fo76_holotape_programs(&step.inputs().source_data, &mod_dir.path().join("data")).unwrap();
    let result = Value::Array(copied.into_iter().map(Value::String).collect());
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
