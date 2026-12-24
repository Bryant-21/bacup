//! A record's subrecords as an editable list. [`take`] moves a [`Cand`]'s subrecords, kinds and sites into
//! [`Entry`]s; [`put`] moves them back.

use conv_core::plugin::{Sig, Sub};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, Site, SiteKind};
use conv_translate::world::World;

pub const FO76_MASTER: &str = "SeventySix.esm";
pub const FO4_MASTER: &str = "Fallout4.esm";

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub sig: Sig,
    pub data: Vec<u8>,
    pub kind: Kind,
    pub sites: Vec<(u32, SiteKind)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum V<'a> {
    Bytes(&'a [u8]),
    Uint(u64),
    Int(i64),
    Float(f32),
    Fk(FormKey),
    Str(&'a [u8]),
    None,
    Other,
}

impl Entry {
    pub fn bytes(sig: &Sig, data: &[u8]) -> Self {
        Entry { sig: *sig, data: data.to_vec(), kind: Kind::Bytes, sites: Vec::new() }
    }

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

    pub fn none(sig: &Sig) -> Self {
        Entry { sig: *sig, data: Vec::new(), kind: Kind::None, sites: Vec::new() }
    }

    pub fn is(&self, sig: &[u8; 4]) -> bool {
        self.sig == *sig
    }

    pub fn v(&self) -> V<'_> {
        let le = |d: &[u8]| d.iter().rev().fold(0u64, |acc, &x| acc << 8 | u64::from(x));
        match self.kind {
            Kind::Bytes | Kind::Relaid | Kind::Fitted => V::Bytes(&self.data),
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
            _ => V::Other,
        }
    }

    pub fn u32(&self) -> Option<u32> {
        match self.v() {
            V::Uint(v) => u32::try_from(v).ok(),
            V::Int(v) => u32::try_from(v).ok(),
            V::Float(v) if v.is_finite() => {
                let r = v.round();
                (0.0..=u32::MAX as f32).contains(&r).then_some(r as u32)
            }
            V::Bytes(b) if b.len() >= 4 => Some(u32::from_le_bytes(b[..4].try_into().unwrap())),
            _ => None,
        }
    }

    pub fn u16(&self) -> Option<u16> {
        match self.v() {
            V::Uint(v) => u16::try_from(v).ok(),
            V::Int(v) => u16::try_from(v).ok(),
            V::Float(v) if v.is_finite() => {
                let r = v.round();
                (0.0..=u16::MAX as f32).contains(&r).then_some(r as u16)
            }
            V::Bytes(b) if b.len() >= 2 => Some(u16::from_le_bytes([b[0], b[1]])),
            _ => None,
        }
    }

    pub fn fk_key(&self) -> Option<FormKey> {
        match self.v() {
            V::Fk(k) => Some(k),
            _ => None,
        }
    }

    pub fn raw(&self) -> Option<&[u8]> {
        match self.v() {
            V::Bytes(b) => Some(b),
            _ => None,
        }
    }

    pub fn raw_mut(&mut self) -> Option<&mut Vec<u8>> {
        self.kind.is_bytes().then_some(&mut self.data)
    }

    fn put_uint(&mut self, value: u64) {
        let width = match self.kind {
            Kind::Uint(w) | Kind::Int(w) if !self.data.is_empty() => w as usize,
            _ => 4,
        };
        if !matches!(self.kind, Kind::Uint(_) | Kind::Int(_)) || self.data.is_empty() {
            self.kind = Kind::Uint(4);
        }
        self.data = value.to_le_bytes()[..width].to_vec();
        self.sites.clear();
    }

    pub fn set_u32_bits(&mut self, mask: u32) {
        match self.v() {
            V::Uint(n) => self.put_uint(n | u64::from(mask)),
            V::Int(n) => self.put_uint(u64::from((n as u32) | mask)),
            V::Bytes(b) if b.len() >= 4 => {
                let raw = u32::from_le_bytes(b[..4].try_into().unwrap()) | mask;
                self.data[..4].copy_from_slice(&raw.to_le_bytes());
            }
            V::Bytes(_) => self.data = mask.to_le_bytes().to_vec(),
            _ => *self = Entry::uint(&self.sig, mask),
        }
    }

    pub fn set_u32_count(&mut self, count: u32) {
        match self.v() {
            V::Uint(_) | V::Int(_) => self.put_uint(u64::from(count)),
            V::Bytes(b) if b.len() >= 4 => self.data[..4].copy_from_slice(&count.to_le_bytes()),
            V::Bytes(_) => self.data = count.to_le_bytes().to_vec(),
            _ => *self = Entry::uint(&self.sig, count),
        }
    }

    pub fn write_u32(&mut self, value: u32) {
        match self.v() {
            V::Uint(_) | V::Int(_) => self.put_uint(u64::from(value)),
            V::Bytes(b) if b.len() >= 4 => self.data[..4].copy_from_slice(&value.to_le_bytes()),
            _ => *self = Entry::uint(&self.sig, value),
        }
    }

    pub fn zstr_is(&self, expected: &str) -> bool {
        match self.v() {
            V::Str(s) => s == expected.as_bytes(),
            V::Bytes(b) => b == expected.as_bytes() || b.strip_suffix(&[0]).is_some_and(|v| v == expected.as_bytes()),
            _ => false,
        }
    }

    pub fn zstr_is_ci(&self, expected: &str) -> bool {
        match self.v() {
            V::Str(s) => s.eq_ignore_ascii_case(expected.as_bytes()),
            V::Bytes(b) => b.strip_suffix(&[0]).unwrap_or(b).eq_ignore_ascii_case(expected.as_bytes()),
            _ => false,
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

/// Binds the FormIDs at `links`' offsets of a placed ref's `struct:` subrecord as mapper sites.
pub fn bind_struct_links(world: &World, e: &mut Entry, links: &[(&[u8; 4], &[usize])]) {
    let Some((_, offsets)) = links.iter().find(|(sig, _)| e.is(sig)) else { return };
    if !e.kind.is_bytes() {
        return;
    }
    e.kind = Kind::Fitted;
    e.sites.clear();
    let len = e.data.len();
    for &off in offsets.iter().filter(|&&off| len >= off + 4) {
        let raw = u32::from_le_bytes(e.data[off..off + 4].try_into().unwrap());
        match (raw != 0).then(|| world.source_key(raw)).flatten() {
            Some(k) => {
                e.data[off..off + 4].copy_from_slice(&k.local.to_le_bytes());
                e.sites.push((off as u32, SiteKind::FormRef(k)));
            }
            None => e.data[off..off + 4].fill(0),
        }
    }
}

pub fn edit<T>(c: &mut Cand, f: impl FnOnce(&mut Vec<Entry>) -> T) -> T {
    let mut entries = take(c);
    let out = f(&mut entries);
    put(c, entries);
    out
}

pub fn plugin_is(world: &World, key: FormKey, name: &str) -> bool {
    world.names.name(key.plugin).eq_ignore_ascii_case(name)
}

pub fn from_fo76(world: &World, c: &Cand) -> bool {
    plugin_is(world, c.rec.key, FO76_MASTER)
}

pub fn key(world: &World, plugin: &str, local: u32) -> FormKey {
    FormKey { plugin: world.names.get(plugin).unwrap_or_else(|| panic!("{plugin} is not interned")), local }
}

pub fn eid_lower(c: &Cand) -> Option<String> {
    let d = c.rec.first(b"EDID")?;
    let text = d.split(|&b| b == 0).next().unwrap_or(&[]);
    Some(String::from_utf8_lossy(text).to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_round_trip_and_read_like_field_values() {
        let key = FormKey { plugin: 1, local: 0x14 };
        let mut e = vec![Entry::uint(b"ALST", 7), Entry::fk(b"ALFR", key), Entry::str(b"ALID", "Player"), Entry::bytes(b"FNAM", &[1, 0])];
        assert_eq!(e[0].u32(), Some(7));
        assert_eq!(e[1].u32(), None);
        assert_eq!(e[1].fk_key(), Some(key));
        assert!(e[2].zstr_is("Player") && !e[2].zstr_is("player") && e[2].zstr_is_ci("player"));
        assert_eq!(e[3].u32(), None);
        e[3].set_u32_bits(2);
        assert_eq!(e[3].data, [2, 0, 0, 0]);
        e[0].set_u32_bits(0x200);
        assert_eq!(e[0].u32(), Some(0x207));
        let mut i16 = Entry { sig: *b"X   ", data: vec![0xFE, 0xFF], kind: Kind::Int(2), sites: vec![] };
        assert_eq!(i16.v(), V::Int(-2));
        i16.set_u32_count(3);
        assert_eq!(i16.data, [3, 0]);
    }
}
