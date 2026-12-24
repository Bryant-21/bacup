//! `expedition_results` replayed against every golden step that lists this converter in `steps.json`.

mod tales_ui_replay_common;

use std::fs;

use tales_ui_replay_common::{Step, parity_root};
use bacup_driver::tales_ui::expedition_results::convert;
use serde_json::Value;

fn task_steps(task: &str) -> Vec<String> {
    let Some(root) = parity_root() else { return Vec::new() };
    let text = fs::read_to_string(root.join("steps.json")).unwrap_or_else(|e| panic!("steps.json unreadable: {e}"));
    let steps: Value = serde_json::from_str(&text).expect("steps.json is JSON");
    steps
        .as_array()
        .expect("steps.json is an array")
        .iter()
        .filter(|step| step["tasks"].as_array().is_some_and(|tasks| tasks.iter().any(|t| t == task)))
        .map(|step| step["step"].as_str().expect("step name").to_string())
        .collect()
}

#[test]
fn replays_every_golden_step_for_expedition_results() {
    for name in task_steps("T14") {
        let Some(step) = Step::load(&name) else { return };
        step.check_reads();
        let mod_dir = tempfile::tempdir().unwrap();
        step.seed(mod_dir.path());
        let result = convert(&step.inputs().source_data, &mod_dir.path().join("data"))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new(), "{name}");
    }
}
