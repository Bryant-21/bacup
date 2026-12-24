//! Drops PERK entry-point effects FO4 has no handler for: entry point, function or `EPFT` past FO4's tables
//! (`conv_core::fo4::perk_entry_point_unsupported`). FO4's last entry point is 157; FO76 adds 158..=211,
//! which xEdit reports as `<Unknown: N>`. None has an FO4 equivalent, and the ones Tales and B21_CND
//! reproduce are read from the conversion's source catalogs, so the whole `PRKE`..`PRKF` run goes. FO76's
//! vendor TRADE perks also lose their Activate choices and the scripts behind them: FusionFramework's quick
//! trade offers Trade on every vendor.

use conv_core::error::ConversionError;
use conv_core::fo4;
use conv_core::plugin::Sub;
use conv_core::world::World;

use crate::family::{Ctx, Tally};

const ENTRY_POINT_EFFECT: u8 = 2;
const VENDOR_TRADE_PERKS: [u32; 5] = [0x4F5633, 0x5614E5, 0x59276C, 0x593DD5, 0x5A11A2];
const ACTIVATE: u8 = 14;
const ADD_ACTIVATE_CHOICE: u8 = 9;

fn unsupported_on_fo4(effect: &[Sub]) -> bool {
    let Some(data) = effect.get(1).filter(|s| s.sig == *b"DATA") else { return false };
    let Some(&entry_point) = data.data.first() else { return false };
    let function = data.data.get(1).copied().unwrap_or(0);
    let epft = effect.iter().find(|s| s.sig == *b"EPFT").and_then(|s| s.data.first().copied()).unwrap_or(0);
    fo4::perk_entry_point_unsupported(entry_point, function, epft).is_some()
}

fn activate_choice(effect: &[Sub]) -> bool {
    effect.get(1).filter(|s| s.sig == *b"DATA").is_some_and(|data| data.data.get(..2) == Some(&[ACTIVATE, ADD_ACTIVATE_CHOICE][..]))
}

fn drop_entry_points(subs: &mut Vec<Sub>, drop: impl Fn(&[Sub]) -> bool) -> usize {
    let mut kept = Vec::with_capacity(subs.len());
    let mut run: Vec<Sub> = Vec::new();
    let mut dropped = 0;
    for sub in subs.drain(..) {
        if sub.sig == *b"PRKE" || !run.is_empty() {
            let end = sub.sig == *b"PRKF";
            run.push(sub);
            if end {
                if run[0].data.first() == Some(&ENTRY_POINT_EFFECT) && drop(&run) { dropped += 1 } else { kept.append(&mut run) }
                run.clear();
            }
        } else {
            kept.push(sub);
        }
    }
    kept.append(&mut run);
    *subs = kept;
    dropped
}

fn strip_vendor_trade(subs: &mut Vec<Sub>) -> usize {
    let dropped = drop_entry_points(subs, activate_choice);
    subs.retain(|s| s.sig != *b"VMAD");
    dropped
}

pub fn run(world: &mut World<'_>, _ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let mut effects = 0;
    let mut vendor_trade = 0;
    for raw in world.target_form_ids(b"PERK") {
        let Some(mut rec) = world.target_record(raw) else { continue };
        let key = world.target_key(raw);
        let mut dropped = drop_entry_points(&mut rec.subs, unsupported_on_fo4);
        if world.is_target_plugin(key) && VENDOR_TRADE_PERKS.contains(&key.local) {
            let choices = strip_vendor_trade(&mut rec.subs);
            vendor_trade += choices;
            dropped += choices;
        }
        if dropped == 0 {
            continue;
        }
        effects += dropped;
        tally.upserts.push(world.encode_target_record(rec)?);
        tally.changed += 1;
    }
    tally.message = Some(format!("drop_fo76_foreign_perk_entry_points:perks={};effects={effects};vendor_trade_choices={vendor_trade}", tally.changed));
    Ok(tally)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(sig: &[u8; 4], data: &[u8]) -> Sub {
        Sub { sig: *sig, data: data.to_vec() }
    }

    #[test]
    fn only_entry_points_past_fo4s_last_are_dropped() {
        let fo4_entry = [sub(b"PRKE", &[2, 0, 0]), sub(b"DATA", &[157, 1, 1]), sub(b"EPFT", &[1]), sub(b"EPFD", &[0; 4]), sub(b"PRKF", &[])];
        let fo76_entry = [sub(b"PRKE", &[2, 0, 0]), sub(b"DATA", &[167, 1, 1]), sub(b"PRKC", &[0]), sub(b"CTDA", &[0; 32]), sub(b"EPFT", &[1]), sub(b"EPFD", &[0; 4]), sub(b"PRKF", &[])];
        let ability = [sub(b"PRKE", &[1, 0, 0]), sub(b"DATA", &[0xF0, 0x12, 0, 0]), sub(b"PRKF", &[])];
        let head = [sub(b"EDID", b"P\0"), sub(b"DATA", &[0xFF, 0, 1, 0, 0])];
        let mut subs: Vec<Sub> = head.iter().chain(&fo76_entry).chain(&fo4_entry).chain(&ability).chain(&fo76_entry).cloned().collect();
        assert_eq!(drop_entry_points(&mut subs, unsupported_on_fo4), 2);
        let expected: Vec<Sub> = head.iter().chain(&fo4_entry).chain(&ability).cloned().collect();
        assert_eq!(subs, expected);
    }

    #[test]
    fn vendor_trade_perks_keep_everything_but_their_activate_choices_and_scripts() {
        let choice = |keyword: u8| [sub(b"PRKE", &[2, 0, 0]), sub(b"DATA", &[ACTIVATE, ADD_ACTIVATE_CHOICE, 2]), sub(b"PRKC", &[1]), sub(b"CTDA", &[keyword; 32]), sub(b"EPF2", b"Trade\0"), sub(b"EPF3", &[0; 4]), sub(b"PRKF", &[])];
        let other_activate = [sub(b"PRKE", &[2, 0, 0]), sub(b"DATA", &[ACTIVATE, 8, 2]), sub(b"PRKF", &[])];
        let ability = [sub(b"PRKE", &[1, 0, 0]), sub(b"DATA", &[0x0E, 9, 0, 0]), sub(b"PRKF", &[])];
        let head = [sub(b"EDID", b"W05_PlayerSpecialVendorInteractChoicePerk\0"), sub(b"VMAD", &[6, 0, 2, 0]), sub(b"DATA", &[1, 1, 1, 0, 0])];
        let mut subs: Vec<Sub> = head.iter().chain(&choice(1)).chain(&other_activate).chain(&choice(2)).chain(&ability).cloned().collect();
        assert_eq!(strip_vendor_trade(&mut subs), 2);
        let expected: Vec<Sub> = [&head[0], &head[2]].into_iter().chain(&other_activate).chain(&ability).cloned().collect();
        assert_eq!(subs, expected);
    }
}
