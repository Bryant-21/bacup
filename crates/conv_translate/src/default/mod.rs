//! The default rule on true bytes: decode a source record into a `TRec` and normalise one subrecord's value
//! against a target definition (the generic per-entry normaliser).
//!
//! Decode keeps the source bytes. What a value carries beyond bytes is either a site (a typed FormID, a
//! localized string) or the subrecord's [`Kind`]: normalise and emit choose their path by it (a scalar is
//! re-encoded at the target width, a hand-decoded struct is mapped field by field, raw bytes are clamped).
//! The kinds travel beside the `TRec` (`Decoded::kinds`); a rule that writes a subrecord states its kind.

pub mod hand;
pub mod relayout;
pub mod skyrim_conditions;
pub mod value;

use conv_core::plugin::{Rec, Sub};

use crate::plan::Def;
use crate::rec::TRec;
use crate::site::{FormKey, LStr, Site, SiteKind};
use crate::slots::{self, Dec, Hand, SchemaFlags, Slot};
use crate::world::{Warning, World};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Raw bytes: no codec, a `struct:` codec, a forced-raw context, an unknown codec, a partial row payload.
    Bytes,
    /// Bytes `struct_relayout` produced; behaves as `Bytes`.
    Relaid,
    /// No value: a short scalar, FormID 0, `bool` of no bytes. The bytes are empty, or 4 zeros for a FormID.
    None,
    Int(u8),
    Uint(u8),
    Float,
    Bool,
    Str,
    LStr,
    FormId,
    FormIds,
    /// A hand-decoded struct: the source bytes, sites per FormID field, the shape from
    /// [`hand::shape`].
    Hand(Hand),
    /// Bytes laid out for the target by the normaliser (a mapped hand struct): written as they are.
    Fitted,
}

impl Kind {
    pub fn is_bytes(self) -> bool {
        matches!(self, Kind::Bytes | Kind::Relaid)
    }
}

pub struct Decoded {
    pub trec: TRec,
    pub eid: Option<String>,
    pub kinds: Vec<Kind>,
    pub origin: Vec<usize>,
    pub slots: Vec<Slot>,
}

pub struct Decoder {
    pub flags: SchemaFlags,
    pub relayout: Option<relayout::Relayout>,
}

impl Decoder {
    pub fn new(world: &World) -> Self {
        Decoder { flags: SchemaFlags::of(&world.source_defs), relayout: relayout::Relayout::for_pair(&world.source_defs.game, &world.config.target_game) }
    }

    /// Reads every subrecord with its slot's definition, override or hand decoder. Subrecords with a non-ASCII
    /// signature are dropped with a warning.
    pub fn decode(&self, world: &World, rec: &Rec) -> Decoded {
        let defs = world.source_defs.rec(&rec.sig);
        let slots = slots::walk(&world.source_defs, &self.flags, &rec.sig, &rec.subs);
        let mut trec = TRec {
            sig: rec.sig,
            key: world.source_key(rec.form_id).unwrap_or(FormKey { plugin: 0, local: 0 }),
            flags: rec.flags,
            version_control: rec.version_control,
            form_version: rec.form_version,
            version2: rec.version2,
            subs: Vec::with_capacity(rec.subs.len()),
            sites: Vec::new(),
            warnings: Vec::new(),
        };
        let (mut eid, mut kinds, mut origin) = (None, Vec::with_capacity(rec.subs.len()), Vec::with_capacity(rec.subs.len()));
        for (index, (sub, slot)) in rec.subs.iter().zip(&slots).enumerate() {
            if sub.sig == *b"EDID" {
                eid = Some(zstring(&sub.data));
            }
            if slot.skip {
                trec.warnings.push(Warning::new("bad_subrec_sig", String::from_utf8_lossy(&sub.sig)));
                continue;
            }
            let def = slot.dec_def.map(|i| defs.unwrap().def(i));
            let at = trec.subs.len() as u32;
            let (kind, data, sites) = self.decode_sub(world, rec, sub, slot, def, at, &mut trec.warnings);
            trec.subs.push(Sub { sig: sub.sig, data });
            trec.sites.extend(sites);
            kinds.push(kind);
            origin.push(index);
        }
        Decoded { trec, eid, kinds, origin, slots }
    }

    fn decode_sub(&self, world: &World, rec: &Rec, sub: &Sub, slot: &Slot, def: Option<&Def>, at: u32, warnings: &mut Vec<Warning>) -> (Kind, Vec<u8>, Vec<Site>) {
        let refs = |refs: Vec<(usize, FormKey)>| refs.into_iter().map(|(off, key)| Site { sub: at, off: off as u32, kind: SiteKind::FormRef(key) }).collect();
        let codec = match slot.dec {
            Dec::Raw => return (Kind::Bytes, sub.data.clone(), Vec::new()),
            Dec::Codec(c) => Some(c),
            Dec::Schema | Dec::Hand(_) => def.and_then(Def::codec),
        };
        if let Dec::Hand(h) = slot.dec {
            // A divergent struct is relaid before its by-codec hand decoders run.
            if by_codec(h)
                && let Some(data) = self.relaid(rec, sub, codec)
            {
                return (Kind::Relaid, data, Vec::new());
            }
            if let Some((_, out)) = hand::decode(world, &rec.sig, &sub.sig, h, &sub.data) {
                return (Kind::Hand(h), out.data, refs(out.refs));
            }
            if by_codec(h) {
                return (Kind::Bytes, sub.data.clone(), Vec::new());
            }
        }
        let Some(codec) = codec else { return (Kind::Bytes, sub.data.clone(), Vec::new()) };
        if let Some(data) = self.relaid(rec, sub, Some(codec)) {
            return (Kind::Relaid, data, Vec::new());
        }
        let localized = world.source_localized && def.is_some_and(|d| d.localized);
        decode_codec(world, codec, &sub.data, localized, at, warnings)
    }

    fn relaid(&self, rec: &Rec, sub: &Sub, codec: Option<&str>) -> Option<Vec<u8>> {
        if !codec?.starts_with("struct:") {
            return None;
        }
        let (rec_sig, sub_sig) = (std::str::from_utf8(&rec.sig).ok()?, std::str::from_utf8(&sub.sig).ok()?);
        self.relayout.as_ref()?.apply(rec_sig, sub_sig, &sub.data, rec.form_version)
    }
}

/// Hand decoders reached through the codec (after relayout); a payload they decline stays raw bytes. The
/// others run before the codec and decline to the schema path.
fn by_codec(h: Hand) -> bool {
    matches!(
        h,
        Hand::IdleAnam | Hand::RegnRdwt | Hand::CobjFvpa | Hand::LctnLcun | Hand::LctnLcep | Hand::LlkcFo76 | Hand::LlkcFo4 | Hand::ShouSnam | Hand::RegnRdot
    )
}

fn decode_codec(world: &World, codec: &str, data: &[u8], localized: bool, at: u32, warnings: &mut Vec<Warning>) -> (Kind, Vec<u8>, Vec<Site>) {
    let site = |off: usize, kind: SiteKind| Site { sub: at, off: off as u32, kind };
    let scalar = |kind: Kind, n: usize, warnings: &mut Vec<Warning>| {
        // Delta: a short non-empty integer (Skyrim CELL DATA is 1 byte in 329 cells) is zero-extended, not dropped.
        if matches!(kind, Kind::Int(_) | Kind::Uint(_)) && !data.is_empty() && data.len() < n {
            let mut out = data.to_vec();
            out.resize(n, 0);
            return (kind, out, Vec::new());
        }
        if data.len() < n {
            warnings.push(Warning::new("decode_error", format!("truncated: expected {n} bytes, got {}", data.len())));
            return (Kind::None, Vec::new(), Vec::new());
        }
        (kind, data[..n].to_vec(), Vec::new())
    };
    match codec {
        "zstring" => (Kind::Str, zstring_bytes(data), Vec::new()),
        "lstring" => {
            let value = if localized && data.len() == 4 {
                match u32::from_le_bytes(data.try_into().unwrap()) {
                    0 => LStr::Text(String::new()),
                    id => world.source_strings.get(&id).map_or(LStr::Id(id), |text| LStr::Text(text.clone())),
                }
            } else {
                LStr::Text(zstring(data))
            };
            let s = site(0, SiteKind::LStr(value));
            (Kind::LStr, s.placeholder().to_vec(), vec![s])
        }
        "bool" if data.is_empty() => (Kind::None, Vec::new(), Vec::new()),
        "bool" => (Kind::Bool, vec![u8::from(data[0] != 0)], Vec::new()),
        "int8" => scalar(Kind::Int(1), 1, warnings),
        "uint8" => scalar(Kind::Uint(1), 1, warnings),
        "int16" => scalar(Kind::Int(2), 2, warnings),
        "uint16" => scalar(Kind::Uint(2), 2, warnings),
        "int32" => scalar(Kind::Int(4), 4, warnings),
        "uint32" => scalar(Kind::Uint(4), 4, warnings),
        "int64" => scalar(Kind::Int(8), 8, warnings),
        "uint64" => scalar(Kind::Uint(8), 8, warnings),
        "float32" => scalar(Kind::Float, 4, warnings),
        "formid" => {
            if data.len() < 4 {
                return scalar(Kind::None, 4, warnings);
            }
            let raw = u32::from_le_bytes(data[..4].try_into().unwrap());
            match world.source_key(raw) {
                None => (Kind::None, vec![0; 4], Vec::new()),
                Some(key) => {
                    let s = site(0, SiteKind::FormRef(key));
                    (Kind::FormId, s.placeholder().to_vec(), vec![s])
                }
            }
        }
        "formid_array" if !data.len().is_multiple_of(4) => (Kind::Bytes, data.to_vec(), Vec::new()),
        "formid_array" => {
            let mut out = Vec::with_capacity(data.len());
            let mut sites = Vec::new();
            for chunk in data.chunks_exact(4) {
                match world.source_key(u32::from_le_bytes(chunk.try_into().unwrap())) {
                    None => out.extend_from_slice(&[0; 4]),
                    Some(key) => {
                        let s = site(out.len(), SiteKind::FormRef(key));
                        out.extend_from_slice(&s.placeholder());
                        sites.push(s);
                    }
                }
            }
            (Kind::FormIds, out, sites)
        }
        c if c.starts_with("struct:") => (Kind::Bytes, data.to_vec(), Vec::new()),
        other => {
            warnings.push(Warning::new("unknown_codec", other));
            (Kind::Bytes, data.to_vec(), Vec::new())
        }
    }
}

pub fn zstring(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    conv_core::legacy_text::decode(&data[..end]).into_owned()
}

/// Delta: the source bytes up to the first NUL, NUL-terminated. Rewriting invalid UTF-8 would change the
/// game's code-page text.
fn zstring_bytes(data: &[u8]) -> Vec<u8> {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    [&data[..end], &[0]].concat()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::Plugin;
    use rustc_hash::FxHashMap;

    use super::*;
    use crate::world::RunConfig;

    fn world(source_game: &str, recs: &[Rec]) -> World {
        let source = Plugin::from_records("Src.esm", &["Fallout4.esm"], recs).unwrap();
        let config = RunConfig { source_game: source_game.into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap()
    }

    fn rec(sig: &[u8; 4], subs: &[(&[u8; 4], &[u8])]) -> Rec {
        Rec { sig: *sig, form_id: 0x01_000800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.to_vec() }).collect() }
    }

    #[test]
    fn scalars_formids_and_strings() {
        let r = rec(b"WEAP", &[(b"EDID", b"Gun\xE9"), (b"PTRN", &[0x14, 0, 0, 0x01]), (b"KWDA", &[0, 0, 0, 0, 5, 0, 0, 0]), (b"FULL", b"Gun\0"), (b"ETYP", &[0, 0, 0, 0]), (b"DNAM", &[1, 2])]);
        let w = world("fo4", std::slice::from_ref(&r));
        let d = Decoder::new(&w).decode(&w, &r);
        assert_eq!(d.trec.subs[0].data, b"Gun\xE9\0");
        assert_eq!(d.kinds[..5], [Kind::Str, Kind::FormId, Kind::FormIds, Kind::LStr, Kind::None]);
        assert_eq!(d.trec.subs[1].data, [0x14, 0, 0, 0]);
        assert_eq!(d.trec.subs[2].data, [0, 0, 0, 0, 5, 0, 0, 0]);
        assert_eq!(d.trec.sites.iter().map(|s| (s.sub, s.off)).collect::<Vec<_>>(), [(1, 0), (2, 4), (3, 0)]);
        assert_eq!(w.names.render(match d.trec.sites[1].kind { SiteKind::FormRef(k) => k, _ => panic!() }), "000005@Fallout4.esm");
    }

    #[test]
    fn short_integer_is_zero_extended() {
        let r = rec(b"CELL", &[(b"DATA", &[2])]);
        let w = world("fo4", std::slice::from_ref(&r));
        let d = Decoder::new(&w).decode(&w, &r);
        assert_eq!((d.kinds[0], d.trec.subs[0].data.as_slice()), (Kind::Uint(2), [2, 0].as_slice()));
        assert!(d.trec.warnings.is_empty());
    }

    fn fo4_bytes(source_game: &str, r: &Rec) -> Vec<Vec<u8>> {
        let w = world(source_game, std::slice::from_ref(r));
        let d = Decoder::new(&w).decode(&w, r);
        let fo4 = crate::plan::Defs::for_game("fo4").unwrap();
        let flags = SchemaFlags::of(&fo4);
        let (subs, _) = crate::emit::encode(&fo4, &w.source_defs, &flags, &r.sig, &d.trec, &d.kinds);
        subs.into_iter().map(|s| s.data).collect()
    }

    #[test]
    fn fo4_writes_vanilla_sped_and_xbsd_sizes() {
        // Vanilla FO4 SPED (form version >= 104) is 28 floats: 112 bytes, not 124.
        let sped: Vec<u8> = (0..124u8).collect();
        assert_eq!(fo4_bytes("fo76", &rec(b"RACE", &[(b"SPED", &sped)]))[0], sped[..112]);
        // Vanilla FO4 XBSD is 32 bytes (some 20); FO76's 32-byte XBSD has the same layout.
        let xbsd: Vec<u8> = (0..32u8).collect();
        assert_eq!(fo4_bytes("fo76", &rec(b"REFR", &[(b"NAME", &[1, 0, 0, 0]), (b"XBSD", &xbsd)]))[1], xbsd);
        assert_eq!(fo4_bytes("fo4", &rec(b"REFR", &[(b"NAME", &[1, 0, 0, 0]), (b"XBSD", &xbsd[..20])]))[1], xbsd[..20]);
    }

    #[test]
    fn scen_action_anam_and_htid_keep_their_bytes() {
        // A radio action: type ANAM, the Play Sound HTID FormID, then the empty end-marker ANAM;
        // a dialogue action's headtracking HTID array keeps its two actor ids.
        let subs: [(&[u8; 4], &[u8]); 6] = [
            (b"ANAM", &[6, 0]),
            (b"HTID", &[0x14, 0, 0, 0]),
            (b"ANAM", &[]),
            (b"ANAM", &[0, 0]),
            (b"HTID", &[1, 0, 0, 0, 2, 0, 0, 0]),
            (b"ANAM", &[]),
        ];
        let out = fo4_bytes("fo4", &rec(b"SCEN", &subs));
        assert_eq!(out, subs.iter().map(|(_, d)| d.to_vec()).collect::<Vec<_>>());
    }

    #[test]
    fn hand_rows_keep_source_bytes_with_sites() {
        let mut fvpa = vec![0x10, 0, 0, 0x01, 5, 0, 0, 0, 0x20, 0, 0, 0x01];
        fvpa.extend_from_slice(&fvpa.clone());
        let r = rec(b"COBJ", &[(b"FVPA", &fvpa)]);
        let w = world("fo76", std::slice::from_ref(&r));
        let d = Decoder::new(&w).decode(&w, &r);
        assert_eq!(d.kinds[0], Kind::Hand(Hand::CobjFvpa));
        assert_eq!(d.trec.subs[0].data[..8], [0x10, 0, 0, 0, 5, 0, 0, 0]);
        // The curve table FormID keeps its bytes and gets no site.
        assert_eq!(d.trec.subs[0].data[8..12], [0x20, 0, 0, 0x01]);
        assert_eq!(d.trec.sites.iter().map(|s| s.off).collect::<Vec<_>>(), [0, 12]);
    }
}
