//! The default-rule plan per pair, pinned. A schema or rule-table change shows up as a diff here;
//! review it, then re-bless with `TRANSLATE_BLESS=1 cargo test -p conv_translate --test plan_snapshot`.

use std::path::PathBuf;

use conv_translate::plan::{Defs, PairPlan};

const PAIRS: [(&str, &str); 5] = [("fo76", "fo4"), ("skyrimse", "fo4"), ("fnv", "fo4"), ("fo3", "fo4"), ("starfield", "fo4")];

#[test]
fn plans_match_their_snapshots() {
    let target = Defs::for_game("fo4").unwrap();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots");
    let bless = std::env::var_os("TRANSLATE_BLESS").is_some();
    let mut stale = Vec::new();
    for (source, target_game) in PAIRS {
        assert_eq!(target_game, target.game);
        let plan = PairPlan::build(&Defs::for_game(source).unwrap(), &target).dump();
        let path = dir.join(format!("plan_{source}-{target_game}.txt"));
        if bless {
            std::fs::write(&path, &plan).unwrap();
        // core.autocrlf checkouts carry CRLF.
        } else if std::fs::read_to_string(&path).ok().map(|s| s.replace("\r\n", "\n")).as_deref() != Some(plan.as_str()) {
            stale.push(path.display().to_string());
        }
    }
    assert!(stale.is_empty(), "plan snapshots differ (review, then TRANSLATE_BLESS=1): {stale:?}");
}
