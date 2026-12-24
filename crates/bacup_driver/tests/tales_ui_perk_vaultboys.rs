mod tales_ui_replay_common;

use tales_ui_replay_common::Step;
use bacup_driver::tales_ui::perk_vaultboys::{convert, emit};

#[test]
fn perk_vaultboys_convert_replays_golden_step() {
    let Some(step) = Step::load("02_perk_vaultboys_convert") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let result = convert(&step.inputs().source_data, &mod_dir.path().join("data")).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}

#[test]
fn perk_vaultboys_emit_replays_golden_step() {
    let Some(step) = Step::load("03_perk_vaultboys_emit") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let inputs = step.inputs();
    let plugin = mod_dir.path().join("SeventySix.esm");
    let result = emit(
        &inputs.source(),
        &bacup_driver::catalogs::source::Plugin::load(&plugin, "fo4").unwrap(),
        mod_dir.path(),
        Some(&inputs.fo4_data),
        &bacup_driver::catalogs::source::open_target,
    ).unwrap();
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
