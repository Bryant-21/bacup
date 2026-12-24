mod tales_ui_replay_common;

use tales_ui_replay_common::Step;
use bacup_driver::tales_ui::mission_map::convert;

#[test]
fn mission_map_matches_the_baseline_golden() {
    let Some(step) = Step::load("mission_map") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let inputs = step.inputs();
    let result = convert(&inputs.source_data, mod_dir.path(), Some((&inputs.source(), &inputs.source_sha256()))).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
