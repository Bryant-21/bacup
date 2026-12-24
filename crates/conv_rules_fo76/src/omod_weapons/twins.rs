//! Shared by the two playable-twin remaps.
//!
//! Struct entries (`LVLO`, `CNTO`, `COED`) hold FormIDs at fixed offsets and are matched against every
//! remapped id. `OTFT.INAM` is a FormID array whose entries are compared as FormKeys of the record's own
//! plugin, so only remap sources from that plugin apply there.

use rustc_hash::FxHashMap;

use conv_core::plugin::{Rec, Sig};
use conv_core::world::{FormKey, World};

use super::encode_target;

const STRUCT_FORM_IDS: &[(Sig, Sig, usize, &[usize])] = &[
    (*b"LVLI", *b"LVLO", 12, &[4]),
    (*b"LVLI", *b"COED", 12, &[0]),
    (*b"NPC_", *b"CNTO", 8, &[0]),
    (*b"NPC_", *b"COED", 12, &[0]),
];

fn struct_layout(record: Sig, sub: Sig) -> Option<(usize, &'static [usize])> {
    STRUCT_FORM_IDS.iter().find(|(r, s, _, _)| *r == record && *s == sub).map(|(_, _, row, offsets)| (*row, *offsets))
}

pub fn encoded(world: &World<'_>, remap: &FxHashMap<FormKey, FormKey>) -> FxHashMap<u32, u32> {
    remap.iter().filter_map(|(source, twin)| Some((encode_target(world, *source)?, encode_target(world, *twin)?))).collect()
}

pub fn struct_form_ids(record: &Rec, sub: Sig) -> Vec<u32> {
    let Some((row, offsets)) = struct_layout(record.sig, sub) else { return Vec::new() };
    let mut out = Vec::new();
    for s in record.subs.iter().filter(|s| s.sig == sub && s.data.len() % row == 0) {
        for chunk in s.data.chunks_exact(row) {
            out.extend(offsets.iter().map(|at| u32::from_le_bytes(chunk[*at..*at + 4].try_into().unwrap())));
        }
    }
    out
}

pub fn repoint(
    world: &World<'_>,
    record: &mut Rec,
    remap: &FxHashMap<FormKey, FormKey>,
    encoded_remap: &FxHashMap<u32, u32>,
) -> bool {
    if encoded_remap.is_empty() {
        return false;
    }
    let plugin = world.target_key(record.form_id).plugin;
    let own_remap: FxHashMap<u32, u32> = remap
        .iter()
        .filter(|(source, _)| source.plugin == plugin)
        .filter_map(|(source, twin)| Some((encode_target(world, *source)?, encode_target(world, *twin)?)))
        .collect();
    let record_sig = record.sig;
    let mut touched = false;
    for conv_core::plugin::Sub { sig: sub, data: bytes } in record.subs.iter_mut() {
        let (row, offsets, map) = match struct_layout(record_sig, *sub) {
            Some((row, offsets)) => (row, offsets, encoded_remap),
            None if record_sig == *b"OTFT" && sub == b"INAM" => (4, &[0usize][..], &own_remap),
            None => continue,
        };
        if bytes.len() % row != 0 {
            continue;
        }
        for chunk in bytes.chunks_exact_mut(row) {
            for at in offsets {
                let slot = &mut chunk[*at..*at + 4];
                if let Some(twin) = map.get(&u32::from_le_bytes((&*slot).try_into().unwrap())) {
                    slot.copy_from_slice(&twin.to_le_bytes());
                    touched = true;
                }
            }
        }
    }
    touched
}
