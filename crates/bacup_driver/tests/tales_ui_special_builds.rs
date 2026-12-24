//! SWFs compare after decompression (zlib-ng container bytes differ from zlib 1.3.1).

mod tales_ui_replay_common;

use bacup_driver::tales_ui::special_builds;
use tales_ui_replay_common::Step;

#[test]
fn replays_special_builds_step() {
    let Some(step) = Step::load("special_builds") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let result = special_builds::convert(&step.inputs().source_data, &mod_dir.path().join("data")).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
