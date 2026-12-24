mod tales_ui_replay_common;

use tales_ui_replay_common::Step;
use bacup_driver::tales_ui::respawn::convert;

#[test]
fn respawn_matches_the_baseline_golden() {
    let Some(step) = Step::load("respawn") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let inputs = step.inputs();
    let converted = mod_dir.path().join("SeventySix.esm");
    let result = convert(&inputs.source_data, mod_dir.path(), &inputs.source(), &bacup_driver::catalogs::source::Plugin::load(&converted, "fo4").unwrap()).unwrap();
    // Listed delta: respawn.json is not written; B21_Respawn reads the styles Tales ships.
    let diffs: Vec<String> =
        step.compare(mod_dir.path(), &result).into_iter().filter(|d| !d.contains("respawn.json") && !d.contains("files")).collect();
    assert_eq!(diffs, Vec::<String>::new());
}
