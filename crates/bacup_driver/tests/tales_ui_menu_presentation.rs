mod tales_ui_replay_common;

use tales_ui_replay_common::Step;
use bacup_driver::tales_ui::menu_presentation::{self, deploy};
use serde_json::json;

#[test]
fn menu_presentation_and_always_loose_match_the_baseline() {
    let Some(convert_step) = Step::load("menu_presentation") else { return };
    convert_step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    convert_step.seed(mod_dir.path());
    let inputs = convert_step.inputs();
    let result = menu_presentation::convert(
        &inputs.source_data,
        &inputs.fo76_install.to_string_lossy(),
        &mod_dir.path().join("data"),
        Some(&inputs.fo4_extracted),
        Some(&inputs.fo4_data),
        None,
    )
    .unwrap();
    assert_eq!(convert_step.compare(mod_dir.path(), &result), Vec::<String>::new());

    let loose_step = Step::load("always_loose").unwrap();
    loose_step.check_reads();
    loose_step.seed(mod_dir.path());
    let count = deploy::write_always_loose(mod_dir.path()).unwrap();
    assert_eq!(loose_step.compare(mod_dir.path(), &json!(count)), Vec::<String>::new());
}
