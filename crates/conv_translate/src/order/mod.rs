//! The order kernel. It puts a translated record into target-schema shape: drop records the target lacks or
//! the FO4 loader cannot read, record pre-rules, drop subrecords the target record lacks, the member walk with
//! its scope emitters, per-entry value normalisation, record post-rules. The value predicates the walk needs
//! (empty markers, alias ids, SCOL keys, counts) read bytes plus each subrecord's [`Kind`].
//!
//! A record is normalised with the source record's definition (pass F) or target-only (the write path and rules
//! that create records): [`Kernel::normalize`] with `source_rec: None`.

mod package;
mod perk;
mod quest;
mod race;
mod scene;
mod segments;
mod walk;

use std::sync::Arc;

use conv_core::plugin::{Sig, Sub};

use crate::default::value::{self, Value};
use crate::default::Kind;
use crate::normalize_rules as rules;
use crate::plan::{Def, Defs, RecDefs};
use crate::rec::TRec;
use crate::site::{PluginNames, Site};

/// One subrecord as the walk moves it: signature, kind, bytes, sites (`off` within `data`; `sub` is
/// rewritten when the record is reassembled).
#[derive(Clone, Debug, PartialEq)]
pub struct Ent {
    pub sig: Sig,
    pub kind: Kind,
    pub data: Vec<u8>,
    pub sites: Vec<Site>,
}

impl Ent {
    pub fn new(sig: Sig, kind: Kind, data: Vec<u8>) -> Self {
        Ent { sig, kind, data, sites: Vec::new() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Normalized {
    Keep,
    /// The record is dropped: not in the target schema, or a shape the FO4 loader rejects.
    Drop(&'static str),
}

/// One pair's normaliser: the target schema, the source schema (absent for a target-only kernel),
/// and the tables the named rules read. Build once per run; `normalize` is `&self` and thread-safe.
pub struct Kernel {
    pub target: Arc<Defs>,
    pub source: Option<Arc<Defs>>,
    /// The `Fallout4.esm` plugin id rules write FormKeys into.
    pub fallout4: u16,
    pub(crate) layouts: rules::Layouts,
}

impl Kernel {
    /// `source` = `None` for a target-only kernel; then `normalize` must get `source_rec: None`.
    pub fn new(target: Arc<Defs>, source: Option<Arc<Defs>>, names: &PluginNames) -> Self {
        let fallout4 = names.get("Fallout4.esm").expect("the world interns Fallout4.esm");
        let layouts = rules::Layouts::new(&target);
        Kernel { target, source, fallout4, layouts }
    }

    /// Normalises `trec` (with its per-subrecord `kinds`) in place. `source_rec` is the source record's
    /// signature when the record was translated from it (pass F), `None` target-only (the write path and
    /// record-creating rules).
    pub fn normalize(&self, source_rec: Option<&Sig>, trec: &mut TRec, kinds: &mut Vec<Kind>) -> Normalized {
        let Some(trd) = self.target.rec(&trec.sig) else {
            return Normalized::Drop("record sig not in target schema");
        };
        let srd = source_rec.and_then(|s| self.source.as_ref()?.rec(s));
        let shape_rec = source_rec.copied().unwrap_or(trec.sig);
        let mut ents = split(trec, kinds);
        let cx = Cx { k: self, trd, srd, rec: trec.sig, shape_rec };

        rules::pre_rules(&cx, &mut ents, &mut trec.warnings);

        let mut out = cx.walk(ents);
        rules::post_walk(&cx, &mut out);
        if let Some(reason) = rules::unsafe_fo4_loader_shape(&cx, &out) {
            return Normalized::Drop(reason);
        }
        rules::post_rules(&cx, &mut out);
        join(trec, kinds, out);
        Normalized::Keep
    }
}

/// What every rule and emitter of one `normalize` call reads.
#[derive(Clone, Copy)]
pub(crate) struct Cx<'a> {
    pub k: &'a Kernel,
    pub trd: &'a RecDefs,
    /// The source record definition (`None` target-only).
    pub srd: Option<&'a RecDefs>,
    pub rec: Sig,
    /// The signature hand-decoded shapes are read under (the source record's).
    pub shape_rec: Sig,
}

impl<'a> Cx<'a> {
    /// The first source definition of `sig`.
    pub fn src_def(&self, sig: &Sig) -> Option<&'a Def> {
        let srd = self.srd?;
        srd.first(sig).map(|i| srd.def(i))
    }

    pub fn tgt_first(&self, sig: &Sig) -> Option<&'a Def> {
        self.trd.first(sig).map(|i| self.trd.def(i))
    }

    pub fn src_has(&self, sig: &Sig) -> bool {
        self.srd.is_some_and(|s| s.first(sig).is_some())
    }

    /// Legacy layout, then the value normaliser.
    pub fn normalize_entry(&self, ent: Ent, src: Option<&Def>, tgt: &Def) -> Ent {
        let ent = rules::legacy_layout(self, ent, src, tgt);
        self.normalize_value(ent, src, tgt)
    }

    /// Named FO76 raw rewrites, then the generic normaliser.
    fn normalize_value(&self, ent: Ent, src: Option<&Def>, tgt: &Def) -> Ent {
        if ent.kind.is_bytes()
            && let Some(data) = rules::fo76_raw_rewrite(&ent.data, src, tgt)
        {
            return Ent { kind: Kind::Bytes, data, sites: Vec::new(), ..ent };
        }
        let shape_defs: &Defs = self.k.source.as_deref().unwrap_or(&self.k.target);
        let v = Value { kind: ent.kind, data: ent.data, sites: ent.sites };
        match value::normalize(shape_defs, &self.shape_rec, &ent.sig, &v, src, tgt) {
            Some(out) => {
                let sites = if out.sites.is_empty() && !v.sites.is_empty() && v.kind.is_bytes() && v.data.starts_with(&out.data) {
                    // Bytes a rule laid out with FormRefs keep the sites the truncation left whole.
                    v.sites.iter().filter(|s| s.off as usize + 4 <= out.data.len()).cloned().collect()
                } else {
                    out.sites
                };
                Ent { sig: ent.sig, kind: out.kind, data: out.data, sites }
            }
            None => Ent { sig: ent.sig, kind: v.kind, data: v.data, sites: v.sites },
        }
    }
}

/// The record's subrecords as entries (sites moved into their entry).
pub(crate) fn split(trec: &mut TRec, kinds: &[Kind]) -> Vec<Ent> {
    assert_eq!(trec.subs.len(), kinds.len(), "one kind per subrecord");
    let mut ents: Vec<Ent> = trec.subs.drain(..).zip(kinds).map(|(s, &kind)| Ent { sig: s.sig, kind, data: s.data, sites: Vec::new() }).collect();
    for site in trec.sites.drain(..) {
        ents[site.sub as usize].sites.push(site);
    }
    ents
}

/// Reassembles `trec` and `kinds` from entries (sites renumbered, sorted by (sub, off)).
pub(crate) fn join(trec: &mut TRec, kinds: &mut Vec<Kind>, ents: Vec<Ent>) {
    kinds.clear();
    trec.subs.clear();
    trec.sites.clear();
    for (j, mut e) in ents.into_iter().enumerate() {
        e.sites.sort_by_key(|s| s.off);
        trec.sites.extend(e.sites.into_iter().map(|s| Site { sub: j as u32, ..s }));
        trec.subs.push(Sub { sig: e.sig, data: e.data });
        kinds.push(e.kind);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::FormKey;

    fn kernel() -> Kernel {
        let mut names = PluginNames::default();
        names.intern("Fallout4.esm");
        Kernel::new(Arc::new(Defs::for_game("fo4").unwrap()), None, &names)
    }

    fn trec(sig: &Sig, subs: &[(&Sig, &[u8])]) -> TRec {
        TRec {
            sig: *sig,
            key: FormKey { plugin: 0, local: 0x800 },
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.to_vec() }).collect(),
            sites: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn walks_into_schema_order_and_is_idempotent() {
        let k = kernel();
        let mut t = trec(b"KSSM", &[(b"EDID", b"x\0"), (b"KNAM", &[1, 0, 0, 0]), (b"DNAM", &[0; 4])]);
        let mut kinds = vec![Kind::Str, Kind::Uint(4), Kind::Uint(4)];
        assert_eq!(k.normalize(None, &mut t, &mut kinds), Normalized::Keep);
        assert_eq!(t.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"DNAM", *b"KNAM"]);
        let (once, once_kinds) = (t.clone(), kinds.clone());
        assert_eq!(k.normalize(None, &mut t, &mut kinds), Normalized::Keep);
        assert_eq!((t, kinds), (once, once_kinds));
    }

    #[test]
    fn fnv_cloud_textures_arma_bone_rows_and_null_patrol_idles_survive_the_kernel() {
        let k = kernel();
        let mut t = trec(b"WTHR", &[(b"40TX", b"sky\\a.dds\0"), (b"10TX", b"sky\\b.dds\0"), (b"20TX", b"sky\\c.dds\0"), (b"50TX", b"sky\\d.dds\0"), (b"LNAM", &[16, 0, 0, 0])]);
        let mut kinds = vec![Kind::Bytes, Kind::Bytes, Kind::Bytes, Kind::Bytes, Kind::Uint(4)];
        assert_eq!(k.normalize(None, &mut t, &mut kinds), Normalized::Keep);
        assert_eq!(t.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"10TX", *b"20TX", *b"40TX", *b"50TX", *b"LNAM"]);
        assert_eq!(t.first(b"40TX"), Some(&b"sky\\a.dds\0"[..]));
        {
            let k = kernel();
            let bone = [0u8; 12];
            let mut t = trec(b"ARMA", &[(b"EDID", b"x "), (b"BSMP", &[0; 4]), (b"BSMB", b"a "), (b"BSMS", &bone), (b"BSMB", b"b "), (b"BSMS", &bone)]);
            let mut kinds = vec![Kind::Str, Kind::Uint(4), Kind::Str, Kind::Bytes, Kind::Str, Kind::Bytes];
            assert_eq!(k.normalize(None, &mut t, &mut kinds), Normalized::Keep);
            assert_eq!(t.subs.iter().filter(|s| s.sig == *b"BSMB").count(), 2);

            let mut t = trec(b"REFR", &[(b"NAME", &[0; 4]), (b"XPRD", &[0; 4]), (b"XPPA", b""), (b"INAM", &[0; 2]), (b"PDTO", &[0; 8]), (b"DATA", &[0; 24])]);
            let mut kinds = vec![Kind::Bytes, Kind::Float, Kind::Bytes, Kind::None, Kind::Bytes, Kind::Bytes];
            assert_eq!(k.normalize(None, &mut t, &mut kinds), Normalized::Keep);
            assert_eq!(t.first(b"INAM"), Some(&[0u8; 4][..]));
        }
    }

    #[test]
    fn every_package_event_ends_with_a_topic() {
        let mut names = PluginNames::default();
        names.intern("Fallout4.esm");
        let k = Kernel::new(Arc::new(Defs::for_game("fo4").unwrap()), Some(Arc::new(Defs::for_game("skyrimse").unwrap())), &names);
        // Skyrim's "Say" template: each event is INAM + a null TNAM, and the TNAM is dropped.
        let topic = [0u8, 0, 0, 0, 0xB5, 0x42, 0x01, 0x00];
        let subs: [(&Sig, &[u8]); 9] =
            [(b"XNAM", &[0]), (b"POBA", b""), (b"INAM", &[0; 4]), (b"TNAM", &[0; 4]), (b"POEA", b""), (b"INAM", &[0; 4]), (b"PDTO", &topic), (b"POCA", b""), (b"INAM", &[0; 4])];
        let mut t = trec(b"PACK", &subs);
        let mut kinds = vec![Kind::Bytes, Kind::Bytes, Kind::None, Kind::Bytes, Kind::Bytes, Kind::None, Kind::Bytes, Kind::Bytes, Kind::None];
        assert_eq!(k.normalize(Some(b"PACK"), &mut t, &mut kinds), Normalized::Keep);
        let sigs: Vec<Sig> = t.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, [*b"XNAM", *b"POBA", *b"INAM", *b"PDTO", *b"POEA", *b"INAM", *b"PDTO", *b"POCA", *b"INAM", *b"PDTO"]);
        let pdtos: Vec<&[u8]> = t.subs.iter().filter(|s| s.sig == *b"PDTO").map(|s| &s.data[..]).collect();
        assert_eq!(pdtos, [&[0u8; 8][..], &topic[..], &[0u8; 8][..]]);
    }

    #[test]
    fn legacy_package_bools_and_actor_owners_fit_fo4() {
        let mut names = PluginNames::default();
        names.intern("Fallout4.esm");
        let k = Kernel::new(Arc::new(Defs::for_game("fo4").unwrap()), Some(Arc::new(Defs::for_game("fnv").unwrap())), &names);
        let mut t = trec(b"PACK", &[(b"PKCU", &[1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]), (b"ANAM", b"Bool\0"), (b"CNAM", &[1]), (b"XNAM", &[1])]);
        let mut kinds = vec![Kind::Bytes, Kind::Str, Kind::Bool, Kind::Bytes];
        assert_eq!(k.normalize(Some(b"PACK"), &mut t, &mut kinds), Normalized::Keep);
        assert_eq!(t.first(b"CNAM"), Some(&[1u8][..]));

        // A Gamebryo actor owner FormID is the first field of the FO4 12-byte XOWN.
        let mut t = trec(b"ACHR", &[(b"NAME", &[0; 4]), (b"XOWN", &[7, 0, 0, 1]), (b"DATA", &[0; 24])]);
        let mut kinds = vec![Kind::Bytes, Kind::Bytes, Kind::Bytes];
        assert_eq!(k.normalize(Some(b"ACHR"), &mut t, &mut kinds), Normalized::Keep);
        assert_eq!(t.first(b"XOWN"), Some(&[7, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0][..]));

        // A portal's (room, null exterior) pair keeps both slots; the faction rank stays beside the owner.
        let mut t = trec(b"REFR", &[(b"NAME", &[0x20, 0, 0, 0]), (b"XPOD", &[1, 0, 0, 0, 0, 0, 0, 0]), (b"XOWN", &[7, 0, 0, 1]), (b"XRNK", &[2, 0, 0, 0]), (b"DATA", &[0; 24])]);
        let mut kinds = vec![Kind::Bytes, Kind::FormIds, Kind::Bytes, Kind::Bytes, Kind::Bytes];
        assert_eq!(k.normalize(Some(b"REFR"), &mut t, &mut kinds), Normalized::Keep);
        let at = |sig: &[u8; 4]| t.subs.iter().position(|s| &s.sig == sig).unwrap();
        assert_eq!((kinds[at(b"XPOD")], t.first(b"XPOD").map(<[u8]>::len)), (Kind::Fitted, Some(8)));
        assert_eq!(t.first(b"XOWN").map(<[u8]>::len), Some(12));
        assert_eq!(t.first(b"XRNK"), Some(&[2, 0, 0, 0][..]));
    }

    #[test]
    fn an_empty_keyword_block_goes() {
        let mut t = trec(b"CONT", &[(b"EDID", b"x\0"), (b"KSIZ", &[0; 4]), (b"KWDA", &[])]);
        let mut kinds = vec![Kind::Str, Kind::Uint(4), Kind::Bytes];
        assert_eq!(kernel().normalize(None, &mut t, &mut kinds), Normalized::Keep);
        assert_eq!(t.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID"]);
        assert_eq!(kinds, [Kind::Str]);
    }
}
