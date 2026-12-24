mod tales_ui_replay_common;

use std::fs;

use tales_ui_replay_common::{Step, parity_root};
use bacup_driver::tales_ui::perk_cards::convert;
use swf_native::tag_edit::uncompressed;

#[test]
fn perk_cards_replays_golden_step() {
    let Some(step) = Step::load("05_perk_cards") else { return };
    step.check_reads();
    let mod_dir = tempfile::tempdir().unwrap();
    let mut result = convert(&step.inputs().source_data, &mod_dir.path().join("data")).unwrap();

    // The manifest hashes each output's compressed bytes, and the re-deflated CWS movies are not zlib 1.3.1's
    // streams. The hashes may differ only where the decompressed movies are equal; `step.compare` still compares the
    // SWF files.
    let golden_out = parity_root().unwrap().join("steps/05_perk_cards/out/data");
    let golden = step.returned();
    let mut recompressed: Vec<(String, String)> = Vec::new();
    for (ours, theirs) in result["files"].as_array_mut().unwrap().iter_mut().zip(golden["files"].as_array().unwrap()) {
        if ours["sha256"] == theirs["sha256"] {
            continue;
        }
        let path = theirs["path"].as_str().unwrap();
        let golden_bytes = fs::read(golden_out.join(path)).unwrap();
        let our_bytes = fs::read(mod_dir.path().join("data").join(path)).unwrap();
        if uncompressed(&our_bytes).unwrap() == uncompressed(&golden_bytes).unwrap() {
            recompressed.push((theirs["sha256"].as_str().unwrap().into(), ours["sha256"].as_str().unwrap().into()));
            ours["sha256"] = theirs["sha256"].clone();
        }
    }
    let mut diffs = step.compare(mod_dir.path(), &result);

    let manifest = "data/Interface/B21/TalesFromAppalachia/PerkCards/conversion.json";
    let expected_manifest = recompressed.iter().fold(
        fs::read_to_string(golden_out.join(manifest.trim_start_matches("data/"))).unwrap(),
        |text, (golden_sha, our_sha)| text.replace(golden_sha, our_sha),
    );
    assert_eq!(fs::read_to_string(mod_dir.path().join(manifest)).unwrap(), expected_manifest);
    diffs.retain(|diff| !diff.starts_with(manifest));
    assert_eq!(diffs, Vec::<String>::new());
}
