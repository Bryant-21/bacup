//! The `decode` step in dump representation: the default rule's decode ([`crate::default::Decoder`], true
//! bytes) written back as the baseline dumps hold it (the source schema, no master list, no string table,
//! localized). Hand-decoded structs are rebuilt from their shape, so the dump's widened struct scalars come out
//! of the same encoder. This is the reference the decode step gate compares against the dumps. Value shapes are
//! modelled privately here and never leave the gate.

use conv_core::plugin::{Rec, Sub};

use crate::default::{Decoder, Kind};
use crate::emit::{encode_entry, to_value};
use crate::rec::TRec;
use crate::slots::Slot;
use crate::world::World;

/// The decode-step row for `rec`: the `TRec` in dump form (subs, sites, record warnings) and, per
/// output subrecord, the index of the source subrecord, its slot and its kind.
pub struct DecodeStep {
    pub trec: TRec,
    pub eid: Option<String>,
    pub origin: Vec<usize>,
    pub slots: Vec<Slot>,
    pub kinds: Vec<Kind>,
}

pub fn decode_step(world: &World, decoder: &Decoder, rec: &Rec) -> DecodeStep {
    let decoded = decoder.decode(world, rec);
    let defs = world.source_defs.rec(&rec.sig);
    let mut trec = TRec { subs: Vec::with_capacity(decoded.trec.subs.len()), sites: Vec::new(), ..decoded.trec.clone() };
    let (mut origin, mut kinds) = (Vec::new(), Vec::new());
    let mut rest = decoded.trec.sites.as_slice();
    for (j, sub) in decoded.trec.subs.iter().enumerate() {
        let n = rest.iter().take_while(|s| s.sub as usize == j).count();
        let (here, after) = rest.split_at(n);
        rest = after;
        let slot = &decoded.slots[decoded.origin[j]];
        let value = to_value(&world.source_defs, &rec.sig, sub, decoded.kinds[j], here.iter());
        let out = trec.subs.len() as u32;
        let mut sites = Vec::new();
        let Some(data) = encode_entry(defs, &sub.sig, slot, value, out, &mut sites) else { continue };
        trec.subs.push(Sub { sig: sub.sig, data });
        trec.sites.extend(sites);
        origin.push(decoded.origin[j]);
        kinds.push(decoded.kinds[j]);
    }
    DecodeStep { trec, eid: decoded.eid, origin, slots: decoded.slots, kinds }
}
