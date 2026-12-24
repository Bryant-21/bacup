//! `TRec`: a record mid-translate as raw subrecords plus late-bound sites. Everything that is not a site
//! round-trips as bytes. Edit subrecords through the methods here so the sites stay aligned with their
//! subrecords.

use conv_core::plugin::{Sig, Sub};

use crate::site::{FormKey, LStr, Site, SiteKind};
use crate::world::Warning;

#[derive(Clone, Debug, PartialEq)]
pub struct TRec {
    pub sig: Sig,
    /// The record's own FormKey: the source key until pass A allocates, then the target key.
    pub key: FormKey,
    /// All 32 header flag bits, the stored compression bit included (`subs` are inflated).
    pub flags: u32,
    pub version_control: u32,
    pub form_version: u16,
    pub version2: u16,
    pub subs: Vec<Sub>,
    /// Sorted by (sub, off).
    pub sites: Vec<Site>,
    /// The record's own warning list, in the order added.
    pub warnings: Vec<Warning>,
}

impl TRec {
    pub fn first(&self, sig: &Sig) -> Option<&[u8]> {
        self.subs.iter().find(|s| s.sig == *sig).map(|s| s.data.as_slice())
    }

    pub fn position(&self, sig: &Sig) -> Option<usize> {
        self.subs.iter().position(|s| s.sig == *sig)
    }

    pub fn sites_in(&self, sub: usize) -> impl Iterator<Item = &Site> {
        self.sites.iter().filter(move |s| s.sub as usize == sub)
    }

    /// The mapper walk (pass A): rewrites every FormRef and its placeholder bytes.
    pub fn map_form_refs(&mut self, mut map: impl FnMut(FormKey) -> FormKey) {
        for site in &mut self.sites {
            if let SiteKind::FormRef(key) = &mut site.kind {
                *key = map(*key);
                let off = site.off as usize;
                self.subs[site.sub as usize].data[off..off + 4].copy_from_slice(&site.placeholder());
            }
        }
    }

    /// Writes `key`'s placeholder at `sub`/`off` and records the site (replacing one already there).
    pub fn set_form_ref(&mut self, sub: usize, off: usize, key: FormKey) {
        self.put_site(Site { sub: sub as u32, off: off as u32, kind: SiteKind::FormRef(key) });
    }

    /// A 4-byte lstring subrecord: placeholder bytes and the site.
    pub fn set_lstr(&mut self, sub: usize, value: LStr) {
        self.subs[sub].data = vec![0; 4];
        self.sites.retain(|s| s.sub as usize != sub);
        self.put_site(Site { sub: sub as u32, off: 0, kind: SiteKind::LStr(value) });
    }

    fn put_site(&mut self, site: Site) {
        let (sub, off) = (site.sub as usize, site.off as usize);
        let data = &mut self.subs[sub].data;
        if data.len() < off + 4 {
            data.resize(off + 4, 0);
        }
        data[off..off + 4].copy_from_slice(&site.placeholder());
        let key = (site.sub, site.off);
        match self.sites.binary_search_by_key(&key, |s| (s.sub, s.off)) {
            Ok(at) => self.sites[at] = site,
            Err(at) => self.sites.insert(at, site),
        }
    }

    /// Replaces a subrecord's bytes; its sites go (the caller re-adds any it keeps).
    pub fn replace_data(&mut self, sub: usize, data: Vec<u8>) {
        self.subs[sub].data = data;
        self.sites.retain(|s| s.sub as usize != sub);
    }

    pub fn insert_sub(&mut self, at: usize, sub: Sub) {
        self.subs.insert(at, sub);
        for site in &mut self.sites {
            if site.sub as usize >= at {
                site.sub += 1;
            }
        }
    }

    pub fn push_sub(&mut self, sub: Sub) -> usize {
        self.subs.push(sub);
        self.subs.len() - 1
    }

    pub fn remove_sub(&mut self, at: usize) -> Sub {
        self.sites.retain(|s| s.sub as usize != at);
        for site in &mut self.sites {
            if site.sub as usize > at {
                site.sub -= 1;
            }
        }
        self.subs.remove(at)
    }

    /// Keeps the subrecords `keep` accepts, with their sites.
    pub fn retain_subs(&mut self, mut keep: impl FnMut(&Sub) -> bool) {
        let mut at = 0;
        while at < self.subs.len() {
            if keep(&self.subs[at]) {
                at += 1;
            } else {
                self.remove_sub(at);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec() -> TRec {
        let sub = |sig: &Sig, data: &[u8]| Sub { sig: *sig, data: data.to_vec() };
        TRec {
            sig: *b"WEAP",
            key: FormKey { plugin: 0, local: 1 },
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![sub(b"EDID", b"x\0"), sub(b"KWDA", &[0xFF; 8]), sub(b"FULL", &[9, 0, 0, 0])],
            sites: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn sites_follow_subrecord_edits() {
        let mut r = rec();
        let kw = FormKey { plugin: 1, local: 0x0A_BCDE };
        r.set_form_ref(1, 4, kw);
        r.set_form_ref(1, 0, kw);
        r.set_lstr(2, LStr::Text("Knife".into()));
        assert_eq!(r.subs[1].data, [0xDE, 0xBC, 0x0A, 0, 0xDE, 0xBC, 0x0A, 0]);
        assert_eq!(r.sites.iter().map(|s| (s.sub, s.off)).collect::<Vec<_>>(), [(1, 0), (1, 4), (2, 0)]);
        r.insert_sub(0, Sub { sig: *b"VMAD", data: vec![] });
        assert_eq!(r.sites_in(2).count(), 2);
        r.remove_sub(2);
        assert_eq!(r.sites.iter().map(|s| (s.sub, s.off)).collect::<Vec<_>>(), [(2, 0)]);
        r.retain_subs(|s| s.sig != *b"VMAD");
        assert_eq!(r.sites[0].sub, 1);
        r.set_form_ref(0, 0, kw);
        r.map_form_refs(|k| FormKey { local: 2, ..k });
        assert_eq!(r.subs[0].data[..4], [2, 0, 0, 0]);
        assert!(matches!(r.sites[1].kind, SiteKind::LStr(_)));
    }
}
