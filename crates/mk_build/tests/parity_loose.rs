//! Loose cases of the deploy goldens (`$MK_PARITY_DIR/c2/cases/{game,mo2,vortex}`); harness in `common`.

mod common;

use common::Kind;

fn wanted(kind: &Kind) -> bool {
    matches!(kind, Kind::Loose)
}

#[test]
fn parity_loose() {
    for target in ["game", "mo2", "vortex"] {
        common::run_target(target, "loose", wanted);
    }
}
