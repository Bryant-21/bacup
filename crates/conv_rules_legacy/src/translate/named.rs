//! Structs built by field name, laid out on the FO4 definition (`conv_translate::default::value::fit_named`): `Kind::Fitted`,
//! FormKeys as sites.

use std::borrow::Cow;

use conv_translate::default::hand::{Field, Leaf};
use conv_translate::default::value::{fit_named, Value};
use conv_translate::default::Kind;
use conv_translate::site::{FormKey, Site, SiteKind};
use conv_translate::world::World;

use super::fields::Entry;

#[derive(Clone, Debug, PartialEq)]
pub enum N {
    Uint(u64),
    Int(i64),
    Float(f32),
    Bytes(Vec<u8>),
    Fk(FormKey),
}

pub const NULL: N = N::Uint(0);

pub fn u32v(v: u32) -> N {
    N::Uint(u64::from(v))
}

pub fn byte(v: u8) -> N {
    N::Bytes(vec![v])
}

pub fn u16v(v: u16) -> N {
    N::Bytes(v.to_le_bytes().to_vec())
}

fn leaf(n: &N) -> (Vec<u8>, Leaf) {
    match n {
        N::Uint(v) => (v.to_le_bytes().to_vec(), Leaf::Uint),
        N::Int(v) => ((*v as i32).to_le_bytes().to_vec(), Leaf::Int),
        N::Float(x) => (x.to_le_bytes().to_vec(), Leaf::Float),
        N::Bytes(b) => (b.clone(), Leaf::Raw),
        N::Fk(k) => ((k.local & 0x00FF_FFFF).to_le_bytes().to_vec(), Leaf::Ref),
    }
}

/// `row` laid out at the target definition of `rec`.`sub` (the source definition of the same 4CC steers raw leaves).
pub fn fit(world: &World, rec: &[u8; 4], sub: &[u8; 4], row: &[(&str, N)]) -> Entry {
    let def = |defs: &conv_translate::plan::Defs| defs.rec(rec).and_then(|r| r.all(sub).next().map(|(_, d)| d.clone()));
    let tgt = def(&world.target_defs).expect("the FO4 schema defines the subrecord a rule lays out");
    let src = def(&world.source_defs);
    let mut off = 0;
    let mut fields = Vec::with_capacity(row.len());
    let mut v = Value { kind: Kind::Fitted, data: Vec::new(), sites: Vec::new() };
    for (name, n) in row {
        let (bytes, l) = leaf(n);
        if let N::Fk(k) = n {
            v.sites.push(Site { sub: 0, off: off as u32, kind: SiteKind::FormRef(*k) });
        }
        fields.push(Field { name: Cow::Owned((*name).to_string()), off, width: bytes.len(), leaf: l });
        off += bytes.len();
        v.data.extend(bytes);
    }
    let out = fit_named(&fields, &v, src.as_ref(), &tgt);
    Entry { sig: *sub, data: out.data, kind: Kind::Fitted, sites: out.sites.into_iter().map(|s| (s.off, s.kind)).collect() }
}
