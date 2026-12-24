//! Normalise step gate for the default rule's value normaliser.
//!
//! For each record that reached `normalize`, the source record is decoded with the default rule (true bytes)
//! and every subrecord is normalised against the target definitions with [`crate::default::value::normalize`],
//! written with the target schema and the output position's encode slot. A normalised subrecord of signature S
//! must equal one of those predictions when S is *untouched*: the baseline's `decode` subrecords of S equal its
//! normalise-input subrecords of S (`class_a`, or `target_hook` where the pair has no class A step), FormRef
//! values masked (pass A remaps them). Touched signatures belong to the pre/map/post rules and are counted, not
//! compared. The order walk is not checked: predictions are matched to the outputs of the same signature in
//! order, unused ones are the walk's drops.

use conv_core::error::ConversionError;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::emit::{encode_entry, to_value};
use super::gate::{render, show, source_raw_id, GateReport};
use super::load::{parse_row, Capture, DumpSite, Lines, StepRow};
use crate::default::value::{normalize, Value};
use crate::default::{Decoded, Decoder, Kind};
use crate::plan::Def;
use crate::site::Site;
use crate::slots::{self, SchemaFlags, Slot};
use crate::world::World;

type Masked = (Vec<u8>, Vec<(char, u32, String)>);

fn masked(data: &[u8], sites: &[DumpSite]) -> Masked {
    let mut data = data.to_vec();
    let mut out = Vec::with_capacity(sites.len());
    for s in sites {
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

fn row_masked(row: &StepRow) -> Vec<Masked> {
    let mut by_sub: Vec<Vec<DumpSite>> = vec![Vec::new(); row.subs.len()];
    for s in &row.sites {
        if let Some(v) = by_sub.get_mut(s.sub as usize) {
            v.push(s.clone());
        }
    }
    row.subs.iter().zip(&by_sub).map(|(sub, sites)| masked(&sub.data, sites)).collect()
}

struct Follow {
    lines: Lines,
    pending: Option<String>,
    last: Option<u64>,
}

fn line_index(line: &str) -> Result<u64, ConversionError> {
    let rest = line.strip_prefix("{\"i\":").ok_or_else(|| ConversionError::InvalidData(format!("row without a leading i: {}", &line[..line.len().min(80)])))?;
    rest[..rest.find([',', '}']).unwrap_or(rest.len())].trim().parse().map_err(|e| ConversionError::context(format!("{e}"), e))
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
            if self.last.is_some_and(|last| i <= last) {
                return Err(ConversionError::InvalidData(format!("step rows out of order at i{i}")));
            }
            if i > max {
                self.pending = Some(line);
                return Ok(out);
            }
            self.last = Some(i);
            out.insert(i, line);
        }
    }
}

pub fn normalize_gate(cap: &Capture, world: &World, threads: usize, tail: bool) -> Result<GateReport, ConversionError> {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(ConversionError::external)?;
    let open = |step: &str| -> Result<Lines, ConversionError> {
        let dir = cap.dir.join(if tail { "tail" } else { "steps" });
        Lines::open(&dir.join(format!("{step}.jsonl.zst")))
    };
    let input_step = if open("class_a")?.chunk(1)?.is_empty() { "target_hook" } else { "class_a" };
    let mut decode = open("decode")?;
    let mut input = Follow { lines: open(input_step)?, pending: None, last: None };
    let mut norm = Follow { lines: open("normalize")?, pending: None, last: None };
    let decoder = Decoder::new(world);
    let tflags = SchemaFlags::of(&world.target_defs);
    let mut report = GateReport {
        name: format!("normalize{} {}->{} ({} workers, input {input_step})", if tail { " tail" } else { "" }, cap.run.source_game, cap.run.target_game, threads),
        ..GateReport::default()
    };
    loop {
        let chunk = decode.chunk(8192)?;
        let Some(last) = chunk.last() else { break };
        let max = line_index(last)?;
        let inputs = input.upto(max)?;
        let norms = norm.upto(max)?;
        let results: Vec<Result<Option<Checked>, ConversionError>> = pool.install(|| {
            chunk
                .par_iter()
                .map(|line| {
                    let i = line_index(line)?;
                    let Some(n) = norms.get(&i) else { return Ok(None) };
                    let dec: StepRow = parse_row(line)?;
                    let inp: Option<StepRow> = inputs.get(&i).map(|l| parse_row(l)).transpose()?;
                    let n: StepRow = parse_row(n)?;
                    Ok(Some(check(world, &decoder, &tflags, &dec, inp.as_ref(), &n)))
                })
                .collect()
        });
        for result in results {
            let Some(c) = result? else { continue };
            for (what, n) in c.info {
                *report.info.entry(what).or_default() += n;
            }
            report.add(c.i, &c.src, c.found);
        }
    }
    Ok(report)
}

pub fn explain_normalize_row(cap: &Capture, world: &World, i: u64, sig: &str, tail: bool) -> Result<String, ConversionError> {
    let find = |step: &str| -> Result<Option<StepRow>, ConversionError> {
        let dir = cap.dir.join(if tail { "tail" } else { "steps" });
        let mut lines = Lines::open(&dir.join(format!("{step}.jsonl.zst")))?;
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
    let input_step = if find("class_a")?.is_some() { "class_a" } else { "target_hook" };
    let (dec, inp, norm) = (find("decode")?.ok_or(ConversionError::InvalidData("no decode row".into()))?, find(input_step)?.ok_or(ConversionError::InvalidData("no input row".into()))?, find("normalize")?.ok_or(ConversionError::InvalidData("no normalize row".into()))?);
    let hex = |d: &[u8]| -> String { d.iter().map(|b| format!("{b:02x}")).collect() };
    let mut out = format!("i{i} {} {}\n", dec.src, dec.sig);
    for (name, row) in [("decode", &dec), (input_step, &inp), ("normalize", &norm)] {
        for (j, s) in row.subs.iter().enumerate().filter(|(_, s)| show(&s.sig) == sig) {
            let sites: Vec<&DumpSite> = row.sites.iter().filter(|x| x.sub as usize == j).collect();
            out += &format!("  {name:>11} #{j} {} {sites:?}\n", hex(&s.data));
        }
    }
    let rec = world.source.read(source_raw_id(world, &dec.src).ok_or(ConversionError::InvalidData("lookup".into()))?).ok_or(ConversionError::InvalidData("read".into()))?;
    let decoded = Decoder::new(world).decode(world, &rec);
    let srecs = world.source_defs.rec(&rec.sig);
    let trecs = world.target_defs.rec(&rec.sig).ok_or(ConversionError::InvalidData("no target record".into()))?;
    for (k, s) in decoded.trec.subs.iter().enumerate().filter(|(_, s)| show(&s.sig) == sig) {
        let src = srecs.and_then(|r| r.first(&s.sig).map(|x| r.def(x)));
        out += &format!("  mine #{k} {:?} {} src={:?}\n", decoded.kinds[k], hex(&s.data), src.and_then(|d| d.codec.clone()));
        let v = Value { kind: decoded.kinds[k], data: s.data.clone(), sites: decoded.trec.sites_in(k).cloned().collect() };
        for (_, t) in trecs.all(&s.sig) {
            let n = normalize(&world.source_defs, &rec.sig, &s.sig, &v, src, t);
            out += &format!("    -> tgt {:?}/{:?}: {:?}\n", t.scope, t.codec, n.map(|n| (n.kind, hex(&n.data), n.sites.len())));
        }
    }
    Ok(out)
}

struct Checked {
    i: u64,
    src: String,
    found: Vec<(String, String)>,
    info: Vec<(String, u64)>,
}

fn check(world: &World, decoder: &Decoder, tflags: &SchemaFlags, dec: &StepRow, input: Option<&StepRow>, norm: &StepRow) -> Checked {
    let mut c = Checked { i: dec.i, src: dec.src.clone(), found: Vec::new(), info: Vec::new() };
    let rec_name = norm.sig.clone();
    let Some(rec) = source_raw_id(world, &dec.src).and_then(|raw| world.source.read(raw)) else {
        c.found.push(("lookup: source record".into(), rec_name));
        return c;
    };
    let Some(input) = input else {
        c.info.push(("record without a normalise-input row".into(), 1));
        return c;
    };
    if norm.sig.as_bytes() != rec.sig || input.sig != norm.sig {
        c.info.push(("record signature changed by the map (not compared)".into(), 1));
        return c;
    }
    let Some(trecs) = world.target_defs.rec(&rec.sig) else {
        c.info.push(("record not in the target schema".into(), 1));
        return c;
    };
    let decoded = decoder.decode(world, &rec);
    let (dm, im, nm) = (row_masked(dec), row_masked(input), row_masked(norm));
    let tslots = slots::walk(&world.target_defs, tflags, &rec.sig, &norm.subs);
    let srecs = world.source_defs.rec(&rec.sig);
    let mut sigs: Vec<[u8; 4]> = norm.subs.iter().map(|s| s.sig).collect();
    sigs.sort();
    sigs.dedup();
    for sig in sigs {
        let of = |subs: &[conv_core::plugin::Sub], m: &[Masked]| -> Vec<Masked> { subs.iter().zip(m).filter(|(s, _)| s.sig == sig).map(|(_, m)| m.clone()).collect() };
        let outs: Vec<usize> = (0..norm.subs.len()).filter(|&j| norm.subs[j].sig == sig).collect();
        if of(&dec.subs, &dm) != of(&input.subs, &im) {
            c.info.push(("subrecords touched before normalise (not compared)".into(), outs.len() as u64));
            continue;
        }
        let mine: Vec<usize> = (0..decoded.trec.subs.len()).filter(|&k| decoded.trec.subs[k].sig == sig).collect();
        let src_def = srecs.and_then(|r| r.first(&sig).map(|i| r.def(i)));
        let mut used = vec![false; mine.len()];
        for &j in &outs {
            let hit = (0..mine.len()).find(|&m| !used[m] && predicts(world, &decoded, mine[m], &rec.sig, src_def, trecs.all(&sig).map(|(_, d)| d), &tslots[j], j, &nm[j]));
            match hit {
                Some(m) => used[m] = true,
                None => {
                    let k = (0..mine.len()).find(|&m| !used[m]).map(|m| mine[m]);
                    c.found.push((cause(world, &rec, &decoded, k, src_def, trecs.first(&sig).map(|i| trecs.def(i))), format!("{rec_name}.{}", show(&sig))));
                }
            }
        }
        c.info.push(("subrecords compared".into(), outs.len() as u64));
        let dropped = used.iter().filter(|u| !**u).count() as u64;
        if dropped > 0 && outs.len() < mine.len() {
            c.info.push(("source subrecords no output matched (walk drops)".into(), dropped));
        }
    }
    c
}

#[allow(clippy::too_many_arguments)]
fn predicts<'a>(world: &World, d: &Decoded, k: usize, rec: &[u8; 4], src: Option<&Def>, targets: impl Iterator<Item = &'a Def>, slot: &Slot, j: usize, want: &Masked) -> bool {
    let sub = &d.trec.subs[k];
    let v = Value { kind: d.kinds[k], data: sub.data.clone(), sites: d.trec.sites_in(k).cloned().collect() };
    let trecs = world.target_defs.rec(rec);
    targets.into_iter().any(|t| {
        let Some(out) = normalize(&world.source_defs, rec, &sub.sig, &v, src, t) else { return false };
        let mut sites: Vec<Site> = Vec::new();
        let data = if out.kind == Kind::Fitted {
            sites = out.sites.iter().map(|s| Site { sub: j as u32, ..s.clone() }).collect();
            out.data
        } else {
            let value = to_value(&world.source_defs, rec, &conv_core::plugin::Sub { sig: sub.sig, data: out.data }, out.kind, out.sites.iter().map(|s| s));
            match encode_entry(trecs, &sub.sig, slot, value, j as u32, &mut sites) {
                Some(data) => data,
                None => return false,
            }
        };
        let dumped: Vec<DumpSite> = sites.iter().map(|s| render(world, s)).collect();
        masked(&data, &dumped) == *want
    })
}

/// Values another rule rewrites, by (source game, record, subrecord) → owner. Hooks that re-type a
/// value without changing its bytes pass the "untouched" check, so they are named here.
const OWNED: &[(&str, &[u8; 4], &[u8; 4], &str)] = &[
    ("fo76", b"IMGS", b"HNAM", "rule:imgs-hdr-to-hnam"),
    ("fo76", b"IMGS", b"DNAM", "rule:imgs-dof-to-dnam"),
    ("fo76", b"IMGS", b"TX00", "rule:imgs-lut-paths"),
    ("fo76", b"RACE", b"SAPT", "rule:race-subgraph-path-trim"),
    ("fo76", b"SCOL", b"DATA", "rule:scol-duplicate-static-groups"),
    ("fo76", b"NPC_", b"ACBS", "rule:npc-acbs-template-flags"),
    ("starfield", b"CONT", b"DATA", "rule:cont-data-flags"),
    ("skyrimse", b"SPEL", b"SPIT", "hook: Skyrim magic runtime re-types SPIT, same bytes"),
    ("starfield", b"REFR", b"TNAM", "hook: Starfield placed_reference re-types TNAM, same bytes"),
];

fn cause(world: &World, source: &conv_core::plugin::Rec, d: &Decoded, k: Option<usize>, src: Option<&Def>, tgt: Option<&Def>) -> String {
    let Some(k) = k else { return "output with no source subrecord left: made by a record rule or the walk".into() };
    let kind = d.kinds[k];
    let (Some(t), s) = (tgt, src) else { return format!("value {kind:?}: no target def") };
    if let Some((.., owner)) = OWNED.iter().find(|(game, rec, sub, _)| *game == world.source_defs.game && **rec == d.trec.sig && **sub == t.sig) {
        return (*owner).to_string();
    }
    if let Some(delta) = super::gate::delta(kind, &source.subs[d.origin[k]].data) {
        return delta.into();
    }
    let legacy_layout = matches!(
        (&d.trec.sig, &t.sig, s.and_then(|s| s.codec.as_deref()), t.codec.as_deref()),
        (b"REFR" | b"ACHR", b"XLKR", Some("formid"), Some("struct:I,I"))
            | (b"REFR" | b"ACHR" | b"PGRE" | b"CELL", b"XOWN", Some("formid"), Some("struct:I,B,B,B,B,B,B,B,B"))
            | (b"REFR", b"XPRM", Some("struct:f,f,f,f,f,f,f,I"), _)
            | (b"REFR", b"XPOD", Some("formid_array"), Some("array_struct:I,I"))
            | (b"NOTE", b"DATA", Some("uint8"), Some("struct:I,f"))
    );
    if legacy_layout {
        return "rule:legacy-layout".into();
    }
    if world.source_defs.is_legacy() && matches!(&d.trec.sig, b"ARMO" | b"ARMA" | b"NPC_" | b"CREA") {
        return format!("rule:legacy actor/armor core {kind:?}");
    }
    fn fields(def: &Def) -> Vec<&str> {
        def.field_defs.iter().map(|f| f.id.as_str()).collect()
    }
    let named = match (s.map(fields), fields(t).as_slice()) {
        (_, ["magnitude", "area", "duration"]) if t.sig == *b"EFIT" => Some("rule:fo76-efit"),
        (Some(sf), _) if t.sig == *b"ENIT" && sf.len() == 9 && sf[0] == "value" => Some("rule:fo76-alch-enit"),
        (Some(sf), ["alias", "flags", "keyword"]) if t.sig == *b"QSTA" && sf.first() == Some(&"alias") => Some("rule:fo76-qust-qsta"),
        (Some(sf), ["effect_art", "shader", "flags"]) if sf == ["effect_art", "unused", "flags"] => Some("rule:fo76-rfct-data"),
        _ => None,
    };
    if let Some(name) = named {
        return format!("{name}");
    }
    if t.variants.len() >= 2 && kind.is_bytes() {
        return "rule:form-version-union?".into();
    }
    if world.source_defs.is_legacy() {
        return format!("value {kind:?} (legacy layout?)");
    }
    format!("value {kind:?} {}->{}", s.and_then(|d| d.codec.clone()).unwrap_or_else(|| "raw".into()), t.codec.clone().unwrap_or_else(|| "raw".into()))
}
