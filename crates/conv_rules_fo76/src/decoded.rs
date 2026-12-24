//! FormKey sites in a raw record: `formid` subrecords (SCEN's template `TNAM` included), `formid_array`
//! items, and the struct rows the decoder split out (IDLE `ANAM`, REGN `RDWT`, LCTN `LCUN`/`LCEP`, LVLI
//! `LLKC`, LVLN/LVLC `LVLO`, FO76-shaped PERK `DATA` entry refs). Every other struct decodes to bytes and
//! holds no FormKey.

use conv_core::error::ConversionError;
use conv_core::defs::{Defs, RecDefs};
use conv_core::plugin::{Rec, Sig, Sub};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Null {
    /// A null FormID decodes to `None` (a `formid` subrecord, a `formid_array` item).
    None,
    /// A null FormID decodes to `Uint(0)` (struct rows).
    Zero,
}

impl Null {
    /// The raw value a nulled FormKey leaf (`local = 0`) is written as. A raw 0 in a `formid` slot decodes to
    /// no value and the re-encode drops it; an index over a zero object id decodes to a FormKey that encodes
    /// as 0.
    pub fn nulled(self) -> u32 {
        match self {
            Null::None => 0xFF00_0000,
            Null::Zero => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// `FieldValue::Bytes`: a struct, an unknown codec or a forced-raw overload.
    Bytes,
    Leaves,
    Scalar,
}

const KNOWN_SCALAR_CODECS: [&str; 13] =
    ["zstring", "lstring", "bool", "int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64", "float32", "formid"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Site {
    pub sub: usize,
    pub offset: usize,
    pub null: Null,
}

pub(crate) struct Metadata<'d> {
    pub shape: Shape,
    pub codec: Option<&'d str>,
    pub leaves: Vec<(usize, Null)>,
}

pub struct Decoder {
    pub defs: Defs,
}

impl Decoder {
    pub fn for_game(game: &str) -> Result<Self, ConversionError> {
        Ok(Self { defs: Defs::for_game(game)? })
    }

    pub(crate) fn metadata(&self, sig: &Sig, subs: Vec<Sub>) -> impl Iterator<Item = (Sub, Metadata<'_>)> {
        let defs = self.defs.rec(sig);
        let mut ctx = Context::new(sig, self.defs.is_legacy(), self.defs.is_skyrim());
        subs.into_iter().map(move |sub| {
            let codec = ctx.codec(defs, &sub.sig, &sub.data);
            let shape = ctx.shape(&sub, codec);
            let mut leaves = Vec::new();
            ctx.sites(&sub, codec, |offset, null| leaves.push((offset, null)));
            ctx.after(&sub.sig, &sub.data);
            (sub, Metadata { shape, codec, leaves })
        })
    }

    pub fn codecs<'a>(&'a self, rec: &Rec) -> Vec<Option<&'a str>> {
        let defs = self.defs.rec(&rec.sig);
        let mut ctx = Context::new(&rec.sig, self.defs.is_legacy(), self.defs.is_skyrim());
        rec.subs
            .iter()
            .map(|sub| {
                let codec = ctx.codec(defs, &sub.sig, &sub.data);
                ctx.after(&sub.sig, &sub.data);
                codec
            })
            .collect()
    }

    pub fn shapes(&self, rec: &Rec) -> Vec<Shape> {
        let defs = self.defs.rec(&rec.sig);
        let mut ctx = Context::new(&rec.sig, self.defs.is_legacy(), self.defs.is_skyrim());
        let mut shapes = Vec::with_capacity(rec.subs.len());
        for sub in &rec.subs {
            let data = &sub.data;
            let shape = ctx.shape(sub, ctx.codec(defs, &sub.sig, data));
            shapes.push(shape);
            ctx.after(&sub.sig, data);
        }
        shapes
    }

    /// The FormKey sites of `rec`, in subrecord order.
    pub fn sites(&self, rec: &Rec) -> Vec<Site> {
        let defs = self.defs.rec(&rec.sig);
        let mut ctx = Context::new(&rec.sig, self.defs.is_legacy(), self.defs.is_skyrim());
        let mut sites = Vec::new();
        for (index, sub) in rec.subs.iter().enumerate() {
            let data = &sub.data;
            let codec = ctx.codec(defs, &sub.sig, data);
            ctx.sites(sub, codec, |offset, null| sites.push(Site { sub: index, offset, null }));
            ctx.after(&sub.sig, data);
        }
        sites
    }
}

struct Context {
    sig: Sig,
    legacy: bool,
    skyrim: bool,
    in_package_data: bool,
    after_procedure_marker: bool,
    after_marker_model: bool,
    scen_prev: Sig,
    in_scen_phase: bool,
    in_component_run: bool,
    perk_entry_type: Option<u8>,
}

impl Context {
    fn new(sig: &Sig, legacy: bool, skyrim: bool) -> Self {
        Self {
            sig: *sig,
            legacy,
            skyrim,
            in_package_data: false,
            after_procedure_marker: false,
            after_marker_model: false,
            scen_prev: [0; 4],
            in_scen_phase: false,
            in_component_run: false,
            perk_entry_type: None,
        }
    }

    fn shape(&self, sub: &Sub, codec: Option<&str>) -> Shape {
        let data = &sub.data;
        let rows = |size: usize| !data.is_empty() && data.len() % size == 0;
        match (&self.sig, &sub.sig) {
            (b"PERK", b"DATA") if matches!(self.perk_entry_type, Some(0 | 1)) && data.len() >= 4 => {
                if data.len() == 4 { Shape::Scalar } else { Shape::Leaves }
            }
            (b"LVLN" | b"LVLC", b"LVLO") if data.len() == 12 => Shape::Leaves,
            _ => match codec {
                None => Shape::Bytes,
                Some("formid_array") => if data.len() % 4 == 0 { Shape::Leaves } else { Shape::Bytes },
                Some("struct:I,I") if (&self.sig, &sub.sig) == (b"IDLE", b"ANAM") && data.len() == 8 => Shape::Leaves,
                Some("array_struct:I,I,I") if (&self.sig, &sub.sig) == (b"REGN", b"RDWT") => if data.len() % 12 == 0 { Shape::Leaves } else { Shape::Bytes },
                Some("array_struct:I,I,I") if matches!((&self.sig, &sub.sig), (b"COBJ", b"FVPA") | (b"LCTN", b"LCUN") | (b"LVLI", b"LLKC")) => {
                    if rows(12) { Shape::Leaves } else { Shape::Bytes }
                }
                Some("array_struct:I,I,B,B,B,B") if (&self.sig, &sub.sig) == (b"LCTN", b"LCEP") => if rows(12) { Shape::Leaves } else { Shape::Bytes },
                Some("array_struct:I,I") if (&self.sig, &sub.sig) == (b"LVLI", b"LLKC") => if rows(8) { Shape::Leaves } else { Shape::Bytes },
                Some("struct:I,I,f") if (&self.sig, &sub.sig) == (b"SHOU", b"SNAM") && data.len() == 12 => Shape::Leaves,
                Some(codec) if codec.starts_with("struct:") || !KNOWN_SCALAR_CODECS.contains(&codec) => Shape::Bytes,
                Some(_) => Shape::Scalar,
            },
        }
    }

    fn sites(&self, sub: &Sub, codec: Option<&str>, mut push: impl FnMut(usize, Null)) {
        let data = &sub.data;
        let rows = |size: usize| (!data.is_empty() && data.len() % size == 0).then(|| (0..data.len() / size).map(move |r| r * size));
        match (&self.sig, &sub.sig) {
            (b"PERK", b"DATA") if matches!(self.perk_entry_type, Some(0 | 1)) && data.len() >= 4 => push(0, Null::Zero),
            (b"LVLN" | b"LVLC", b"LVLO") if data.len() == 12 => push(4, Null::Zero),
            _ => match codec {
                Some("formid") if data.len() >= 4 => push(0, Null::None),
                Some("formid_array") if data.len() % 4 == 0 => (0..data.len() / 4).for_each(|i| push(i * 4, Null::None)),
                Some("struct:I,I") if &self.sig == b"IDLE" && &sub.sig == b"ANAM" && data.len() == 8 => {
                    push(0, Null::Zero);
                    push(4, Null::Zero);
                }
                Some("array_struct:I,I,I") if (&self.sig, &sub.sig) == (b"REGN", b"RDWT") => {
                    rows(12).into_iter().flatten().for_each(|r| {
                        push(r, Null::Zero);
                        push(r + 8, Null::Zero);
                    })
                }
                Some("array_struct:I,I,I") if (&self.sig, &sub.sig) == (b"LCTN", b"LCUN") => {
                    rows(12).into_iter().flatten().for_each(|r| (0..3).for_each(|f| push(r + f * 4, Null::Zero)))
                }
                Some("array_struct:I,I,B,B,B,B") if (&self.sig, &sub.sig) == (b"LCTN", b"LCEP") => {
                    rows(12).into_iter().flatten().for_each(|r| {
                        push(r, Null::Zero);
                        push(r + 4, Null::Zero);
                    })
                }
                Some("array_struct:I,I,I") if (&self.sig, &sub.sig) == (b"COBJ", b"FVPA") => {
                    rows(12).into_iter().flatten().for_each(|r| push(r, Null::Zero))
                }
                Some("array_struct:I,I,I") if (&self.sig, &sub.sig) == (b"LVLI", b"LLKC") => {
                    rows(12).into_iter().flatten().for_each(|r| push(r, Null::Zero))
                }
                Some("array_struct:I,I") if (&self.sig, &sub.sig) == (b"LVLI", b"LLKC") => {
                    rows(8).into_iter().flatten().for_each(|r| push(r, Null::Zero))
                }
                _ => {}
            },
        }
    }

    fn codec<'a>(&self, defs: Option<&'a RecDefs>, sub: &Sig, data: &[u8]) -> Option<&'a str> {
        let rec = &self.sig;
        let force_raw = (rec == b"PACK" && ((self.in_package_data && sub == b"CNAM") || (self.after_procedure_marker && sub == b"PNAM")))
            || (rec == b"QUST" && sub == b"SNAM")
            || (self.legacy && rec == b"IDLE" && sub == b"ANAM")
            || (rec == b"TERM" && !data.is_empty() && ((sub == b"ZNAM" && data.len() % 24 == 0) || (sub == b"SNAM" && self.after_marker_model)))
            || (rec == b"FURN" && sub == b"SNAM" && self.after_marker_model)
            || (self.skyrim && rec == b"PERK" && sub == b"DATA" && self.perk_entry_type == Some(2));
        if force_raw {
            return None;
        }
        if rec == b"SCEN" && sub == b"TNAM" && self.scen_prev == *b"VNAM" {
            return Some("formid");
        }
        if rec == b"SCEN" && sub == b"FNAM" && self.in_scen_phase {
            return Some("uint16");
        }
        let defs = defs?;
        defs.def(defs.for_decode(sub, self.in_component_run)?).codec()
    }

    fn after(&mut self, sub: &Sig, data: &[u8]) {
        match (&self.sig, sub) {
            (b"PERK", b"PRKE") => self.perk_entry_type = (data.len() == 2 || (self.skyrim && data.len() == 3)).then(|| data[0]),
            (b"PERK", b"PRKF") => self.perk_entry_type = None,
            (b"SCEN", b"HNAM") => self.in_scen_phase = !self.in_scen_phase,
            (b"TERM" | b"FURN", b"XMRK") => self.after_marker_model = true,
            (b"PACK", b"PKCU") => self.in_package_data = true,
            (b"PACK", b"XNAM") => {
                self.in_package_data = false;
                self.after_procedure_marker = true;
            }
            _ => {}
        }
        if self.sig == *b"SCEN" {
            self.scen_prev = *sub;
        }
        match sub {
            b"BFCB" => self.in_component_run = true,
            b"BFCE" => self.in_component_run = false,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    fn rec(sig: &[u8; 4], subs: &[(&[u8; 4], Vec<u8>)]) -> Rec {
        Rec {
            sig: *sig,
            form_id: 1,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect(),
        }
    }

    #[test]
    fn finds_formid_subrecords_overrides_and_split_rows() {
        let decoder = Decoder::for_game("fo4").unwrap();
        let scen = rec(b"SCEN", &[(b"TNAM", vec![0; 4]), (b"VNAM", vec![0; 4]), (b"TNAM", vec![1, 0, 0, 0])]);
        assert_eq!(decoder.sites(&scen), [Site { sub: 2, offset: 0, null: Null::None }]);
        let arma = rec(b"ARMA", &[(b"RNAM", vec![1, 0, 0, 0]), (b"BOD2", vec![0; 8]), (b"MODL", vec![2, 0, 0, 0])]);
        assert_eq!(decoder.sites(&arma).iter().map(|s| s.sub).collect::<Vec<_>>(), [0, 2]);
        let lvln = rec(b"LVLN", &[(b"LVLO", vec![0; 12])]);
        assert_eq!(decoder.sites(&lvln), [Site { sub: 0, offset: 4, null: Null::Zero }]);
        let pack = rec(b"PACK", &[(b"CNAM", vec![1, 0, 0, 0]), (b"PKCU", vec![0; 12]), (b"CNAM", vec![1, 0, 0, 0])]);
        assert_eq!(decoder.sites(&pack).iter().map(|s| s.sub).collect::<Vec<_>>(), [0]);
    }
}
