//! Pass E: a normalised `TRec` becomes the record the target plugin stores.
//!
//! - [`encode`]: each subrecord's value written with its target definition, chosen by context (TERM `SNAM`
//!   by position, SCEN `TNAM`, duplicate 4CCs by payload, PACK procedure names, SCEN empty `ANAM` markers,
//!   null TERM looping sounds dropped), clamped/padded to fixed sizes. Sites keep their placeholders.
//! - [`Emitter::bind`]: NPC_ `TPTA` self references, sites bound to the target master list and string
//!   tables, FO4 CK payload limits, the record header → `conv_core::plugin::Rec`.
//!
//! Records are emitted serially in pass-E order: string ids are allocated in that order.

use conv_core::plugin::{Rec, Sig, Sub, FLAG_COMPRESSED, FLAG_DELETED};
use conv_core::strings::{Kind as Table, StringTables};

use crate::default::hand::{self, Field, Leaf, Shape};
use crate::default::{zstring, Kind};
use crate::plan::{fixed_size_for_codec, Def, Defs, RecDefs};
use crate::rec::TRec;
use crate::site::{FormKey, LStr, PluginNames, Site, SiteKind};
use crate::slots::{self, Enc, SchemaFlags, Slot};

#[derive(Clone, Debug)]
pub(crate) enum V {
    None,
    Bytes(Vec<u8>),
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f32),
    Str(String),
    Zstr(Vec<u8>),
    Fk(FormKey),
    List(Vec<V>),
    Struct(Vec<V>),
}

/// `trec`'s subrecords written with the target definitions, sites at their placeholders.
/// `shape_rec` is the signature hand-decoded kinds were read under (the source record's).
pub fn encode(defs: &Defs, source_defs: &Defs, flags: &SchemaFlags, shape_rec: &Sig, trec: &TRec, kinds: &[Kind]) -> (Vec<Sub>, Vec<Site>) {
    encode_with(defs, source_defs, flags, shape_rec, trec, kinds, false)
}

pub fn encode_with(defs: &Defs, source_defs: &Defs, flags: &SchemaFlags, shape_rec: &Sig, trec: &TRec, kinds: &[Kind], legacy_text: bool) -> (Vec<Sub>, Vec<Site>) {
    let slots: Vec<Slot> = slots::walk(defs, flags, &trec.sig, &trec.subs);
    let rec = defs.rec(&trec.sig);
    let (mut subs, mut sites) = (Vec::with_capacity(trec.subs.len()), Vec::new());
    for (k, sub) in trec.subs.iter().enumerate() {
        let out = subs.len() as u32;
        let here: Vec<Site> = trec.sites_in(k).cloned().collect();
        if kinds[k] == Kind::Fitted {
            subs.push(sub.clone());
            sites.extend(here.into_iter().map(|s| Site { sub: out, ..s }));
            continue;
        }
        let value = if legacy_text || kinds[k] != Kind::Str { to_value(source_defs, shape_rec, sub, kinds[k], here.iter()) } else { zstr(&sub.data) };
        let Some(data) = encode_entry(rec, &sub.sig, &slots[k], value, out, &mut sites) else { continue };
        subs.push(Sub { sig: sub.sig, data });
    }
    (subs, sites)
}

fn zstr(d: &[u8]) -> V {
    V::Zstr(d[..d.iter().position(|&b| b == 0).unwrap_or(d.len())].to_vec())
}

pub(crate) fn to_value<'a>(defs: &Defs, rec: &[u8; 4], sub: &Sub, kind: Kind, sites: impl Iterator<Item = &'a Site>) -> V {
    let sites: Vec<&Site> = sites.collect();
    let d = &sub.data;
    let at = |off: usize| sites.binary_search_by_key(&(off as u32), |s| s.off).ok().map(|i| &sites[i].kind);
    let u = |b: &[u8]| b.iter().rev().fold(0u64, |acc, &x| acc << 8 | u64::from(x));
    match kind {
        Kind::Bytes | Kind::Relaid | Kind::Fitted => V::Bytes(d.clone()),
        Kind::None => V::None,
        Kind::Int(w) => {
            let shift = 64 - 8 * u32::from(w);
            V::Int(((u(d) << shift) as i64) >> shift)
        }
        Kind::Uint(_) => V::Uint(u(d)),
        Kind::Float => V::Float(f32::from_le_bytes(d[..4].try_into().unwrap())),
        Kind::Bool => V::Bool(d[0] != 0),
        Kind::Str => V::Str(zstring(d)),
        Kind::LStr => match at(0) {
            Some(SiteKind::LStr(LStr::Text(text))) => V::Str(text.clone()),
            Some(SiteKind::LStr(LStr::Id(id))) => V::Uint(u64::from(*id)),
            _ => unreachable!("an LStr subrecord has its site"),
        },
        Kind::FormId => match at(0) {
            Some(SiteKind::FormRef(key)) => V::Fk(*key),
            _ => unreachable!("a FormId subrecord has its site"),
        },
        Kind::FormIds => V::List(
            (0..d.len() / 4)
                .map(|i| match at(i * 4) {
                    Some(SiteKind::FormRef(key)) => V::Fk(*key),
                    _ => V::None,
                })
                .collect(),
        ),
        Kind::Hand(h) => {
            let leaf = |f: &Field| -> V {
                let b = &d[f.off..f.off + f.width.min(d.len().saturating_sub(f.off))];
                match f.leaf {
                    Leaf::Uint => V::Uint(u(b)),
                    Leaf::Int => V::Int(i64::from(i32::from_le_bytes(b.try_into().unwrap()))),
                    Leaf::Float => V::Float(f32::from_le_bytes(b.try_into().unwrap())),
                    Leaf::Ref => match at(f.off) {
                        Some(SiteKind::FormRef(key)) => V::Fk(*key),
                        _ => V::Uint(0),
                    },
                    Leaf::Raw => V::Bytes(b.to_vec()),
                    Leaf::Zero => V::Bytes(vec![0; f.width]),
                }
            };
            let strukt = |fields: &[Field]| V::Struct(fields.iter().map(leaf).collect());
            match hand::shape(defs, rec, &sub.sig, h, d).expect("a Hand kind has a shape") {
                Shape::One(f) => leaf(&f),
                Shape::List(fields) => V::List(fields.iter().map(leaf).collect()),
                Shape::Struct(fields) => strukt(&fields),
                Shape::Rows(rows) => V::List(rows.iter().map(|r| strukt(r)).collect()),
                Shape::Rdot { objects, trailing } => V::Struct(vec![V::List(objects.iter().map(|r| strukt(r)).collect()), V::List(trailing.iter().map(leaf).collect())]),
            }
        }
    }
}

pub(crate) fn encode_entry(defs: Option<&RecDefs>, sig: &[u8; 4], slot: &Slot, value: V, sub: u32, sites: &mut Vec<Site>) -> Option<Vec<u8>> {
    let def = |i: Option<u16>| i.and_then(|i| defs.map(|r| r.def(i)));
    let first = def(defs.and_then(|r| r.first(sig)));
    let mut out = Vec::new();
    let chosen = match slot.enc {
        Enc::ScenAnamMarker if matches!(&value, V::None) || matches!(&value, V::Bytes(b) if b.is_empty()) => return Some(Vec::new()),
        Enc::PackCnam => {
            return Some(match value {
                V::Bytes(raw) => raw,
                V::None => Vec::new(),
                other => {
                    encode_value(None, &other, sub, &mut out, sites);
                    out
                }
            });
        }
        Enc::PackPnam => {
            let name = match &value {
                V::Bytes(raw) => procedure_name(trim_nul(raw)),
                V::Str(s) => procedure_name(s.as_bytes()),
                V::Zstr(b) => procedure_name(b),
                _ => None,
            };
            if let Some(name) = name {
                return Some([name.as_bytes(), &[0]].concat());
            }
            encode_value(Some("zstring"), &value, sub, &mut out, sites);
            return Some(out);
        }
        Enc::LoopingSound => {
            let check = dup_def(defs, sig, &value);
            if check.is_some_and(|d| d.codec.as_deref() == Some("formid")) && matches!(value, V::None) {
                return None;
            }
            def(slot.enc_def).or(check)
        }
        Enc::ScenTnam { seen_vnam, template, timer } => {
            let pick = if seen_vnam || matches!(value, V::Fk(_)) { template } else { timer };
            def(pick).or(first)
        }
        Enc::DupByPayload => dup_def(defs, sig, &value),
        Enc::Def | Enc::ScenAnamMarker => def(slot.enc_def),
    };
    let var_tail = matches!(sig, b"NVNM" | b"VMAD") || first.is_some_and(Def::has_variable_tail);
    encode_with_def(value, chosen, var_tail, sub, &mut out, sites);
    Some(out)
}

fn encode_with_def(value: V, def: Option<&Def>, var_tail: bool, sub: u32, out: &mut Vec<u8>, sites: &mut Vec<Site>) {
    let codec = def.and_then(Def::codec);
    match value {
        V::Bytes(raw) => {
            if (codec == Some("lstring") || def.is_some_and(|d| d.localized)) && raw.len() == 4 {
                let id = u32::from_le_bytes(raw[..4].try_into().unwrap());
                sites.push(Site { sub, off: 0, kind: SiteKind::LStr(LStr::Id(id)) });
                out.extend_from_slice(&raw);
                return;
            }
            let mut raw = raw;
            if !var_tail && let Some(def) = def {
                let sizes = def.union_sizes();
                if sizes.len() > 1 && sizes.iter().any(|&s| s != sizes[0]) {
                    raw.truncate(*sizes.iter().max().unwrap());
                } else if let Some(n) = def.fixed_size() {
                    raw.resize(n, 0);
                }
            }
            out.extend_from_slice(&raw);
        }
        other => match def.and_then(Def::fixed_size).or_else(|| codec.and_then(fixed_size_for_codec)) {
            Some(n) if matches!(other, V::None) => out.resize(n, 0),
            _ => encode_value(codec, &other, sub, out, sites),
        },
    }
}

fn encode_value(codec: Option<&str>, v: &V, sub: u32, out: &mut Vec<u8>, sites: &mut Vec<Site>) {
    let off = out.len() as u32;
    match v {
        V::None if matches!(codec, Some("formid" | "formid_array")) => out.extend_from_slice(&[0; 4]),
        V::None => {}
        V::Bytes(raw) => out.extend_from_slice(raw),
        V::Int(n) => match codec {
            Some("int8") => out.push(*n as i8 as u8),
            Some("int16") => out.extend_from_slice(&(*n as i16).to_le_bytes()),
            Some("int64") => out.extend_from_slice(&n.to_le_bytes()),
            _ => out.extend_from_slice(&(*n as i32).to_le_bytes()),
        },
        V::Uint(n) => match codec {
            Some("lstring") => {
                sites.push(Site { sub, off, kind: SiteKind::LStr(LStr::Id(*n as u32)) });
                out.extend_from_slice(&(*n as u32).to_le_bytes());
            }
            Some("uint8") => out.push(*n as u8),
            Some("uint16") => out.extend_from_slice(&(*n as u16).to_le_bytes()),
            Some("uint64") => out.extend_from_slice(&n.to_le_bytes()),
            _ => out.extend_from_slice(&(*n as u32).to_le_bytes()),
        },
        V::Float(f) => out.extend_from_slice(&f.to_le_bytes()),
        V::Bool(b) => out.push(u8::from(*b)),
        V::Str(s) if codec == Some("lstring") => {
            sites.push(Site { sub, off, kind: SiteKind::LStr(LStr::Text(s.clone())) });
            out.extend_from_slice(&[0; 4]);
        }
        // A code-page zstring the map moves into an lstring is decoded in the run's legacy code page;
        // the string tables hold `String`s.
        V::Zstr(b) if codec == Some("lstring") => encode_value(codec, &V::Str(zstring(b)), sub, out, sites),
        V::Str(s) => {
            out.extend_from_slice(s.as_bytes());
            out.push(0);
        }
        V::Zstr(b) => {
            out.extend_from_slice(b);
            out.push(0);
        }
        V::Fk(key) => {
            sites.push(Site { sub, off, kind: SiteKind::FormRef(*key) });
            out.extend_from_slice(&(key.local & 0x00FF_FFFF).to_le_bytes());
        }
        V::List(items) => items.iter().for_each(|item| encode_value(codec, item, sub, out, sites)),
        V::Struct(items) => items.iter().for_each(|item| encode_value(None, item, sub, out, sites)),
    }
}

fn dup_def<'a>(defs: Option<&'a RecDefs>, sig: &[u8; 4], value: &V) -> Option<&'a Def> {
    let defs = defs?;
    let first = defs.def(defs.first(sig)?);
    let candidates: Vec<&Def> = match value {
        V::Bytes(raw) => defs.all(sig).map(|(_, d)| d).filter(|d| d.codec.as_deref().and_then(|c| accepts_len(c, raw.len())) != Some(false)).collect(),
        v if fk_shaped(v) => defs.all(sig).map(|(_, d)| d).filter(|d| matches!(d.codec.as_deref(), Some("formid" | "form_id"))).collect(),
        _ => return Some(first),
    };
    Some(if candidates.len() == 1 { candidates[0] } else { first })
}

fn fk_shaped(v: &V) -> bool {
    match v {
        V::Fk(_) => true,
        V::Struct(items) => items.iter().any(fk_shaped),
        _ => false,
    }
}

fn accepts_len(codec: &str, len: usize) -> Option<bool> {
    let token = |t: &str| -> Option<usize> {
        match t {
            "b" | "B" | "x" => Some(1),
            "h" | "H" => Some(2),
            "i" | "I" | "f" => Some(4),
            "q" | "Q" => Some(8),
            _ => t.strip_prefix('s')?.parse().ok(),
        }
    };
    let fixed = match codec {
        "uint8" | "int8" => Some(1),
        "uint16" | "uint16le" | "int16" => Some(2),
        "uint32" | "int32" | "float32" | "formid" => Some(4),
        "uint64" | "int64" => Some(8),
        c => c.strip_prefix("fixed_string:").and_then(|n| n.parse().ok()),
    };
    if let Some(size) = fixed {
        return Some(len == size);
    }
    let (body, rows) = match (codec.strip_prefix("array_struct:"), codec.strip_prefix("struct:")) {
        (Some(b), _) => (b, true),
        (_, Some(b)) => (b, false),
        _ => return None,
    };
    let size: usize = body.split(',').map(str::trim).filter(|t| !t.is_empty()).map(token).sum::<Option<usize>>()?;
    if size == 0 {
        return None;
    }
    Some(if rows { len.is_multiple_of(size) } else { len == size })
}

fn trim_nul(mut b: &[u8]) -> &[u8] {
    while let [rest @ .., 0] = b {
        b = rest;
    }
    b
}

fn procedure_name(b: &[u8]) -> Option<&'static str> {
    Some(match b {
        b"Trav" | b"Travel" => "Travel",
        b"Sand" | b"Sandbox" => "Sandbox",
        b"Foll" | b"Follow" => "Follow",
        b"Wait" => "Wait",
        b"Patr" | b"Patrol" => "Patrol",
        b"Sit" => "Sit",
        b"UseW" | b"UseWeapon" => "UseWeapon",
        b"Rang" | b"Range" => "Range",
        b"Unlo" | b"UnlockDoors" => "UnlockDoors",
        b"Acti" | b"Activate" => "Activate",
        b"Find" => "Find",
        b"Esco" | b"Escort" => "Escort",
        b"Hold" | b"HoldPosition" => "HoldPosition",
        b"Slee" | b"Sleep" => "Sleep",
        b"Guar" | b"Guard" => "Guard",
        b"Eat" => "Eat",
        b"Say" | b"ForceGreet" => "ForceGreet",
        b"Flee" => "Flee",
        b"Head" | b"Headtrack" => "Headtrack",
        b"Orbi" | b"Orbit" => "Orbit",
        b"UseI" | b"UseIdleMarker" => "UseIdleMarker",
        _ => return None,
    })
}

pub struct Emitter {
    target_game: String,
    masters: Vec<String>,
    own_index: u32,
    pub strings: Option<StringTables>,
}

impl Emitter {
    pub fn new(target_game: &str, masters: &[String], strings: Option<StringTables>) -> Self {
        Emitter {
            target_game: target_game.to_string(),
            masters: masters.to_vec(),
            own_index: (masters.len() & 0xFF) as u32,
            strings,
        }
    }

    pub fn emit(&mut self, defs: &Defs, source_defs: &Defs, flags: &SchemaFlags, names: &PluginNames, shape_rec: &Sig, trec: &TRec, kinds: &[Kind]) -> Rec {
        let (subs, sites) = encode(defs, source_defs, flags, shape_rec, trec, kinds);
        self.bind(names, trec, subs, &sites)
    }

    pub fn raw(&self, names: &PluginNames, key: FormKey) -> u32 {
        let local = key.local & 0x00FF_FFFF;
        if local == 0 {
            return 0;
        }
        let name = names.name(key.plugin);
        let index = self.masters.iter().rposition(|master| master.eq_ignore_ascii_case(name)).map_or(self.own_index, |i| i as u32);
        index << 24 | local
    }

    pub fn bind(&mut self, names: &PluginNames, head: &TRec, mut subs: Vec<Sub>, sites: &[Site]) -> Rec {
        let fo4 = self.target_game == "fo4";
        // Inline lstrings change their subrecord's length: bind every site at its placeholder first.
        let mut inline: Vec<(usize, Vec<u8>)> = Vec::new();
        for site in sites {
            let (j, off) = (site.sub as usize, site.off as usize);
            let bytes = match &site.kind {
                SiteKind::FormRef(key) => self.raw(names, *key),
                SiteKind::LStr(text) => {
                    let table = Table::for_field(&head.sig, &subs[j].sig);
                    match (&mut self.strings, text) {
                        (Some(strings), LStr::Text(text)) => strings.id_for_text(text, table).unwrap_or_else(|| strings.allocate(text, table)),
                        (Some(strings), LStr::Id(id)) if strings.has_id(*id, table) => *id,
                        (Some(strings), LStr::Id(id)) => {
                            let placeholder = format!("LOC_{id:08X}");
                            strings.id_for_text(&placeholder, table).unwrap_or_else(|| strings.allocate(&placeholder, table))
                        }
                        (None, text) => {
                            let text = match text {
                                LStr::Text(text) => text.clone(),
                                LStr::Id(id) => format!("LOC_{id:08X}"),
                            };
                            inline.push((j, [text.as_bytes(), &[0]].concat()));
                            continue;
                        }
                    }
                }
            };
            let data = &mut subs[j].data;
            if data.len() < off + 4 {
                data.resize(off + 4, 0);
            }
            data[off..off + 4].copy_from_slice(&bytes.to_le_bytes());
        }
        for (j, text) in inline {
            subs[j].data = text;
        }
        let form_id = self.raw(names, head.key);
        if head.sig == *b"NPC_" && head.key.local != 0 {
            redirect_tpta_self_refs(&mut subs, self.own_index << 24 | (head.key.local & 0x00FF_FFFF));
        }
        if fo4 {
            ck_payload_limits(&head.sig, &mut subs);
            // A deleted record is a bare header (the CK's form; xEdit rejects a deleted record that keeps its EDID).
            if head.flags & FLAG_DELETED != 0 {
                subs.clear();
            }
        }
        let compressed = if fo4 && matches!(&head.sig, b"CELL" | b"LAND") { FLAG_COMPRESSED } else { 0 };
        Rec {
            sig: head.sig,
            form_id,
            flags: head.flags | compressed,
            version_control: 0,
            form_version: match self.target_game.as_str() {
                "fo4" => 131,
                "starfield" => 581,
                _ => head.form_version,
            },
            version2: 0,
            subs,
        }
    }
}

fn redirect_tpta_self_refs(subs: &mut [Sub], self_raw: u32) {
    let first4 = |d: &[u8]| d.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let template = subs.iter().find(|s| s.sig == *b"TPLT").and_then(|s| first4(&s.data)).filter(|raw| *raw != 0 && *raw != self_raw).unwrap_or(0);
    for sub in subs.iter_mut().filter(|s| s.sig == *b"TPTA") {
        for chunk in sub.data.chunks_exact_mut(4) {
            if u32::from_le_bytes((&*chunk).try_into().unwrap()) == self_raw {
                chunk.copy_from_slice(&template.to_le_bytes());
            }
        }
    }
}

fn ck_payload_limits(rec: &Sig, subs: &mut Vec<Sub>) {
    let truncate = |subs: &mut [Sub], sig: &Sig, max: usize| subs.iter_mut().filter(|s| s.sig == *sig).for_each(|s| s.data.truncate(max));
    match rec {
        b"SCEN" => {
            for j in 0..subs.len() {
                let prev = j.checked_sub(1).map(|p| subs[p].sig);
                let cut = match (prev.as_ref(), &subs[j].sig) {
                    (_, b"DATA") => Some(4),
                    (Some(b"WNAM"), b"FNAM") | (Some(b"PNAM" | b"SNAM"), b"SCQS") => Some(2),
                    _ => None,
                };
                if let Some(max) = cut {
                    subs[j].data.truncate(max);
                }
            }
        }
        b"FURN" => {
            subs.retain(|s| s.sig != *b"WBDT" || !s.data.is_empty());
            for s in subs.iter_mut().filter(|s| s.sig == *b"WBDT") {
                let legacy_tail = s.data.first() == Some(&0) && s.data.get(1) == Some(&u8::MAX);
                s.data.truncate(if legacy_tail { 2 } else { 1 });
            }
            const ROW: usize = 24;
            if subs.iter().any(|s| s.sig == *b"WBDT" && s.data.len() == 1) {
                for s in subs.iter_mut().filter(|s| s.sig == *b"SNAM" && !s.data.is_empty() && s.data.len() % ROW == 0) {
                    s.data.chunks_exact_mut(ROW).for_each(|row| row[ROW - 3..].fill(u8::MAX));
                }
            }
        }
        b"TERM" => {
            subs.retain(|s| s.sig != *b"WBDT" || !s.data.is_empty());
            truncate(subs, b"WBDT", 1);
        }
        b"MOVT" => truncate(subs, b"SPED", 112),
        _ => {}
    }
}

/// The quest a DIAL/DLBR/SCEN is placed under (the last non-null `QSTI`, then `QNAM`; `QNAM`; `PNAM`), read
/// from the emitted record.
pub fn quest_parent(rec: &Rec) -> Option<u32> {
    let parents: &[&Sig] = match &rec.sig {
        b"DIAL" => &[b"QSTI", b"QNAM"],
        b"DLBR" => &[b"QNAM"],
        b"SCEN" => &[b"PNAM"],
        _ => return None,
    };
    parents.iter().find_map(|p| {
        rec.subs.iter().rev().find(|s| s.sig == **p && s.data.len() >= 4).map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())).filter(|id| *id != 0)
    })
}

pub fn set_quest_parent(rec: &mut Rec, quest: u32) {
    let (sig, after): (Sig, &[&Sig]) = match &rec.sig {
        b"DIAL" => (*b"QNAM", &[b"EDID", b"FULL", b"PNAM", b"BNAM"]),
        b"SCEN" => (*b"PNAM", &[b"ANAM"]),
        _ => return,
    };
    rec.subs.retain(|s| s.sig != *b"QSTI");
    let data = quest.to_le_bytes().to_vec();
    if let Some(sub) = rec.subs.iter_mut().rev().find(|s| s.sig == sig && s.data.len() >= 4) {
        sub.data = data;
        return;
    }
    let at = rec.subs.iter().rposition(|s| after.contains(&&s.sig)).map_or(0, |i| i + 1);
    rec.subs.insert(at, conv_core::plugin::Sub { sig, data });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Warning;

    fn names() -> PluginNames {
        let mut n = PluginNames::default();
        for p in ["Out.esm", "Fallout4.esm", "DLCRobot.esm"] {
            n.intern(p);
        }
        n
    }

    fn trec(sig: &Sig, key: FormKey, subs: Vec<Sub>, sites: Vec<Site>) -> TRec {
        TRec { sig: *sig, key, flags: 0, version_control: 7, form_version: 68, version2: 3, subs, sites, warnings: Vec::<Warning>::new() }
    }

    fn sub(sig: &Sig, data: &[u8]) -> Sub {
        Sub { sig: *sig, data: data.to_vec() }
    }

    fn tables(rows: Vec<(u32, &str)>) -> StringTables {
        let langs = ["de", "en"].map(|l| (l.to_string(), rows.iter().map(|(i, t)| (*i, t.to_string())).collect()));
        StringTables::new("en", langs, rows.iter().map(|(i, _)| (*i, Table::Strings)))
    }

    #[test]
    fn binds_masters_strings_header_and_tpta() {
        let n = names();
        let own = FormKey { plugin: 0, local: 0x00_1234 };
        let fo4 = FormKey { plugin: 1, local: 0x00_0014 };
        let robot = FormKey { plugin: 2, local: 0x00_0BAD };
        let site = |sub, off, kind| Site { sub, off, kind };
        let rec = trec(
            b"NPC_",
            own,
            vec![sub(b"FULL", &[0; 4]), sub(b"SHRT", &[0; 4]), sub(b"TPLT", &[0; 4]), sub(b"TPTA", &[0; 12]), sub(b"DESC", &[9, 0, 0, 0])],
            vec![
                site(0, 0, SiteKind::LStr(LStr::Text("Knife".into()))),
                site(1, 0, SiteKind::LStr(LStr::Text("New".into()))),
                site(2, 0, SiteKind::FormRef(robot)),
                site(3, 0, SiteKind::FormRef(own)),
                site(3, 4, SiteKind::FormRef(fo4)),
                site(4, 0, SiteKind::LStr(LStr::Id(9))),
            ],
        );
        let mut e = Emitter::new("fo4", &["Fallout4.esm".into(), "DLCRobot.esm".into()], Some(tables(vec![(1, "x"), (2, "Knife"), (4, "y")])));
        let out = e.bind(&n, &rec, rec.subs.clone(), &rec.sites);
        assert_eq!(out.form_id, 0x02_001234);
        assert_eq!((out.version_control, out.form_version, out.version2), (0, 131, 0));
        assert_eq!(out.subs[0].data, 2u32.to_le_bytes(), "existing text keeps its id");
        assert_eq!(out.subs[1].data, 3u32.to_le_bytes(), "new text takes the lowest free id");
        assert_eq!(out.subs[2].data, 0x01_000BADu32.to_le_bytes());
        assert_eq!(out.subs[3].data, [0x01_000BADu32.to_le_bytes(), 0x00_000014u32.to_le_bytes(), [0; 4]].concat(), "self reference → TPLT");
        assert_eq!(out.subs[4].data, 5u32.to_le_bytes(), "unknown source id → LOC_ placeholder, next free id");
        let strings = e.strings.as_ref().unwrap();
        assert_eq!(strings.get("en", 5), Some("LOC_00000009"));
        assert_eq!(strings.kind(5), Some(Table::DlStrings));

        let mut unloc = Emitter::new("fo4", &[], None);
        let out = unloc.bind(&n, &rec, rec.subs.clone(), &rec.sites);
        assert_eq!(out.subs[0].data, b"Knife\0");
        assert_eq!(out.subs[4].data, b"LOC_00000009\0");
        assert_eq!(out.subs[2].data, 0x00_000BADu32.to_le_bytes(), "an unknown master is the plugin itself");
    }

    #[test]
    fn ck_limits_and_compressed_cells() {
        let n = names();
        let key = FormKey { plugin: 0, local: 1 };
        let mut e = Emitter::new("fo4", &[], None);
        let term = trec(b"TERM", key, vec![sub(b"WBDT", &[]), sub(b"WBDT", &[1, 2, 3])], Vec::new());
        assert_eq!(e.bind(&n, &term, term.subs.clone(), &[]).subs, [sub(b"WBDT", &[1])]);
        let scen = trec(b"SCEN", key, vec![sub(b"DATA", &[1; 8]), sub(b"WNAM", &[0; 4]), sub(b"FNAM", &[2; 4])], Vec::new());
        let out = e.bind(&n, &scen, scen.subs.clone(), &[]);
        assert_eq!((out.subs[0].data.len(), out.subs[2].data.len()), (4, 2));
        let cell = trec(b"CELL", key, Vec::new(), Vec::new());
        assert_eq!(e.bind(&n, &cell, Vec::new(), &[]).flags, FLAG_COMPRESSED);
        let mut deleted = trec(b"VTYP", key, vec![sub(b"EDID", b"V\0"), sub(b"DNAM", &[1])], Vec::new());
        deleted.flags = FLAG_DELETED;
        assert!(e.bind(&n, &deleted, deleted.subs.clone(), &[]).subs.is_empty(), "a deleted record is a bare header");
    }

    #[test]
    fn code_page_zstrings_keep_their_bytes() {
        let defs = Defs::for_game("fo4").unwrap();
        let flags = SchemaFlags::of(&defs);
        let rec = trec(b"WEAP", FormKey { plugin: 0, local: 1 }, vec![sub(b"EDID", b"Caf\xe9\0")], Vec::new());
        let (subs, _) = encode(&defs, &defs, &flags, b"WEAP", &rec, &[Kind::Str]);
        assert_eq!(subs[0].data, b"Caf\xe9\0");
    }
}
