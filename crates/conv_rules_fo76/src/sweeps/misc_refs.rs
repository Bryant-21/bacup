//! Repairs or nulls a few small-bucket reference slots that the translate-time FormKey remap and the generic
//! invalid-target nuller miss, because the FormID sits inside a struct the decoder keeps as bytes.
//! - Null dangling: MGEF `DATA` Assoc. Item (offset 8), EFSH `DNAM` Ambient Sound (108), IDLE `ANAM` Parent
//!   (0; only when the decoder kept it as bytes, i.e. not the 8-byte parent/previous pair) and the COBJ
//!   `FVPA` component of each row. A FormID resolving to no record of the handle it addresses is zeroed. A
//!   cloak MGEF's Assoc. Item must be a SPEL: it is repaired to a same-id output SPEL or nulled.
//! - Repair a truncated master byte: SNDR `CTDA` Parameter #1 (offset 12) addressing master 0 at an object id
//!   that master lacks but the output has is rewritten to the output's index.
//!
//! Every decision reads the raw `(master index, object id)` against that handle's object ids (all its
//! records, overrides included).

use conv_core::error::ConversionError;
use rustc_hash::FxHashSet;

use conv_core::plugin::{Plugin, Rec};
use conv_core::world::World;

use crate::family::{Ctx, Tally, target_sigs, u32_at};

const MGEF_ASSOC_ITEM_OFFSET: usize = 8;
const MGEF_ARCHETYPE_OFFSET: usize = 64;
const MGEF_ARCHETYPE_CLOAK: u32 = 35;
const COBJ_FVPA_ROW_SIZE: usize = 8;
const NULL_SLOTS: [(&[u8; 4], &[u8; 4], usize); 3] = [(b"MGEF", b"DATA", MGEF_ASSOC_ITEM_OFFSET), (b"EFSH", b"DNAM", 108), (b"IDLE", b"ANAM", 0)];
const TOUCHED_SIGS: [&[u8; 4]; 5] = [b"COBJ", b"EFSH", b"IDLE", b"MGEF", b"SNDR"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Resolution {
    Keep,
    Null,
    RepairToOutput,
}

struct Resolver {
    output: FxHashSet<u32>,
    output_spells: FxHashSet<u32>,
    masters: Vec<FxHashSet<u32>>,
    master_spells: Vec<FxHashSet<u32>>,
    output_index: u32,
}

fn object_ids(plugin: &Plugin, sigs: &[[u8; 4]]) -> FxHashSet<u32> {
    sigs.iter().flat_map(|sig| plugin.form_ids(sig)).map(|raw| raw & 0x00FF_FFFF).filter(|id| *id != 0).collect()
}

impl Resolver {
    fn new(world: &World<'_>, sigs: &[[u8; 4]]) -> Self {
        let output = sigs.iter().flat_map(|sig| world.target_form_ids(sig)).map(|raw| raw & 0x00FF_FFFF).filter(|id| *id != 0).collect();
        let output_spells = world.target_form_ids(b"SPEL").into_iter().map(|raw| raw & 0x00FF_FFFF).collect();
        Self {
            output,
            output_spells,
            masters: world.masters.iter().map(|m| object_ids(m, sigs)).collect(),
            master_spells: world.masters.iter().map(|m| m.form_ids(b"SPEL").iter().map(|raw| raw & 0x00FF_FFFF).collect()).collect(),
            output_index: world.target.own_index(),
        }
    }

    fn exists(&self, index: u32, object_id: u32) -> bool {
        if index == self.output_index { self.output.contains(&object_id) } else { self.masters.get(index as usize).is_some_and(|s| s.contains(&object_id)) }
    }

    fn null_slot(&self, raw: u32) -> Resolution {
        if raw == 0 || self.exists(raw >> 24, raw & 0x00FF_FFFF) { Resolution::Keep } else { Resolution::Null }
    }

    fn repair_slot(&self, raw: u32) -> Resolution {
        let (index, object_id) = (raw >> 24, raw & 0x00FF_FFFF);
        if raw == 0 || self.exists(index, object_id) {
            return Resolution::Keep;
        }
        if index == 0 && !self.exists(0, object_id) && self.output.contains(&object_id) { Resolution::RepairToOutput } else { Resolution::Keep }
    }

    fn cloak_assoc_item(&self, raw: u32) -> Resolution {
        let (index, object_id) = (raw >> 24, raw & 0x00FF_FFFF);
        if raw == 0 {
            return Resolution::Keep;
        }
        if index == self.output_index {
            return if self.output_spells.contains(&object_id) { Resolution::Keep } else { Resolution::Null };
        }
        if self.master_spells.get(index as usize).is_some_and(|s| s.contains(&object_id)) {
            return Resolution::Keep;
        }
        if self.output_spells.contains(&object_id) { Resolution::RepairToOutput } else { Resolution::Null }
    }

    fn output_raw(&self, raw: u32) -> u32 {
        (self.output_index << 24) | (raw & 0x00FF_FFFF)
    }
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let defs = conv_core::defs::Defs::for_game(&ctx.target_game)?;
    let resolver = Resolver::new(world, &target_sigs(&defs));
    for sig in TOUCHED_SIGS {
        for raw in world.target_form_ids(sig) {
            let Some(mut rec) = world.target_record(raw) else { continue };
            if apply(&mut rec, &resolver) {
                tally.upserts.push(world.encode_target_record(rec)?);
                tally.changed += 1;
            }
        }
    }
    Ok(tally)
}

fn write(data: &mut [u8], offset: usize, raw: u32) {
    data[offset..offset + 4].copy_from_slice(&raw.to_le_bytes());
}

fn apply(rec: &mut Rec, resolver: &Resolver) -> bool {
    let sig = rec.sig;
    let mut changed = false;
    for sub in &mut rec.subs {
        let data = &mut sub.data;
        if sig == *b"MGEF" && sub.sig == *b"DATA" && u32_at(data, MGEF_ARCHETYPE_OFFSET) == Some(MGEF_ARCHETYPE_CLOAK)
            && let Some(raw) = u32_at(data, MGEF_ASSOC_ITEM_OFFSET)
        {
            match resolver.cloak_assoc_item(raw) {
                Resolution::Keep => {}
                Resolution::Null => {
                    write(data, MGEF_ASSOC_ITEM_OFFSET, 0);
                    changed = true;
                }
                Resolution::RepairToOutput => {
                    write(data, MGEF_ASSOC_ITEM_OFFSET, resolver.output_raw(raw));
                    changed = true;
                }
            }
        }
        let decoded_pair = sig == *b"IDLE" && sub.sig == *b"ANAM" && data.len() == 8;
        for (rec_sig, sub_sig, offset) in NULL_SLOTS {
            if sig == *rec_sig && sub.sig == *sub_sig && !decoded_pair
                && let Some(raw) = u32_at(data, offset)
                && resolver.null_slot(raw) == Resolution::Null
            {
                write(data, offset, 0);
                changed = true;
            }
        }
        if sig == *b"SNDR" && sub.sig == *b"CTDA"
            && let Some(raw) = u32_at(data, 12)
            && resolver.repair_slot(raw) == Resolution::RepairToOutput
        {
            write(data, 12, resolver.output_raw(raw));
            changed = true;
        }
        if sig == *b"COBJ" && sub.sig == *b"FVPA" && data.len() >= COBJ_FVPA_ROW_SIZE && data.len() % COBJ_FVPA_ROW_SIZE == 0 {
            for row in data.chunks_exact_mut(COBJ_FVPA_ROW_SIZE) {
                if resolver.null_slot(u32_at(row, 0).unwrap_or(0)) == Resolution::Null {
                    write(row, 0, 0);
                    changed = true;
                }
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    fn resolver() -> Resolver {
        Resolver {
            output: FxHashSet::from_iter([0x10F280, 0x500]),
            output_spells: FxHashSet::from_iter([0x10F280]),
            masters: vec![FxHashSet::from_iter([0x10F280, 0x7])],
            master_spells: vec![FxHashSet::from_iter([0x0073E4])],
            output_index: 1,
        }
    }

    fn rec(sig: &[u8; 4], subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id: 0x0100_0900, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.into_iter().map(|(s, d)| Sub { sig: *s, data: d }).collect() }
    }

    #[test]
    fn cloak_assoc_item_moves_to_the_output_spell_and_dangling_slots_are_zeroed() {
        let mut data = vec![0u8; 68];
        data[8..12].copy_from_slice(&0x0010_F280u32.to_le_bytes());
        data[64..68].copy_from_slice(&MGEF_ARCHETYPE_CLOAK.to_le_bytes());
        let mut mgef = rec(b"MGEF", vec![(b"DATA", data)]);
        assert!(apply(&mut mgef, &resolver()));
        assert_eq!(u32_at(&mgef.subs[0].data, 8), Some(0x0110_F280));

        let mut fvpa = Vec::new();
        for raw in [0x0000_0007u32, 1, 0x0000_0999, 2] {
            fvpa.extend(raw.to_le_bytes());
        }
        let mut cobj = rec(b"COBJ", vec![(b"FVPA", fvpa)]);
        assert!(apply(&mut cobj, &resolver()));
        assert_eq!((u32_at(&cobj.subs[0].data, 0), u32_at(&cobj.subs[0].data, 8)), (Some(7), Some(0)));

        let mut idle = rec(b"IDLE", vec![(b"ANAM", 0x0000_0999u32.to_le_bytes().repeat(2))]);
        assert!(!apply(&mut idle, &resolver()));

        let mut ctda = vec![0u8; 32];
        ctda[12..16].copy_from_slice(&0x0000_0500u32.to_le_bytes());
        let mut sndr = rec(b"SNDR", vec![(b"CTDA", ctda)]);
        assert!(apply(&mut sndr, &resolver()));
        assert_eq!(u32_at(&sndr.subs[0].data, 12), Some(0x0100_0500));
    }
}
