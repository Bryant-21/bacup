//! Drops FO76 player IDLE branches that override incompatible FO4 anchors. FO76 adds children beneath vanilla
//! FO4 player-animation leaves that FO4 selects but whose events its graphs lack:
//! `RightReleaseChargingHoldForceFire` emits `attackReleaseChargingHoldForceFire`, absent from FO4's
//! first-person GunBehavior, so charged weapons never fire. FO76 also fixes FO4's `RaiderSeakRoot` typo to
//! `RaiderSneakRoot`; EditorID dedup then keeps an empty duplicate under `ActionSneak` that swallows
//! third-person crouch selection.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::world::World;

use super::zstring;

pub const FACTORY: RuleFactory = RuleFactory { name: "drop_incompatible_player_idles", build };

const INCOMPATIBLE_PLAYER_IDLE_EDITOR_IDS: &[&str] = &[
    "RaiderSneakRoot",
    "GunReadySneak",
    "RightReleaseChargingHoldEnd",
    "RightReleaseChargingHoldForceFire",
    "RightReleaseChargingHoldDefault",
];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(run.is_pair("fo76", "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut dropped = Vec::new();
        for id in world.target_form_ids(b"IDLE") {
            let Some(rec) = world.target_record(id) else { continue };
            let Some(eid) = zstring(&rec, b"EDID").map(|e| String::from_utf8_lossy(e).into_owned()) else { continue };
            if INCOMPATIBLE_PLAYER_IDLE_EDITOR_IDS.iter().any(|c| c.eq_ignore_ascii_case(&eid)) {
                world.delete(id);
                dropped.push(eid);
            }
        }
        let mut report = Report::default();
        report.deleted(FACTORY.name, dropped.len());
        if !dropped.is_empty() {
            dropped.sort_unstable();
            report.warn(FACTORY.name, format!("Dropped FO4-incompatible FO76 player IDLE branches: {dropped:?}"));
        }
        report
    }
}
