//! Injects the minimum required child block into records the port left structurally incomplete, so xEdit's
//! FO4 grammar stops reporting a phantom "Found a NULL reference". ENCH/SPEL with no Effect get a
//! `DamageHealth` `EFID` plus an all-zero `EFIT`. Three verified effect-less SeventySix.esm ALCH get
//! `RestoreHealthGeneric` the same way. An NPC_ with no CNAM gets `Citizen` at its schema slot (CNAM sits
//! mid-record; a wrong offset trades this error for "out of order subrecord").

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use crate::family::{Ctx, Tally, u32_at};

const BASE_MASTER: &str = "Fallout4.esm";
const STUB_BASE_EFFECT_LOCAL: u32 = 0x0011_D53C;
const ALCH_STUB_BASE_EFFECT_LOCAL: u32 = 0x0002_3735;
const VERIFIED_EFFECTLESS_ALCH_LOCALS: [u32; 3] = [0x007B_11A5, 0x0063_F048, 0x0063_F047];
const SOURCE_MASTER: &str = "SeventySix.esm";
const ALCH_EFFECT_CHILD_SIGS: [&[u8; 4]; 5] = [b"EFID", b"EFIT", b"CTDA", b"CIS1", b"CIS2"];
const FALLBACK_CLASS_LOCAL: u32 = 0x0001_326B;

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    if !world.target.masters.iter().any(|m| m.eq_ignore_ascii_case(BASE_MASTER)) {
        return Ok(tally);
    }
    let base = world.intern(BASE_MASTER);
    let base_raw = |world: &World<'_>, local| world.target_raw(FormKey { plugin: base, local }).expect("Fallout4.esm is a target master");
    let mut changed = Vec::new();

    if world.target.name.eq_ignore_ascii_case(SOURCE_MASTER) {
        for raw in world.target_form_ids(b"ALCH") {
            if !VERIFIED_EFFECTLESS_ALCH_LOCALS.contains(&(raw & 0x00FF_FFFF)) || !world.is_target_plugin(world.target_key(raw)) {
                continue;
            }
            let Some(mut rec) = world.target_record(raw) else { continue };
            if rec.subs.iter().any(|s| s.sig == *b"EFID" && !is_null_effect(&s.data)) {
                continue;
            }
            rec.subs.retain(|s| !ALCH_EFFECT_CHILD_SIGS.contains(&&s.sig));
            push_effect(&mut rec, base_raw(world, ALCH_STUB_BASE_EFFECT_LOCAL));
            changed.push(rec);
        }
    }

    for sig in [b"ENCH", b"SPEL"] {
        for raw in world.target_form_ids(sig) {
            let Some(mut rec) = world.target_record(raw) else { continue };
            if rec.first(b"EFID").is_some() {
                continue;
            }
            push_effect(&mut rec, base_raw(world, STUB_BASE_EFFECT_LOCAL));
            changed.push(rec);
        }
    }

    let defs = conv_core::defs::Defs::for_game(&ctx.target_game)?;
    let cnam_order = defs.rec(b"NPC_").and_then(|defs| defs.defs.iter().position(|d| d.sig == *b"CNAM"));
    if let Some(cnam_order) = cnam_order {
        for raw in world.target_form_ids(b"NPC_") {
            let Some(mut rec) = world.target_record(raw) else { continue };
            if rec.first(b"CNAM").is_some() {
                continue;
            }
            let at = rec.subs.iter().position(|s| npc_subrecord_order(&s.sig).is_some_and(|i| i > cnam_order)).unwrap_or(rec.subs.len());
            rec.subs.insert(at, Sub { sig: *b"CNAM", data: base_raw(world, FALLBACK_CLASS_LOCAL).to_le_bytes().to_vec() });
            changed.push(rec);
        }
    }

    tally.changed = changed.len() as u32;
    for rec in changed {
        tally.upserts.push(world.encode_target_record(rec)?);
    }
    Ok(tally)
}

fn is_null_effect(data: &[u8]) -> bool {
    data.len() == 4 && u32_at(data, 0).is_some_and(|raw| raw & 0x00FF_FFFF == 0)
}

fn push_effect(rec: &mut Rec, effect: u32) {
    rec.subs.push(Sub { sig: *b"EFID", data: effect.to_le_bytes().to_vec() });
    rec.subs.push(Sub { sig: *b"EFIT", data: vec![0; 12] });
}

/// A subrecord's rank in the FO4 NPC_ order by its LAST occurrence: the grammar lists FULL (and others)
/// twice, and a real NPC's lone post-template FULL is the Name, after CNAM.
fn npc_subrecord_order(sig: &[u8; 4]) -> Option<usize> {
    NPC_SUBRECORD_ORDER.iter().rposition(|s| s.as_bytes() == sig)
}

const NPC_SUBRECORD_ORDER: &[&str] = &[
    "EDID", "VMAD", "OBND", "PTRN", "STCP", "ACBS", "SNAM", "INAM", "VTCK", "TPLT", "LTPT", "LTPC", "TPTA", "RNAM", "SPCT", "SPLO",
    "DEST", "DAMC", "DSTD", "DSTA", "DMDL", "DMDT", "DMDC", "DMDS", "DSTF", "WNAM", "ANAM", "ATKR", "ATKD", "ATKE", "ATKW", "ATKS",
    "ATKT", "SPOR", "OCOR", "GWOR", "ECOR", "FCPL", "RCLR", "PRKZ", "PRKR", "PRPS", "FTYP", "NTRM", "COCT", "CNTO", "COED", "AIDT",
    "PKID", "KSIZ", "KWDA", "APPR", "OBTE", "OBTF", "FULL", "OBTS", "STOP", "CNAM", "FULL", "SHRT", "DATA", "DNAM", "PNAM", "HCLF",
    "BCLF", "ZNAM", "GNAM", "NAM5", "NAM6", "NAM7", "NAM4", "MWGT", "NAM8", "CS2H", "CS2K", "CS2D", "CS2E", "CS2F", "CSCR", "PFRN",
    "DOFT", "SOFT", "DPLT", "CRIF", "FTST", "QNAM", "MSDK", "MSDV", "TETI", "TEND", "MRSV", "FMRI", "FMRS", "FMIN", "ATTX",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cnam_goes_before_the_name_and_after_the_template_block() {
        let defs = conv_core::defs::Defs::for_game("fo4").unwrap();
        let cnam = defs.rec(b"NPC_").unwrap().defs.iter().position(|d| d.sig == *b"CNAM").unwrap();
        assert_eq!(cnam, NPC_SUBRECORD_ORDER.iter().position(|s| *s == "CNAM").unwrap());
        assert!(npc_subrecord_order(b"FULL").unwrap() > cnam);
        assert!(npc_subrecord_order(b"STOP").unwrap() < cnam);
        assert!(is_null_effect(&[0, 0, 0, 1]) && !is_null_effect(&[1, 0, 0, 0]) && !is_null_effect(&[0; 3]));
    }
}
