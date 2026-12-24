//! Self-tests for the replay harness against the real goldens (skipped without MK_PARITY_DIR).

mod tales_ui_replay_common;

use std::fs;
use std::io::Write;
use std::path::Path;

use tales_ui_replay_common::{copy_tree, parity_root, Step};
use sha2::{Digest, Sha256};

const ACCUMULATOR: &str = "F4SE/Plugins/B21_TalesFromAppalachia_en.txt";

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn latest_writer_before(root: &Path, step: &str, rel: &str) -> String {
    let order: Vec<serde_json::Value> = serde_json::from_slice(&fs::read(root.join("steps.json")).unwrap()).unwrap();
    let names: Vec<&str> = order.iter().map(|e| e["step"].as_str().unwrap()).collect();
    let me = names.iter().position(|n| *n == step).unwrap();
    names[..me]
        .iter()
        .rev()
        .find(|n| fs::read_to_string(root.join("steps").join(n).join("changed.tsv")).unwrap().lines().any(|l| l.split('\t').next() == Some(rel)))
        .unwrap()
        .to_string()
}

fn assert_seeds_accumulator(name: &str) {
    let Some(root) = parity_root() else { return };
    let step = Step::load(name).unwrap();
    let mod_dir = tempfile::tempdir().unwrap();
    step.seed(mod_dir.path());
    let writer = latest_writer_before(&root, &step.name, ACCUMULATOR);
    assert_eq!(
        fs::read(mod_dir.path().join(ACCUMULATOR)).unwrap(),
        fs::read(root.join("steps").join(&writer).join("out").join(ACCUMULATOR)).unwrap(),
        "{name}: accumulator must equal {writer}'s output"
    );
}

#[test]
fn seeds_character_creation_from_menu_presentation() {
    if parity_root().is_some() {
        assert_eq!(latest_writer_before(&parity_root().unwrap(), "15_character_creation", ACCUMULATOR), "14_menu_presentation");
    }
    assert_seeds_accumulator("15_character_creation");
}

fn golden_mod(name: &str) -> Option<(Step, tempfile::TempDir)> {
    let root = parity_root()?;
    let step = Step::load(name).unwrap();
    let mod_dir = tempfile::tempdir().unwrap();
    copy_tree(&root.join("steps").join(&step.name).join("out"), mod_dir.path());
    Some((step, mod_dir))
}

const SWF: &str = "data/Interface/B21/TalesFromAppalachia/LegendaryPerks/legendaryperksmenu.swf";
const CONVERSION: &str = "data/Interface/B21/TalesFromAppalachia/LegendaryPerks/conversion.json";

fn recompress(swf: &[u8], flip_body_byte: bool) -> Vec<u8> {
    assert_eq!(&swf[..3], b"CWS");
    let mut body = swf_native::container::decompress(swf).unwrap().body;
    if flip_body_byte {
        let last = body.len() - 1;
        body[last] ^= 1;
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(&body).unwrap();
    let mut out = swf[..8].to_vec();
    out.extend(encoder.finish().unwrap());
    out
}

/// Rewrites the SWF and the hash fields; returns the step's `returned` dict as the converter would emit it.
fn rewrite_swf(step: &Step, mod_dir: &Path, flip: bool) -> serde_json::Value {
    let golden = fs::read(mod_dir.join(SWF)).unwrap();
    let recompressed = recompress(&golden, flip);
    assert_ne!(golden, recompressed, "recompression should change the CWS bytes");
    let json = fs::read_to_string(mod_dir.join(CONVERSION)).unwrap();
    assert!(json.contains(&sha256_hex(&golden)));
    fs::write(mod_dir.join(CONVERSION), json.replace(&sha256_hex(&golden), &sha256_hex(&recompressed))).unwrap();
    fs::write(mod_dir.join(SWF), &recompressed).unwrap();
    let returned = step.returned().to_string().replace(&sha256_hex(&golden), &sha256_hex(&recompressed));
    serde_json::from_str(&returned).unwrap()
}

#[test]
fn recompressed_swf_and_rewritten_hash_compare_equal_and_are_reported() {
    let Some((step, mod_dir)) = golden_mod("04_legendary_perks") else { return };
    let returned = rewrite_swf(&step, mod_dir.path(), false);
    assert_eq!(step.compare(mod_dir.path(), &returned), Vec::<String>::new());
    let notes = step.hash_substitutions();
    assert!(notes.iter().any(|n| n.contains(SWF)), "substitution must be reported: {notes:?}");
}

#[test]
fn changed_decompressed_byte_still_fails() {
    let Some((step, mod_dir)) = golden_mod("04_legendary_perks") else { return };
    let returned = rewrite_swf(&step, mod_dir.path(), true);
    let diffs = step.compare(mod_dir.path(), &returned);
    assert!(diffs.iter().any(|d| d.starts_with(SWF)), "{diffs:?}");
}
