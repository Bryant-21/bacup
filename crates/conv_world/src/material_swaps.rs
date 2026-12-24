//! "Repair Placed-Child Refs" sub-pass `promote_placed_custom_material_swaps` (FO76 → FO4).
//!
//! - FO4's master validation rejects a placed `REFR.XMSP` naming a custom (CK-generated) `MSWP`, which FO76
//!   has (e.g. 479A26-479A29 → `CustomMaterialSwap003A5B63`). Each own `MSWP` a placed ref names loses
//!   the custom flag (0x10000) and gets a stable `B21_FO76_MSWP_<id>` EditorID when it has the custom
//!   one; the material pairs stay.
//! - The 14 Whitespring X-01 display refs regain their missing Enclave swap `XMSP`.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sub};
use conv_core::schema::Schema;
use conv_core::world::World;
use rustc_hash::FxHashSet;

pub const FACTORY: RuleFactory = RuleFactory { name: "promote_placed_custom_material_swaps", build };

const CUSTOM_FLAG: u32 = 0x0001_0000;
const CUSTOM_EDITOR_ID_PREFIX: &[u8] = b"CustomMaterialSwap";
const X01_DISPLAY_BASE: u32 = 0x20_F450;
const MILITARY_WING_LAYER: u32 = 0x2A_39BA;
const X01_ENCLAVE_SWAP: u32 = 0x33_870D;
const X01_DISPLAY_REFS: &[u32] = &[
    0x2A_3D0D, 0x2A_3D17, 0x2A_3D5C, 0x2A_3D5E, 0x2A_3D60, 0x2A_3D62, 0x2A_3D72, 0x2A_3D81, 0x2A_3DA4, 0x2A_3DA6, 0x2A_3DA8,
    0x2A_3DAE, 0x2A_3DB1, 0x2A_3DEC,
];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !crate::fo76_to_fo4(run) {
        return Ok(None);
    }
    Ok(Some(Box::new(Rules { schema: Schema::for_game(run.target_game)? })))
}

struct Rules {
    schema: Schema,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// The display ref with the Enclave swap, when it is exactly the expected display ref without one.
fn with_display_swap(mut rec: Rec, own: u32) -> Option<Rec> {
    let first = |rec: &Rec, sig| rec.first(sig).filter(|d| d.len() == 4).and_then(|d| u32_at(d, 0));
    if first(&rec, b"NAME") != Some(own | X01_DISPLAY_BASE) || first(&rec, b"XLYR") != Some(own | MILITARY_WING_LAYER) || rec.has(b"XMSP") {
        return None;
    }
    let at = rec.subs.iter().position(|s| s.sig == *b"DATA").unwrap_or(rec.subs.len());
    rec.subs.insert(at, Sub { sig: *b"XMSP", data: (own | X01_ENCLAVE_SWAP).to_le_bytes().to_vec() });
    Some(rec)
}

/// The swap without its custom flag, renamed when its EditorID is missing or the custom one.
fn promoted(mut rec: Rec) -> Option<Rec> {
    if rec.flags & CUSTOM_FLAG == 0 {
        return None;
    }
    rec.flags &= !CUSTOM_FLAG;
    let editor_id = rec.first(b"EDID").map(|d| d.strip_suffix(&[0]).unwrap_or(d));
    if editor_id.is_none_or(|e| e.starts_with(CUSTOM_EDITOR_ID_PREFIX)) {
        let mut name = format!("B21_FO76_MSWP_{:06X}", rec.form_id & 0x00FF_FFFF).into_bytes();
        name.push(0);
        match rec.first_mut(b"EDID") {
            Some(edid) => *edid = name,
            None => rec.subs.insert(0, Sub { sig: *b"EDID", data: name }),
        }
    }
    Some(rec)
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FACTORY.name;
        let mut report = Report::default();
        let own_index = world.target.own_index();
        let own = own_index << 24;
        let refs = world.target_form_ids(b"REFR");
        let swaps = world.target_form_ids(b"MSWP");
        let mut changed = 0;
        if swaps.contains(&(own | X01_ENCLAVE_SWAP)) {
            let repaired: Vec<Rec> = X01_DISPLAY_REFS
                .iter()
                .filter(|local| refs.contains(&(own | **local)))
                .filter_map(|local| with_display_swap(world.target_record(own | local)?, own))
                .collect();
            let mut out = Vec::with_capacity(repaired.len());
            for rec in repaired {
                let mut rec = crate::reencoded(&self.schema, rec);
                crate::reintern_lstrings(&self.schema, world, &mut rec);
                out.push(rec);
            }
            changed += out.len();
            world.commit(out);
        }

        let named: FxHashSet<u32> = refs
            .iter()
            .filter_map(|raw| u32_at(world.target_record(*raw)?.first(b"XMSP")?, 0))
            .filter(|raw| raw >> 24 == own_index && raw & 0x00FF_FFFF != 0)
            .collect();
        for raw in swaps.into_iter().filter(|raw| named.contains(raw)) {
            let Some(rec) = world.target_record(raw).and_then(promoted) else { continue };
            match world.encode_target_record(rec) {
                Ok(rec) => world.move_to_end(rec),
                Err(e) => {
                    report.fail(name, e.to_string());
                    return report;
                }
            }
            changed += 1;
        }
        report.changed(name, changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(sig: &[u8; 4], form_id: u32, flags: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id, flags, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn promotes_custom_swaps_and_renames_custom_editor_ids() {
        let edid = |s: &str| Sub { sig: *b"EDID", data: format!("{s}\0").into_bytes() };
        let out = promoted(rec(b"MSWP", 0x073A_5B64, CUSTOM_FLAG | 0x1000, vec![edid("CustomMaterialSwap003A5B63")])).unwrap();
        assert_eq!(out.flags, 0x1000);
        assert_eq!(out.first(b"EDID"), Some(&b"B21_FO76_MSWP_3A5B64\0"[..]));
        let kept = promoted(rec(b"MSWP", 0x0712_3456, CUSTOM_FLAG, vec![edid("BrickFactorySwap")])).unwrap();
        assert_eq!(kept.first(b"EDID"), Some(&b"BrickFactorySwap\0"[..]));
        assert!(promoted(kept).is_none());
    }

    #[test]
    fn display_refs_gain_the_enclave_swap_before_data() {
        let own = 0x0800_0000;
        let fid = |sig: &[u8; 4], raw: u32| Sub { sig: *sig, data: raw.to_le_bytes().to_vec() };
        let display = rec(b"REFR", own | 0x2A_3D62, 0, vec![fid(b"NAME", own | X01_DISPLAY_BASE), fid(b"XLYR", own | MILITARY_WING_LAYER), Sub { sig: *b"DATA", data: vec![0; 24] }]);
        let out = with_display_swap(display, own).unwrap();
        assert_eq!(out.subs[2], fid(b"XMSP", own | X01_ENCLAVE_SWAP));
        assert!(with_display_swap(out, own).is_none());
    }
}
