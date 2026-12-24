mod tales_ui_replay_common;

use tales_ui_replay_common::Step;
use bacup_driver::tales_ui::challenge_map;

#[test]
fn challenge_map_replay_matches_the_baseline() {
    let Some(step) = Step::load("29_challenge_map") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let result = challenge_map::convert(&step.inputs().source_data, mod_dir.path()).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
