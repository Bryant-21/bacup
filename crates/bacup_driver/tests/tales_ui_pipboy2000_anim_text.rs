mod tales_ui_replay_common;

use tales_ui_replay_common::Step;
use bacup_driver::tales_ui::pipboy2000_anim_text::{DataSource, base_source, emit};
use serde_json::json;

#[test]
#[ignore = "heavy: reads the Fallout 4 animations archive"]
fn pipboy2000_anim_text_matches_the_baseline_golden() {
    let Some(step) = Step::load("pipboy2000_anim_text") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let converted = DataSource::new(Some(&mod_dir.path().join("data")), &[]).unwrap();
    let base = base_source(&step.inputs().fo4_data).unwrap();
    let mut messages = Vec::new();
    let written = emit(mod_dir.path(), &converted, &base, &mut |m| messages.push(m.to_string())).unwrap();
    let seconds = regex::Regex::new(r"(=| in )\d+(\.\d+)?s").unwrap();
    let messages: Vec<String> = messages.iter().map(|m| seconds.replace_all(m, "${1}<t>s").into_owned()).collect();
    let result = json!({
        "written": written.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        "native_messages": messages,
    });
    assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
}
