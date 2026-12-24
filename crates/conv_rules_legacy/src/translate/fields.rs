//! A record's subrecords as an editable list (the FO76 lanes' `conv_rules_fo76::translate::fields`, copied: the crates do
//! not depend on each other). [`take`] moves a [`Cand`]'s subrecords, kinds and sites into [`Entry`]s; [`put`] moves them
//! back. [`Entry::v`] reads a subrecord by the decoder's [`Kind`]: `Bytes`/`Relaid` are raw bytes, `Hand`/`Fitted` are
//! structs.

use conv_core::plugin::{Sig, Sub};
use conv_translate::default::{zstring, Kind};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, LStr, Site, SiteKind};

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub sig: Sig,
    pub data: Vec<u8>,
    pub kind: Kind,
    pub sites: Vec<(u32, SiteKind)>,
}

/// How a subrecord reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum V<'a> {
    Bytes(&'a [u8]),
    Uint(u64),
    Int(i64),
    Float(f32),
    Fk(FormKey),
    Str(&'a [u8]),
    None,
    Struct,
    Other,
}

impl Entry {
    pub fn bytes(sig: &Sig, data: &[u8]) -> Self {
        Entry { sig: *sig, data: data.to_vec(), kind: Kind::Bytes, sites: Vec::new() }
    }

    /// A `Uint` (written 4 bytes wide; the encoders re-width scalars per definition).
    pub fn uint(sig: &Sig, value: u32) -> Self {
        Entry { sig: *sig, data: value.to_le_bytes().to_vec(), kind: Kind::Uint(4), sites: Vec::new() }
    }

    pub fn fk(sig: &Sig, key: FormKey) -> Self {
        Entry { sig: *sig, data: key.local.to_le_bytes().to_vec(), kind: Kind::FormId, sites: vec![(0, SiteKind::FormRef(key))] }
    }

    pub fn str(sig: &Sig, text: &str) -> Self {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        Entry { sig: *sig, data, kind: Kind::Str, sites: Vec::new() }
    }

    /// A rule-built struct already at the FO4 layout; `refs` are (offset, FormKey) sites.
    pub fn fitted(sig: &Sig, data: Vec<u8>, refs: &[(u32, FormKey)]) -> Self {
        Entry { sig: *sig, data, kind: Kind::Fitted, sites: refs.iter().map(|&(off, key)| (off, SiteKind::FormRef(key))).collect() }
    }

    pub fn is(&self, sig: &[u8; 4]) -> bool {
        self.sig == *sig
    }

    pub fn v(&self) -> V<'_> {
        let le = |d: &[u8]| d.iter().rev().fold(0u64, |acc, &x| acc << 8 | u64::from(x));
        match self.kind {
            Kind::Bytes | Kind::Relaid => V::Bytes(&self.data),
            Kind::Uint(_) => V::Uint(le(&self.data)),
            Kind::Int(w) => {
                let shift = 64 - 8 * u32::from(w);
                V::Int(((le(&self.data) << shift) as i64) >> shift)
            }
            Kind::Float => V::Float(f32::from_le_bytes(self.data[..4].try_into().unwrap())),
            Kind::Str => V::Str(self.data.split(|&b| b == 0).next().unwrap_or(&[])),
            Kind::FormId => match self.sites.iter().find(|(off, _)| *off == 0) {
                Some((_, SiteKind::FormRef(key))) => V::Fk(*key),
                _ => V::None,
            },
            Kind::None => V::None,
            Kind::Hand(_) | Kind::Fitted => V::Struct,
            _ => V::Other,
        }
    }

    pub fn raw(&self) -> Option<&[u8]> {
        self.kind.is_bytes().then_some(self.data.as_slice())
    }

    /// A zstring, or an lstring's resolved text.
    pub fn text(&self) -> Option<String> {
        match self.kind {
            Kind::Str => Some(zstring(&self.data)),
            Kind::LStr => self.sites.iter().find_map(|(off, s)| match s {
                SiteKind::LStr(LStr::Text(t)) if *off == 0 => Some(t.clone()),
                _ => None,
            }),
            _ => None,
        }
    }

    /// Replaces a `String` value: an lstring keeps its kind with new text, anything else becomes a zstring.
    pub fn set_text(&mut self, value: &str) {
        if self.kind == Kind::LStr {
            for (_, s) in &mut self.sites {
                if let SiteKind::LStr(LStr::Text(t)) = s {
                    *t = value.to_string();
                }
            }
        } else {
            *self = Entry::str(&self.sig, value);
        }
    }

    pub fn int(&self) -> Option<i64> {
        match self.v() {
            V::Uint(v) => i64::try_from(v).ok(),
            V::Int(v) => Some(v),
            _ => None,
        }
    }

    pub fn fk_key(&self) -> Option<FormKey> {
        match self.v() {
            V::Fk(k) => Some(k),
            _ => None,
        }
    }
}

pub fn take(c: &mut Cand) -> Vec<Entry> {
    let mut entries: Vec<Entry> = std::mem::take(&mut c.rec.subs)
        .into_iter()
        .zip(std::mem::take(&mut c.kinds))
        .map(|(s, kind)| Entry { sig: s.sig, data: s.data, kind, sites: Vec::new() })
        .collect();
    for site in std::mem::take(&mut c.rec.sites) {
        entries[site.sub as usize].sites.push((site.off, site.kind));
    }
    entries
}

pub fn put(c: &mut Cand, entries: Vec<Entry>) {
    for (j, e) in entries.into_iter().enumerate() {
        let mut sites: Vec<(u32, SiteKind)> = e.sites;
        sites.sort_by_key(|(off, _)| *off);
        c.rec.sites.extend(sites.into_iter().map(|(off, kind)| Site { sub: j as u32, off, kind }));
        c.rec.subs.push(Sub { sig: e.sig, data: e.data });
        c.kinds.push(e.kind);
    }
}

pub fn edit<T>(c: &mut Cand, f: impl FnOnce(&mut Vec<Entry>) -> T) -> T {
    let mut entries = take(c);
    let out = f(&mut entries);
    put(c, entries);
    out
}

pub fn view(c: &Cand) -> Vec<Entry> {
    let mut copy = Cand::new(c.source, c.rec.clone(), c.kinds.clone());
    take(&mut copy)
}
