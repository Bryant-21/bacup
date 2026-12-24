mod tales_ui_replay_common;

use tales_ui_replay_common::Step;
use bacup_driver::tales_ui::emotes;

#[test]
fn emotes_match_the_baseline() {
    let Some(step) = Step::load("emotes") else { return };
    step.check_reads();
    let inputs = step.inputs().clone();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let result = emotes::convert(&inputs.source_data, mod_dir.path(), &inputs.source(), &inputs.source_sha256(), &inputs.fo4_extracted).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
