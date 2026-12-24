//! The order kernel's step gate: for every record that reached normalise, the normalise-input row (`class_a`,
//! or `target_hook` where the pair has no class A step) becomes a `TRec` plus kinds and runs through
//! [`Kernel::normalize`] with the source record's definition. The result must equal the `normalize` row, and
//! every kept record normalised again target-only must not change.
//!
//! Kinds: a dump row is bytes plus sites. An input subrecord whose dump equals one of the source record's
//! decoded subrecords (same signature, in order, FormRef values masked) takes that subrecord's true bytes and
//! kind. Any other (built or rewritten by a pre/map/post rule) takes the kind its target definition and sites
//! imply ([`inferred_kind`]).

use conv_core::error::ConversionError;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::emit::{encode_entry, to_value};
use super::gate::{delta, render, show, source_raw_id, GateReport};
use super::load::{parse_row, Capture, DumpSite, Lines, StepRow};
use crate::default::{Decoded, Decoder, Kind};
use crate::order::{Kernel, Normalized};
use crate::plan::Def;
use crate::rec::TRec;
use crate::site::{LStr, PluginNames, Site, SiteKind};
use crate::slots::{self, Hand, SchemaFlags};
use crate::world::World;

pub(crate) type Masked = (Vec<u8>, Vec<(char, u32, String)>);

pub(crate) fn masked(data: &[u8], sites: &[&DumpSite]) -> Masked {
    let mut data = data.to_vec();
    let mut out = Vec::with_capacity(sites.len());
    // A null FormRef carries no site on one side and an empty one on the other: same bytes.
    for s in sites.iter().filter(|s| !(s.kind == 'f' && s.value.is_empty())) {
        if s.kind == 'f' {
            let off = s.off as usize;
            if off + 4 <= data.len() {
                data[off..off + 4].fill(0);
            }
        }
        out.push((s.kind, s.off, if s.kind == 'f' { String::new() } else { s.value.clone() }));
    }
    (data, out)
}

pub(crate) fn sites_of(sites: &[DumpSite], j: usize) -> Vec<&DumpSite> {
    sites.iter().filter(|s| s.sub as usize == j).collect()
}

pub(crate) fn masked_subs(subs: &[conv_core::plugin::Sub], sites: &[DumpSite]) -> Vec<Masked> {
    subs.iter().enumerate().map(|(j, s)| masked(&s.data, &sites_of(sites, j))).collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Decoded,
    DecodedTarget,
    Inferred,
}

fn inferred_kind(def: Option<&Def>, data: &[u8], sites: &[&DumpSite]) -> Kind {
    if data.len() == 4 && sites.iter().any(|s| s.off == 0 && matches!(s.kind, 't' | 'i')) {
        return Kind::LStr;
    }
    let codec = def.and_then(Def::codec).unwrap_or("");
    let fixed = |w: usize| data.len() == w;
    match codec {
        "formid" if fixed(4) && sites.iter().any(|s| s.kind == 'f' && s.off == 0) => Kind::FormId,
        // A hook's `Uint` null reference (a null FormID dumps an empty FormRef site).
        "formid" if fixed(4) && data == [0; 4] => Kind::Uint(4),
        "formid_array" if data.len().is_multiple_of(4) => Kind::FormIds,
        "uint8" if fixed(1) => Kind::Uint(1),
        "uint16" if fixed(2) => Kind::Uint(2),
        "uint32" if fixed(4) => Kind::Uint(4),
        "uint64" if fixed(8) => Kind::Uint(8),
        "int8" if fixed(1) => Kind::Int(1),
        "int16" if fixed(2) => Kind::Int(2),
        "int32" if fixed(4) => Kind::Int(4),
        "int64" if fixed(8) => Kind::Int(8),
        "float32" if fixed(4) => Kind::Float,
        "bool" if fixed(1) => Kind::Bool,
        "zstring" if data.last() == Some(&0) => Kind::Str,
        // A hook's `Bool` under a union def (PACK package data): the dump writes one byte.
        "" if data.len() == 1 && def.is_some_and(|d| !d.variants.is_empty()) => Kind::Bool,
        _ if sites.iter().any(|s| s.kind == 'f') => Kind::Fitted,
        _ => Kind::Bytes,
    }
}

/// A rule-built struct as the dump wrote it (each scalar widened to 4 bytes, in field order) laid back
/// out at the target definition's widths, as the rule's own `Fitted` value would be. Each widened site
/// offset maps to its field's offset.
fn relay_widened(def: Option<&Def>, data: &[u8]) -> Option<(Vec<u8>, Vec<(u32, u32)>)> {
    let def = def.filter(|d| d.codec.as_deref().is_some_and(|c| c.starts_with("struct:")))?;
    let fields = &def.field_defs;
    let widths: Vec<usize> = fields.iter().map(|f| f.codec().and_then(crate::default::value::fixed_size).filter(|w| (1..=4).contains(w))).collect::<Option<_>>()?;
    if widths.is_empty() || data.len() != 4 * widths.len() || widths.iter().sum::<usize>() == data.len() {
        return None;
    }
    let (mut out, mut moved) = (Vec::new(), Vec::new());
    for (i, w) in widths.iter().enumerate() {
        moved.push(((4 * i) as u32, out.len() as u32));
        out.extend_from_slice(&data[4 * i..4 * i + w]);
    }
    Some((out, moved))
}

pub fn render_with(names: &PluginNames, site: &Site) -> DumpSite {
    let (kind, value) = match &site.kind {
        SiteKind::FormRef(key) => ('f', names.render(*key)),
        SiteKind::LStr(LStr::Text(text)) => ('t', text.clone()),
        SiteKind::LStr(LStr::Id(id)) => ('i', id.to_string()),
    };
    DumpSite { kind, sub: site.sub, off: site.off, value }
}

fn dump_site(names: &mut PluginNames, s: &DumpSite, sub: u32) -> Option<Site> {
    let kind = match s.kind {
        'f' => SiteKind::FormRef(names.parse(&s.value)?),
        't' => SiteKind::LStr(LStr::Text(s.value.clone())),
        'i' => SiteKind::LStr(LStr::Id(s.value.parse().ok()?)),
        _ => return None,
    };
    Some(Site { sub, off: s.off, kind })
}

fn decoded_dump(world: &World, d: &Decoded) -> Vec<Option<Masked>> {
    let defs = world.source_defs.rec(&d.trec.sig);
    (0..d.trec.subs.len())
        .map(|k| {
            let sub = &d.trec.subs[k];
            let value = to_value(&world.source_defs, &d.trec.sig, sub, d.kinds[k], d.trec.sites_in(k));
            let mut sites = Vec::new();
            let data = encode_entry(defs, &sub.sig, &d.slots[d.origin[k]], value, 0, &mut sites)?;
            let dumped: Vec<DumpSite> = sites.iter().map(|s| render(world, s)).collect();
            Some(masked(&data, &dumped.iter().collect::<Vec<_>>()))
        })
        .collect()
}

pub fn kernel_input(world: &World, names: &mut PluginNames, tflags: &SchemaFlags, d: &Decoded, input: &StepRow, origins: &mut Vec<Origin>) -> (TRec, Vec<Kind>) {
    input_in(world, &world.target_defs, names, tflags, d, input, origins)
}

pub(crate) fn input_in(world: &World, defs: &crate::plan::Defs, names: &mut PluginNames, tflags: &SchemaFlags, d: &Decoded, input: &StepRow, origins: &mut Vec<Origin>) -> (TRec, Vec<Kind>) {
    let mine = decoded_dump(world, d);
    let tslots = slots::walk(defs, tflags, &input.sig.as_bytes().try_into().unwrap_or(*b"    "), &input.subs);
    let trecs = defs.rec(&input.sig.as_bytes().try_into().unwrap_or(*b"    "));
    let mut used = vec![false; mine.len()];
    let mut trec = TRec { sig: d.trec.sig, key: d.trec.key, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new(), ..d.trec.clone() };
    trec.sig.copy_from_slice(&input.sig.as_bytes()[..4]);
    let mut kinds = Vec::with_capacity(input.subs.len());
    for (j, sub) in input.subs.iter().enumerate() {
        let row_sites = sites_of(&input.sites, j);
        let want = masked(&sub.data, &row_sites);
        // Equal in the source schema's dump form, or in the target's at this position (the encoder clamps bytes to
        // the target's fixed size).
        let as_target = |k: usize| -> Option<Masked> {
            let s = &d.trec.subs[k];
            let value = to_value(&world.source_defs, &d.trec.sig, s, d.kinds[k], d.trec.sites_in(k));
            let mut sites = Vec::new();
            let data = encode_entry(trecs, &s.sig, &tslots[j], value, 0, &mut sites)?;
            let dumped: Vec<DumpSite> = sites.iter().map(|x| render_with(names, x)).collect();
            Some(masked(&data, &dumped.iter().collect::<Vec<_>>()))
        };
        let same = (0..mine.len()).find(|&k| !used[k] && d.trec.subs[k].sig == sub.sig && mine[k].as_ref() == Some(&want));
        let hit = same.map(|k| (k, Origin::Decoded)).or_else(|| (0..mine.len()).find(|&k| !used[k] && d.trec.subs[k].sig == sub.sig && as_target(k).as_ref() == Some(&want)).map(|k| (k, Origin::DecodedTarget)));
        let out = j as u32;
        if let Some((k, origin)) = hit {
            used[k] = true;
            let mut row_refs = row_sites.iter().filter(|s| s.kind == 'f');
            for s in d.trec.sites_in(k) {
                let kind = match (&s.kind, row_refs.next()) {
                    (SiteKind::FormRef(_), Some(r)) => names.parse(&r.value).map_or(s.kind.clone(), SiteKind::FormRef),
                    _ => s.kind.clone(),
                };
                trec.sites.push(Site { sub: out, off: s.off, kind });
            }
            trec.subs.push(d.trec.subs[k].clone());
            // The map renamed LVLC's `creature` to LVLN's `npc` without changing the bytes.
            kinds.push(if d.kinds[k] == Kind::Hand(Hand::LvlcLvlo) && trec.sig == *b"LVLN" { Kind::Hand(Hand::LvlnLvlo) } else { d.kinds[k] });
            origins.push(origin);
        } else {
            let def = trecs.and_then(|r| tslots[j].enc_def.or_else(|| r.first(&sub.sig)).map(|i| r.def(i)));
            if let Some((data, moved)) = relay_widened(def, &sub.data) {
                let at = |off: u32| moved.iter().find(|(w, _)| *w == off).map(|(_, o)| *o);
                trec.sites.extend(row_sites.iter().filter_map(|s| Some(Site { off: at(s.off)?, ..dump_site(names, s, out)? })));
                trec.subs.push(conv_core::plugin::Sub { sig: sub.sig, data });
                kinds.push(Kind::Fitted);
                origins.push(Origin::Inferred);
                continue;
            }
            // The slot walk takes the first def of a signature; a later def may be the one that fits.
            let others = trecs.into_iter().flat_map(|r| r.all(&sub.sig).map(|(_, d)| d));
            let kind = std::iter::once(def).chain(others.map(Some)).map(|d| inferred_kind(d, &sub.data, &row_sites)).find(|k| *k != Kind::Bytes).unwrap_or(Kind::Bytes);
            trec.sites.extend(row_sites.iter().filter_map(|s| dump_site(names, s, out)));
            trec.subs.push(conv_core::plugin::Sub { sig: sub.sig, data: sub.data.clone() });
            kinds.push(kind);
            origins.push(Origin::Inferred);
        }
    }
    (trec, kinds)
}

pub fn dump_of(world: &World, names: &PluginNames, tflags: &SchemaFlags, shape_rec: &[u8; 4], trec: &TRec, kinds: &[Kind]) -> (Vec<conv_core::plugin::Sub>, Vec<DumpSite>) {
    let (subs, sites) = crate::emit::encode_with(&world.target_defs, &world.source_defs, tflags, shape_rec, trec, kinds, true);
    (subs, sites.iter().map(|s| render_with(names, s)).collect())
}

struct Checked {
    i: u64,
    src: String,
    found: Vec<(String, String)>,
    info: Vec<(String, u64)>,
}

struct Ctx<'w> {
    world: &'w World,
    decoder: Decoder,
    kernel: Kernel,
    target_only: Kernel,
    tflags: SchemaFlags,
}

impl<'w> Ctx<'w> {
    fn new(world: &'w World) -> Self {
        Ctx {
            world,
            decoder: Decoder::new(world),
            kernel: Kernel::new(world.target_defs.clone(), Some(world.source_defs.clone()), &world.names),
            target_only: Kernel::new(world.target_defs.clone(), None, &world.names),
            tflags: SchemaFlags::of(&world.target_defs),
        }
    }
}

fn check(cx: &Ctx<'_>, input: &StepRow, norm: Option<&StepRow>, explain: Option<&mut String>) -> Checked {
    let world = cx.world;
    let mut c = Checked { i: input.i, src: input.src.clone(), found: Vec::new(), info: Vec::new() };
    let Some(rec) = source_raw_id(world, &input.src).and_then(|raw| world.source.read(raw)) else {
        c.found.push(("lookup: source record".into(), input.sig.clone()));
        return c;
    };
    let decoded = cx.decoder.decode(world, &rec);
    let mut origins = Vec::new();
    let mut names = world.names.clone();
    let (mut trec, mut kinds) = kernel_input(world, &mut names, &cx.tflags, &decoded, input, &mut origins);
    let inferred = origins.iter().filter(|o| **o == Origin::Inferred).count() as u64;
    if inferred > 0 {
        c.info.push(("input subrecords with an inferred kind (rule-written)".into(), inferred));
    }
    let before = (trec.clone(), kinds.clone());
    let verdict = cx.kernel.normalize(Some(&rec.sig), &mut trec, &mut kinds);
    let rec_name = input.sig.clone();
    let mut explain = explain;
    if let Some(out) = explain.as_deref_mut() {
        out.push_str(&format!("i{} {} {} (source {})\n  input:\n", input.i, input.src, input.sig, show(&rec.sig)));
        for (j, s) in before.0.subs.iter().enumerate() {
            let o = match origins[j] { Origin::Decoded => "dec", Origin::DecodedTarget => "dec-t", Origin::Inferred => "inf" };
            out.push_str(&format!("    #{j} {} {o} {:?} {} {:?}\n", show(&s.sig), before.1[j], hex::encode(&s.data), before.0.sites_in(j).map(|s| (s.off, &s.kind)).collect::<Vec<_>>()));
        }
    }
    let Some(norm) = norm else {
        if let Some(out) = explain.as_deref_mut() {
            out.push_str(&format!("  kernel ({verdict:?}, no normalise row):
"));
            for (j, s) in trec.subs.iter().enumerate() {
                out.push_str(&format!("    #{j} {} {:?} {}
", show(&s.sig), kinds[j], hex::encode(&s.data)));
            }
        }
        match verdict {
            Normalized::Drop(_) => c.info.push(("records dropped by normalise (as the baseline)".into(), 1)),
            Normalized::Keep => c.found.push(("record kept, baseline dropped it".into(), rec_name)),
        }
        return c;
    };
    if let Normalized::Drop(reason) = verdict {
        c.found.push((format!("record dropped ({reason}), baseline kept it"), rec_name));
        return c;
    }
    let (subs, sites) = dump_of(world, &names, &cx.tflags, &rec.sig, &trec, &kinds);
    let (mine, theirs) = (masked_subs(&subs, &sites), masked_subs(&norm.subs, &norm.sites));
    if let Some(out) = explain.as_deref_mut() {
        out.push_str("  kernel:\n");
        for (j, s) in trec.subs.iter().enumerate() {
            out.push_str(&format!("    #{j} {} {:?} {}\n", show(&s.sig), kinds[j], hex::encode(&s.data)));
        }
        out.push_str("  mine:\n");
        for (j, s) in subs.iter().enumerate() {
            out.push_str(&format!("    #{j} {} {} {:?}\n", show(&s.sig), hex::encode(&mine[j].0), mine[j].1));
        }
        out.push_str("  baseline:\n");
        for (j, s) in norm.subs.iter().enumerate() {
            out.push_str(&format!("    #{j} {} {} {:?}\n", show(&s.sig), hex::encode(&theirs[j].0), theirs[j].1));
        }
        out.push_str(&format!("  warnings mine {:?} baseline {:?}\n", trec.warnings.iter().map(ToString::to_string).collect::<Vec<_>>(), norm.rwarn));
    }
    let sigs_mine: Vec<_> = subs.iter().map(|s| s.sig).collect();
    let sigs_theirs: Vec<_> = norm.subs.iter().map(|s| s.sig).collect();
    if input.mode.is_some() && sigs_mine != sigs_theirs && let Some(pairs) = xdi_split(&sigs_mine, &sigs_theirs) {
        // The tail's normalise row is after the XDI player-INFO split: the NPC INFO lost the
        // player response's RNAM/GNAM/conditions. Compare what it kept.
        c.info.push(("tail INFO rows after the XDI player split (kept subrecords compared)".into(), 1));
        for (a, b) in pairs {
            if mine[a] != theirs[b] {
                c.found.push((format!("value {:?}", kinds[a]), format!("{rec_name}.{}", show(&subs[a].sig))));
            }
        }
    } else if rec.sig == *b"TERM" && !sigs_mine.contains(b"XMRK") && sigs_theirs.iter().filter(|s| **s == *b"SNAM").count() == sigs_mine.iter().filter(|s| **s == *b"SNAM").count() + 1 && sigs_theirs.iter().filter(|s| **s != *b"SNAM").eq(sigs_mine.iter().filter(|s| **s != *b"SNAM")) {
        c.found.push(("delta:term marker parameters without XMRK dropped (baseline: kept by pass F, dropped at encode)".into(), format!("{rec_name}.SNAM")));
    } else if let Some(delta) = kept_delta(&input.sig, &sigs_mine, &sigs_theirs) {
        c.found.push((delta.into(), rec_name.clone()));
    } else if sigs_mine != sigs_theirs && let Some(delta) = order_delta(&decoded, &rec, &sigs_mine, &sigs_theirs) {
        c.found.push((delta.into(), rec_name.clone()));
    } else if sigs_mine != sigs_theirs {
        let at = sigs_mine.iter().zip(&sigs_theirs).position(|(a, b)| a != b).unwrap_or(sigs_mine.len().min(sigs_theirs.len()));
        let what = |v: &[[u8; 4]]| v.get(at).map_or("end".to_string(), show);
        c.found.push((format!("order: {} vs baseline {}", what(&sigs_mine), what(&sigs_theirs)), format!("{rec_name}@{}", what(&sigs_theirs))));
    } else {
        for (j, (a, b)) in mine.iter().zip(&theirs).enumerate() {
            if a != b {
                if subs[j].sig == *b"RDOT" && norm.subs[j].data.is_empty() && origins.contains(&Origin::Inferred) {
                    c.found.push(("delta:regn-rdot hook rows kept (baseline: FO4 field names unmatched, 0 bytes)".into(), format!("{rec_name}.RDOT")));
                    continue;
                }
                c.found.push((value_cause(&decoded, &rec, &trec, &kinds, j, &before, &origins), format!("{rec_name}.{}", show(&subs[j].sig))));
            }
        }
    }
    let mut want = input.rwarn.clone();
    for w in &trec.warnings {
        let w = w.to_string();
        if !want.contains(&w) {
            want.push(w);
        }
    }
    if want != norm.rwarn {
        c.found.push(("record warnings".into(), rec_name.clone()));
    }
    c.info.push(("subrecords compared".into(), subs.len() as u64));

    {
        let name = "idempotence: target-only";
        let (mut again, mut again_kinds) = (trec.clone(), kinds.clone());
        let verdict = cx.target_only.normalize(None, &mut again, &mut again_kinds);
        let changed = match verdict {
            Normalized::Drop(_) => Some("dropped".to_string()),
            Normalized::Keep if again.subs.iter().map(|s| s.sig).ne(trec.subs.iter().map(|s| s.sig)) => Some("order".to_string()),
            Normalized::Keep => (0..trec.subs.len()).find(|&j| again.subs[j] != trec.subs[j] || again_kinds[j] != kinds[j] || again.sites_in(j).ne(trec.sites_in(j))).map(|j| show(&trec.subs[j].sig)),
        };
        if let (Some(_), Some(out)) = (&changed, explain.as_deref_mut()) {
            out.push_str(&format!("  {name}:
"));
            for (j, s) in again.subs.iter().enumerate() {
                out.push_str(&format!("    #{j} {} {:?} {}
", show(&s.sig), again_kinds[j], hex::encode(&s.data)));
            }
        }
        if let Some(what) = changed {
            c.found.push((format!("{name} changed the record"), format!("{rec_name}.{what}")));
        }
    }
    c
}

fn order_delta(d: &Decoded, rec: &conv_core::plugin::Rec, mine: &[[u8; 4]], theirs: &[[u8; 4]]) -> Option<&'static str> {
    let kept: Vec<([u8; 4], &'static str)> = (0..d.trec.subs.len()).filter_map(|k| Some((d.trec.subs[k].sig, delta(d.kinds[k], &rec.subs[d.origin[k]].data)?))).collect();
    let (sigs, first): (Vec<[u8; 4]>, &str) = (kept.iter().map(|(s, _)| *s).collect(), kept.first()?.1);
    let strip = |v: &[[u8; 4]]| -> Vec<[u8; 4]> { v.iter().filter(|s| !sigs.contains(s)).copied().collect() };
    (strip(mine) == strip(theirs)).then_some(first)
}

fn kept_delta(rec: &str, mine: &[[u8; 4]], theirs: &[[u8; 4]]) -> Option<&'static str> {
    let (kept, label): (&[&[u8; 4]], _) = match rec {
        "ARMA" => (&[b"BSMB", b"BSMS"], "delta:arma-sculpt keeps every bone row (baseline kept the first per BSMP)"),
        "REFR" | "ACHR" => (&[b"INAM"], "delta:patrol null INAM kept (baseline dropped it)"),
        "CELL" => (&[b"LTMP"], "delta:cell null LTMP kept like the CK (baseline dropped it)"),
        _ => return None,
    };
    if mine.len() <= theirs.len() {
        return None;
    }
    let mut b = 0;
    for sig in mine {
        if theirs.get(b) == Some(sig) {
            b += 1;
        } else if !kept.contains(&sig) {
            return None;
        }
    }
    (b == theirs.len()).then_some(label)
}

fn xdi_split(mine: &[[u8; 4]], theirs: &[[u8; 4]]) -> Option<Vec<(usize, usize)>> {
    let mut pairs = Vec::new();
    let mut b = 0;
    for (a, sig) in mine.iter().enumerate() {
        if theirs.get(b) == Some(sig) {
            pairs.push((a, b));
            b += 1;
        } else if !matches!(sig, b"RNAM" | b"GNAM" | b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2") {
            return None;
        }
    }
    (b == theirs.len()).then_some(pairs)
}

/// The cause of a value mismatch at output `j`: a listed delta, else by where the input subrecord's kind
/// came from (the walk keeps each signature's entries in order, so output `j` is the n-th input of its
/// signature).
fn value_cause(d: &Decoded, rec: &conv_core::plugin::Rec, out: &TRec, kinds: &[Kind], j: usize, before: &(TRec, Vec<Kind>), origins: &[Origin]) -> String {
    let sig = out.subs[j].sig;
    let nth = out.subs[..j].iter().filter(|s| s.sig == sig).count();
    let input = (0..before.0.subs.len()).filter(|&i| before.0.subs[i].sig == sig).nth(nth);
    if let Some(k) = (0..d.trec.subs.len()).filter(|&k| d.trec.subs[k].sig == sig).nth(nth)
        && input.is_some_and(|i| origins[i] != Origin::Inferred)
        && let Some(delta) = delta(d.kinds[k], &rec.subs[d.origin[k]].data)
    {
        return delta.into();
    }
    match input.map(|i| (origins[i], before.1[i])) {
        Some((Origin::Decoded, k)) => format!("kernel: value {k:?} -> {:?}", kinds[j]),
        Some((Origin::DecodedTarget, k)) => format!("re-typed before normalise (map/hook; kind from decode {k:?})"),
        Some((Origin::Inferred, k)) => format!("rule-written value (kind inferred {k:?})"),
        None => format!("kernel: made by a record rule ({:?})", kinds[j]),
    }
}

pub fn line_index(line: &str) -> Result<u64, ConversionError> {
    let rest = line.strip_prefix("{\"i\":").ok_or_else(|| ConversionError::InvalidData(format!("row without a leading i: {}", &line[..line.len().min(80)])))?;
    rest[..rest.find([',', '}']).unwrap_or(rest.len())].trim().parse().map_err(|e| ConversionError::context(format!("{e}"), e))
}

struct Follow {
    lines: Lines,
    pending: Option<String>,
}

impl Follow {
    fn upto(&mut self, max: u64) -> Result<FxHashMap<u64, String>, ConversionError> {
        let mut out = FxHashMap::default();
        loop {
            let line = match self.pending.take() {
                Some(line) => line,
                None => match self.lines.chunk(1)?.pop() {
                    Some(line) => line,
                    None => return Ok(out),
                },
            };
            let i = line_index(&line)?;
            if i > max {
                self.pending = Some(line);
                return Ok(out);
            }
            out.insert(i, line);
        }
    }
}

fn input_step(cap: &Capture, tail: bool) -> Result<&'static str, ConversionError> {
    Ok(if cap.lines("class_a", tail)?.chunk(1)?.is_empty() { "target_hook" } else { "class_a" })
}

pub fn kernel_gate(cap: &Capture, world: &World, threads: usize, tail: bool) -> Result<GateReport, ConversionError> {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(ConversionError::external)?;
    let step = input_step(cap, tail)?;
    let mut input = cap.lines(step, tail)?;
    let mut norm = Follow { lines: cap.lines("normalize", tail)?, pending: None };
    let cx = Ctx::new(world);
    let mut report = GateReport {
        name: format!("kernel{} {}->{} ({} workers, input {step})", if tail { " tail" } else { "" }, cap.run.source_game, cap.run.target_game, threads),
        ..GateReport::default()
    };
    loop {
        let chunk = input.chunk(4096)?;
        let Some(last) = chunk.last() else { break };
        let norms = norm.upto(line_index(last)?)?;
        let results: Vec<Result<Checked, ConversionError>> = pool.install(|| {
            chunk
                .par_iter()
                .map(|line| {
                    let row: StepRow = parse_row(line)?;
                    let n: Option<StepRow> = norms.get(&row.i).map(|l| parse_row(l)).transpose()?;
                    Ok(check(&cx, &row, n.as_ref(), None))
                })
                .collect()
        });
        for result in results {
            let c = result?;
            for (what, n) in c.info {
                *report.info.entry(what).or_default() += n;
            }
            report.add(c.i, &c.src, c.found);
        }
    }
    Ok(report)
}

pub fn explain_kernel_row(cap: &Capture, world: &World, i: u64, tail: bool) -> Result<String, ConversionError> {
    let find = |step: &str| -> Result<Option<StepRow>, ConversionError> {
        let mut lines = cap.lines(step, tail)?;
        loop {
            let chunk = lines.chunk(8192)?;
            if chunk.is_empty() {
                return Ok(None);
            }
            for line in chunk {
                if line_index(&line)? == i {
                    return parse_row(&line).map(Some);
                }
            }
        }
    };
    // `TRANSLATE_INPUT_STEP=decode` runs the kernel on records the step dumps do not normalise (FO76 CELL/REFR).
    let step = std::env::var("TRANSLATE_INPUT_STEP").ok();
    let input = find(step.as_deref().map_or_else(|| input_step(cap, tail), Ok)?)?.ok_or(ConversionError::InvalidData("no input row".into()))?;
    let norm = find("normalize")?;
    let cx = Ctx::new(world);
    let mut text = String::new();
    let c = check(&cx, &input, norm.as_ref(), Some(&mut text));
    text.push_str(&format!("  found {:?}\n", c.found));
    Ok(text)
}


pub struct KernelCheck<'w>(Ctx<'w>);

impl<'w> KernelCheck<'w> {
    pub fn new(world: &'w World) -> Self {
        KernelCheck(Ctx::new(world))
    }

    pub fn check(&self, input: &StepRow, norm: Option<&StepRow>) -> Vec<(String, String)> {
        check(&self.0, input, norm, None).found
    }
}
