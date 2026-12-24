//! Ownership payloads of copied placed records in FO4's layout, on raw records:
//! - `XOWN` on CELL/REFR/ACHR/PGRE/PHZD: an empty one is dropped, an owner-only one (4 bytes) gains the
//!   No-Crime byte;
//! - a 16-byte FO76 REFR `XPRM` gains FO4's four 1.0 floats before its last word;
//! - a REFR of an FO76 vending-machine activator (`FO76_VENDOR_ACTIVATORS`) loses its `XOWN`: FO4 barter is
//!   actor-only, so the faction owner only makes using it a crime.

use conv_core::plugin::{Rec, Sig};
use conv_core::world::World;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::family::{Tally, u32_at};

const OWNED: [Sig; 5] = [*b"CELL", *b"REFR", *b"ACHR", *b"PGRE", *b"PHZD"];
const FO76_VENDOR_ACTIVATORS: &[u32] = &[0x002A_268E];

pub fn normalize(rec: &mut Rec, own_prefix: u32) -> bool {
    if !OWNED.contains(&rec.sig) {
        return false;
    }
    let before = rec.subs.len();
    rec.subs.retain(|s| s.sig != *b"XOWN" || !s.data.is_empty());
    let mut changed = before != rec.subs.len();
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"XOWN" && s.data.len() == 4) {
        sub.data.push(0);
        changed = true;
    }
    if rec.sig != *b"REFR" {
        return changed;
    }
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"XPRM" && s.data.len() == 16) {
        let tail = sub.data.split_off(12);
        sub.data.extend((0..4).flat_map(|_| 1.0f32.to_le_bytes()));
        sub.data.extend(tail);
        changed = true;
    }
    let vendor = rec.subs.iter().any(|s| {
        s.sig == *b"NAME" && u32_at(&s.data, 0).is_some_and(|base| base & 0xFF00_0000 == own_prefix && FO76_VENDOR_ACTIVATORS.contains(&(base & 0x00FF_FFFF)))
    });
    if vendor {
        let before = rec.subs.len();
        rec.subs.retain(|s| s.sig != *b"XOWN");
        changed |= before != rec.subs.len();
    }
    changed
}

pub fn normalize_all(world: &World<'_>, tally: &mut Tally) {
    let own_prefix = world.target.own_index() << 24;
    let pending: FxHashMap<u32, usize> = tally.upserts.iter().enumerate().map(|(i, r)| (r.form_id, i)).collect();
    let ids: Vec<u32> = OWNED.iter().flat_map(|sig| world.target_form_ids(sig)).collect();
    let changed: Vec<Rec> = ids
        .par_iter()
        .filter_map(|raw| {
            let mut rec = pending.get(raw).map(|i| tally.upserts[*i].clone()).or_else(|| world.target_record(*raw))?;
            normalize(&mut rec, own_prefix).then_some(rec)
        })
        .collect();
    tally.changed += changed.len() as u32;
    for rec in changed {
        match pending.get(&rec.form_id) {
            Some(i) => tally.upserts[*i] = rec,
            None => tally.upserts.push(rec),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    #[test]
    fn xown_xprm_and_vendor_ownership() {
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let mut rec = Rec {
            sig: *b"REFR",
            form_id: 0x0900_0800,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![sub(b"NAME", 0x0900_0001u32.to_le_bytes().to_vec()), sub(b"XOWN", vec![]), sub(b"XOWN", vec![1, 2, 3, 4]), sub(b"XPRM", (0..16).collect())],
        };
        assert!(normalize(&mut rec, 0x0900_0000));
        assert_eq!(rec.subs[1].data, vec![1, 2, 3, 4, 0]);
        assert_eq!(rec.subs[2].data.len(), 32);
        assert_eq!(&rec.subs[2].data[28..], &[12, 13, 14, 15]);
        assert!(!normalize(&mut rec, 0x0900_0000));
        rec.subs[0].data = (0x0900_0000u32 | 0x2A_268E).to_le_bytes().to_vec();
        assert!(normalize(&mut rec, 0x0900_0000));
        assert!(!rec.has(b"XOWN"));
    }
}
