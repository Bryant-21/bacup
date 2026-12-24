//! "Repair Placed-Child Refs" sub-pass `relink_fo76_security_bars` (FO76 → FO4).
//!
//! FO76 latches place FO4's `SecurityBarBase01` (0F6265), so they run FO4's `securityBarScript`, but keep
//! FO76's links. FO4's script finds the barred door through the unkeyed link, the bar controller through
//! `LinkCustom01` and the thing to disable on release through `LinkCustom02`; with FO76's
//! `LinkSecurityBarDoor` / `LinkSecurityBar` / `TwoStateCollisionKeyword` it finds no door and never locks it.
//! The controller is the bar holding the door link; FO76's `LinkSecurityBar` may point either way, so each
//! other bar it joins gets `LinkCustom01` to the controller. Raw bytes, no re-encode.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

pub const FACTORY: RuleFactory = RuleFactory { name: "relink_fo76_security_bars", build };

const OBJECT_ID: u32 = 0x00FF_FFFF;
/// Fallout4.esm `SecurityBarBase01`; FO4 masters lead the output's master list.
const SECURITY_BAR_BASE: u32 = 0x000F_6265;
const LINK_SECURITY_BAR_DOOR: u32 = 0x09_56A8;
const LINK_SECURITY_BAR: u32 = 0x07_9FC1;
const TWO_STATE_COLLISION: u32 = 0x10_51E5;
const LINK_CUSTOM01: u32 = 0x0005_D5E6;
const LINK_CUSTOM02: u32 = 0x0005_D5E7;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

fn link(data: &[u8]) -> Option<(u32, u32)> {
    let word = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?));
    Some((word(0)?, word(4)?))
}

fn is_keyword(raw: u32, object_id: u32) -> bool {
    raw != 0 && raw & OBJECT_ID == object_id
}

fn xlkr(keyword: u32, target: u32) -> Sub {
    let mut data = keyword.to_le_bytes().to_vec();
    data.extend(target.to_le_bytes());
    Sub { sig: *b"XLKR", data }
}

fn is_security_bar(rec: &Rec) -> bool {
    rec.first(b"NAME").is_some_and(is_security_bar_base)
}

pub fn is_security_bar_base(name: &[u8]) -> bool {
    name.starts_with(&SECURITY_BAR_BASE.to_le_bytes())
}

fn relinked(mut rec: Rec, controller_of: &FxHashMap<u32, u32>) -> Option<Rec> {
    let before = rec.subs.clone();
    rec.subs.retain(|s| s.sig != *b"XLKR" || link(&s.data).is_none_or(|(keyword, _)| !is_keyword(keyword, LINK_SECURITY_BAR)));
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"XLKR") {
        let Some((keyword, target)) = link(&sub.data) else { continue };
        if is_keyword(keyword, LINK_SECURITY_BAR_DOOR) {
            *sub = xlkr(0, target);
        } else if is_keyword(keyword, TWO_STATE_COLLISION) {
            *sub = xlkr(LINK_CUSTOM02, target);
        }
    }
    if let Some(controller) = controller_of.get(&rec.form_id) {
        let at = rec.subs.iter().rposition(|s| s.sig == *b"XLKR").map_or_else(
            || rec.subs.iter().position(|s| s.sig == *b"DATA").unwrap_or(rec.subs.len()),
            |last| last + 1,
        );
        rec.subs.insert(at, xlkr(LINK_CUSTOM01, *controller));
    }
    (rec.subs != before).then_some(rec)
}

/// Non-controller bar → the controller its `LinkSecurityBar` joins it to, in either direction.
fn controllers(bars: &[Rec]) -> FxHashMap<u32, u32> {
    let links = |rec: &Rec| rec.subs.iter().filter(|s| s.sig == *b"XLKR").filter_map(|s| link(&s.data)).collect::<Vec<_>>();
    let holds_door = |rec: &Rec| links(rec).iter().any(|(keyword, _)| is_keyword(*keyword, LINK_SECURITY_BAR_DOOR));
    let controller_ids: Vec<u32> = bars.iter().filter(|r| holds_door(r)).map(|r| r.form_id).collect();
    let mut out = FxHashMap::default();
    for rec in bars {
        for (_, target) in links(rec).into_iter().filter(|(k, _)| is_keyword(*k, LINK_SECURITY_BAR)) {
            let (bar, controller) = if controller_ids.contains(&target) { (rec.form_id, target) } else { (target, rec.form_id) };
            if bar != controller && !controller_ids.contains(&bar) && controller_ids.contains(&controller) {
                out.insert(bar, controller);
            }
        }
    }
    out
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let frozen = &*world;
        let ids = frozen.target_form_ids(b"REFR");
        let bars: Vec<Rec> = ids.par_iter().filter_map(|&raw| frozen.target_record(raw)).filter(is_security_bar).collect();
        let controller_of = controllers(&bars);
        let changed: Vec<Rec> = bars.into_iter().filter_map(|rec| relinked(rec, &controller_of)).collect();
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: u32 = 0x0900_0000;

    fn bar(form_id: u32, links: &[(u32, u32)]) -> Rec {
        let mut subs = vec![Sub { sig: *b"NAME", data: SECURITY_BAR_BASE.to_le_bytes().to_vec() }];
        subs.extend(links.iter().map(|(k, t)| xlkr(*k, *t)));
        subs.push(Sub { sig: *b"DATA", data: vec![0; 24] });
        Rec { sig: *b"REFR", form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn links(rec: &Rec) -> Vec<(u32, u32)> {
        rec.subs.iter().filter(|s| s.sig == *b"XLKR").filter_map(|s| link(&s.data)).collect()
    }

    #[test]
    fn single_latch_gets_fo4_door_and_collision_links() {
        // Latch 5B6FF5 → door 5B6FF6, collision box 5B6FF7 (as converted).
        let latch = bar(OWN | 0x5B_6FF5, &[(TWO_STATE_COLLISION, OWN | 0x5B_6FF7), (OWN | LINK_SECURITY_BAR_DOOR, OWN | 0x5B_6FF6)]);
        let out = relinked(latch, &controllers(&[])).unwrap();
        assert_eq!(links(&out), [(LINK_CUSTOM02, OWN | 0x5B_6FF7), (0, OWN | 0x5B_6FF6)]);
        assert!(relinked(out, &FxHashMap::default()).is_none());
    }

    #[test]
    fn secondary_bars_link_to_the_controller_from_either_direction() {
        let door = OWN | 0x10;
        let (controller, pointing_in, pointed_at) = (OWN | 1, OWN | 2, OWN | 3);
        let bars = [
            bar(controller, &[(OWN | LINK_SECURITY_BAR_DOOR, door), (OWN | LINK_SECURITY_BAR, pointed_at)]),
            bar(pointing_in, &[(OWN | LINK_SECURITY_BAR, controller)]),
            bar(pointed_at, &[]),
        ];
        let map = controllers(&bars);
        let out: Vec<Vec<(u32, u32)>> = bars.into_iter().map(|b| relinked(b, &map).map(|r| links(&r)).unwrap()).collect();
        assert_eq!(out, [vec![(0, door)], vec![(LINK_CUSTOM01, controller)], vec![(LINK_CUSTOM01, controller)]]);
    }
}
