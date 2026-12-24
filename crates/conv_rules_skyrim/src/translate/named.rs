//! Named structs on raw records. A rule lays a named struct out itself ([`fit`]) at the FO4 definition by field
//! name, so the value is `Kind::Fitted` from the start. [`view`] reads a decoded Skyrim hand struct (SPEL `SPIT`,
//! MGEF `DATA`) as named fields.

use std::borrow::Cow;

use conv_core::plugin::Sig;
use conv_rules_fo76::translate::fields::{Entry, V};
use conv_translate::default::hand::{self, Field, Leaf, Shape};
use conv_translate::default::value::{self, Value};
use conv_translate::default::Kind;
use conv_translate::site::{FormKey, Site, SiteKind};
use conv_translate::world::World;

#[derive(Clone, Debug, PartialEq)]
pub enum Nv {
    U(u64),
    I(i64),
    F(f32),
    K(FormKey),
    B(Vec<u8>),
    /// A null FormID: written as a FormID 0 at a FormID field.
    Null,
}

impl Nv {
    pub fn semantic(&self) -> Option<String> {
        match self {
            Nv::U(v) => Some(v.to_string()),
            Nv::I(v) => Some(v.to_string()),
            _ => None,
        }
    }

    pub fn u32(&self) -> Option<u32> {
        match self {
            Nv::U(v) => u32::try_from(*v).ok(),
            Nv::I(v) => u32::try_from(*v).ok(),
            _ => None,
        }
    }

    pub fn key(&self) -> Option<FormKey> {
        match self {
            Nv::K(k) => Some(*k),
            _ => None,
        }
    }

    pub fn of(e: &Entry) -> Nv {
        match e.v() {
            V::Uint(v) => Nv::U(v),
            V::Int(v) => Nv::I(v),
            V::Float(v) => Nv::F(v),
            V::Fk(k) => Nv::K(k),
            V::None => Nv::Null,
            _ => Nv::B(e.data.clone()),
        }
    }
}

pub type Named = Vec<(String, Nv)>;

pub fn canonical(name: &str) -> String {
    name.chars().filter(char::is_ascii_alphanumeric).flat_map(|c| c.to_lowercase()).collect()
}

pub fn get<'a>(fields: &'a [(String, Nv)], name: &str) -> Option<&'a Nv> {
    let want = canonical(name);
    fields.iter().find(|(n, _)| canonical(n) == want).map(|(_, v)| v)
}

pub fn replace(fields: &mut [(String, Nv)], name: &str, value: Nv) {
    let want = canonical(name);
    if let Some((_, v)) = fields.iter_mut().find(|(n, _)| canonical(n) == want) {
        *v = value;
    }
}

pub fn view(world: &World, rec: &Sig, e: &Entry) -> Option<Named> {
    let Kind::Hand(h) = e.kind else { return None };
    let Shape::Struct(fields) = hand::shape(&world.source_defs, rec, &e.sig, h, &e.data)? else { return None };
    Some(
        fields
            .iter()
            .map(|f| {
                let d = &e.data[f.off..f.off + f.width];
                let u = || d.iter().rev().fold(0u64, |acc, &b| acc << 8 | u64::from(b));
                let v = match f.leaf {
                    Leaf::Uint => Nv::U(u()),
                    Leaf::Int => Nv::I(i64::from(i32::from_le_bytes(d.try_into().unwrap()))),
                    Leaf::Float => Nv::F(f32::from_le_bytes(d.try_into().unwrap())),
                    Leaf::Ref => e.sites.iter().find(|(off, _)| *off as usize == f.off).and_then(|(_, s)| match s {
                        SiteKind::FormRef(k) => Some(Nv::K(*k)),
                        _ => None,
                    }).unwrap_or(Nv::U(0)),
                    Leaf::Raw | Leaf::Zero => Nv::B(d.to_vec()),
                };
                (f.name.to_string(), v)
            })
            .collect(),
    )
}

/// `fields` laid out at the target definition of `rec`/`sub` (source definition of `src_rec`/`sub` for raw target
/// fields); a `Fitted` entry.
pub fn fit(world: &World, src_rec: &Sig, rec: &Sig, sub: &Sig, fields: &[(&str, Nv)]) -> Entry {
    let mut data = Vec::new();
    let mut sites = Vec::new();
    let mut shape = Vec::with_capacity(fields.len());
    for (name, v) in fields {
        let off = data.len();
        let (width, leaf) = match v {
            Nv::U(n) => {
                data.extend_from_slice(&n.to_le_bytes());
                (8, Leaf::Uint)
            }
            Nv::I(n) => {
                data.extend_from_slice(&(*n as i32).to_le_bytes());
                (4, Leaf::Int)
            }
            Nv::F(x) => {
                data.extend_from_slice(&x.to_le_bytes());
                (4, Leaf::Float)
            }
            Nv::K(k) => {
                data.extend_from_slice(&(k.local & 0x00FF_FFFF).to_le_bytes());
                sites.push(Site { sub: 0, off: off as u32, kind: SiteKind::FormRef(*k) });
                (4, Leaf::Ref)
            }
            Nv::B(b) => {
                data.extend_from_slice(b);
                (b.len(), Leaf::Raw)
            }
            Nv::Null => {
                data.extend_from_slice(&[0; 4]);
                (4, Leaf::Ref)
            }
        };
        shape.push(Field { name: Cow::Owned((*name).to_string()), off, width, leaf });
    }
    let v = Value { kind: Kind::Fitted, data, sites };
    let tgt = world.target_defs.rec(rec).and_then(|r| r.first(sub).map(|i| r.def(i)));
    let src = world.source_defs.rec(src_rec).and_then(|r| r.first(sub).map(|i| r.def(i)));
    let Some(tgt) = tgt else {
        // No target definition: the walk drops the subrecord; keep the bytes as built.
        return Entry { sig: *sub, data: v.data, kind: Kind::Fitted, sites: v.sites.into_iter().map(|s| (s.off, s.kind)).collect() };
    };
    let out = value::fit_named(&shape, &v, src, tgt);
    Entry { sig: *sub, data: out.data, kind: Kind::Fitted, sites: out.sites.into_iter().map(|s| (s.off, s.kind)).collect() }
}
