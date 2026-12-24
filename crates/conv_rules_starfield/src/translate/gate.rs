//! Gates against the Starfield->FO4 dump.
//!
//! * `pre`: the decoded source record runs through [`super::pre`] and is written in the source schema's dump form; it
//!   must equal the baseline's `pre` row, record warnings included.
//! * `a`: the `map` row, rebuilt into a `TRec` plus kinds, runs through the driver's pass A with the baseline's final
//!   mapper table and [`super::on_allocate`]; it must equal the `pass_a` row (FormRef values included), with the
//!   disposition, pass-A warnings, the serial normaliser's `legacy_serial:` warnings and the unresolved refs of
//!   `records`. A subrecord the rule lays out on the FO4 definition (`Kind::Fitted`) is compared with the `normalize`
//!   row's.
//! * `post`: the `pass_a` row runs through [`super::post`] and is written in the target dump form; it must equal the
//!   `post` row.
//!
//! A run can leave named hooks out, to show the gate sees their work.

use conv_core::error::ConversionError;
use std::collections::BTreeSet;

use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde::Deserialize;

use conv_translate::default::{Decoder, Kind};
use conv_translate::driver::mapper::MapperState;
use conv_translate::driver::{self, Cand, Disposition, Hooks, Parts};
use conv_translate::baseline::driver_gate::{compare, explain, explain_rows, final_mapper, pool, record_index, Follow, Side};
use conv_translate::baseline::gate::{show, source_raw_id, GateReport};
use conv_translate::baseline::kernel_gate::{dump_of, kernel_input, line_index, render_with};
use conv_translate::baseline::load::{parse_row, Capture, DumpSite, Lines, RecordRow, StepRow};
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, PluginNames};
use conv_translate::slots::SchemaFlags;
use conv_translate::world::World;

use super::{in_order, on_allocate, post, pre, POST_ORDER, PRE_ORDER};

const CHUNK: usize = 4096;
/// Warning prefixes pass A writes (the driver's own and the serial normaliser's).
const PASS_A_WARNINGS: [&str; 3] = ["rewrite_record:", "collision_donor_merge:", "legacy_serial:"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gate {
    Pre,
    A,
    Post,
}

fn info(cause: &str) -> bool {
    ["checked:", "forward:", "input:"].iter().any(|p| cause.starts_with(p))
}

fn finish(report: &mut GateReport, i: u64, src: &str, found: Vec<(String, String)>) {
    let (infos, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|(c, _)| info(c));
    for (what, _) in infos {
        *report.info.entry(what).or_default() += 1;
    }
    report.add(i, src, found);
}

/// The `pre` or `post` gate, without the hooks named in `drop`.
pub fn step_gate(cap: &Capture, world: &World, gate: Gate, drop: &[String], threads: usize) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let steps = match gate {
        Gate::Pre => in_order(PRE_ORDER, pre(world), drop),
        Gate::Post => in_order(POST_ORDER, post(world), drop),
        Gate::A => return Err(ConversionError::InvalidData("step_gate: pre or post".into())),
    };
    let decoder = Decoder::new(world);
    let (sflags, tflags) = (SchemaFlags::of(&world.source_defs), SchemaFlags::of(&world.target_defs));
    let (input, output) = if gate == Gate::Pre { ("pre", None) } else { ("pass_a", Some("post")) };
    let dropped = if drop.is_empty() { String::new() } else { format!(" without {}", drop.join(",")) };
    let mut report = GateReport { name: format!("10 {gate:?}{dropped} {}->{} ({threads} workers)", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let mut rows = cap.lines(input, false)?;
    let mut outs = Follow::new(output.map(|o| cap.lines(o, false)).transpose()?, line_index);
    loop {
        let chunk = rows.chunk(CHUNK)?;
        let Some(last) = chunk.last() else { break };
        let out_rows = outs.upto(line_index(last)?)?;
        let results: Vec<Result<(u64, String, Vec<(String, String)>), ConversionError>> = pool.install(|| {
            chunk
                .par_iter()
                .map(|line| {
                    let row: StepRow = parse_row(line)?;
                    let out: Option<StepRow> = out_rows.get(&row.i).map(|l| parse_row(l)).transpose()?;
                    let found = check_step(world, &decoder, &steps, gate, (&sflags, &tflags), &row, out.as_ref());
                    Ok((row.i, row.src.clone(), found))
                })
                .collect()
        });
        for r in results {
            let (i, src, found) = r?;
            finish(&mut report, i, &src, found);
        }
    }
    Ok(report)
}

fn check_step(world: &World, decoder: &Decoder, steps: &[conv_translate::driver::Step], gate: Gate, flags: (&SchemaFlags, &SchemaFlags), row: &StepRow, out: Option<&StepRow>) -> Vec<(String, String)> {
    let rec_name = row.sig.trim_end().to_string();
    let Some(rec) = source_raw_id(world, &row.src).and_then(|raw| world.source.read(raw)) else {
        return vec![("lookup: source record".into(), rec_name)];
    };
    let d = decoder.decode(world, &rec);
    let mut names = world.names.clone();
    let mut round_trip = BTreeSet::new();
    let (trec, kinds, out, defs, flags, before) = match gate {
        Gate::Pre => (d.trec.clone(), d.kinds.clone(), row, &world.source_defs, flags.0, Vec::new()),
        _ => {
            let Some(out) = out else { return vec![("no baseline post row".into(), rec_name)] };
            let (mut trec, kinds) = kernel_input(world, &mut names, flags.1, &d, row, &mut Vec::new());
            trec.flags = row.flags;
            if let Some(fk) = row.fk.as_deref().and_then(|t| names.parse(t)) {
                trec.key = fk;
            }
            let (subs, sites) = dump_of(world, &names, flags.1, &rec.sig, &trec, &kinds);
            round_trip = compare("", &names, (&trec, subs, sites), row, &|_| false).into_iter().map(|(_, n)| n).collect();
            (trec, kinds, out, &world.target_defs, flags.1, row.rwarn.clone())
        }
    };
    let mut c = Cand::new(d.trec.key, trec.clone(), kinds.clone());
    c.source_sig = rec.sig;
    c.seen = true;
    for step in steps {
        let outcome = step(world, &mut c);
        if !c.apply(outcome) {
            break;
        }
    }
    let touched = trec.subs != c.rec.subs || kinds != c.kinds || trec.sites != c.rec.sites;
    let (subs, sites) = conv_translate::emit::encode_with(defs, &world.source_defs, flags, &rec.sig, &c.rec, &c.kinds, true);
    let sites: Vec<DumpSite> = sites.iter().map(|s| render_with(&names, s)).collect();
    // Pre: the decoded record's warnings then the hooks'; post: the row's then the hooks'.
    let mut warnings = before;
    warnings.extend(c.rec.warnings.iter().map(ToString::to_string));
    if explain(row.i) {
        explain_rows(row.i, (&subs, &sites), out, &format!("touched {touched} {:?} rwarn mine {warnings:?} baseline {:?}", c.disposition, out.rwarn));
    }
    let mut found: Vec<(String, String)> = compare("", &names, (&c.rec, subs, sites), out, &|_| false)
        .into_iter()
        .map(|(cause, name)| if !touched && round_trip.contains(&name) { ("input: the gate's rebuilt input row does not round-trip (no hook touched the record)".into(), name) } else { (cause, name) })
        .collect();
    if c.disposition != Disposition::Translated {
        found.push((format!("disposition {:?} (a hook left the record)", c.disposition), rec_name.clone()));
    }
    if warnings != out.rwarn {
        found.push(("record warnings".into(), rec_name.clone()));
    }
    if touched {
        found.push(("checked: touched by the hooks".into(), rec_name));
    }
    found
}

/// When the baseline first mapped a source key (Starfield preallocates nothing: the `map` row index).
type Later = FxHashMap<FormKey, u64>;

#[derive(Deserialize)]
struct Light {
    i: u64,
    src: String,
}

fn later_keys(cap: &Capture, world: &mut World) -> Result<Later, ConversionError> {
    let mut later = Later::default();
    let mut lines = cap.lines("map", false)?;
    loop {
        let chunk = lines.chunk(CHUNK * 4)?;
        if chunk.is_empty() {
            return Ok(later);
        }
        for line in chunk {
            let l: Light = parse_row(&line)?;
            if let Some(k) = world.names.parse(&l.src) {
                later.entry(k).or_insert(l.i);
            }
        }
    }
}

struct Input {
    row: StepRow,
    source: FormKey,
    source_sig: [u8; 4],
    names: PluginNames,
    trec: TRec,
    kinds: Vec<Kind>,
    round_trip: BTreeSet<String>,
}

fn input(world: &World, decoder: &Decoder, tflags: &SchemaFlags, row: StepRow) -> Result<Input, ConversionError> {
    let rec = source_raw_id(world, &row.src).and_then(|raw| world.source.read(raw)).ok_or_else(|| ConversionError::Missing(format!("i{} {}: source record not found", row.i, row.src)))?;
    let d = decoder.decode(world, &rec);
    let mut names = world.names.clone();
    let (mut trec, kinds) = kernel_input(world, &mut names, tflags, &d, &row, &mut Vec::new());
    trec.flags = row.flags;
    if let Some(fk) = row.fk.as_deref().and_then(|t| names.parse(t)) {
        trec.key = fk;
    }
    let (subs, sites) = dump_of(world, &names, tflags, &rec.sig, &trec, &kinds);
    let round_trip = compare("", &names, (&trec, subs, sites), &row, &|_| false).into_iter().map(|(_, n)| n).collect();
    Ok(Input { source: d.trec.key, source_sig: rec.sig, names, trec, kinds, row, round_trip })
}

fn empty() -> TRec {
    TRec { sig: [0; 4], key: FormKey { plugin: 0, local: 0 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() }
}

/// `map` → `pass_a` with the Starfield serial normalisers (or none of them, `drop` naming
/// `serial_normalize`).
pub fn a_gate(cap: &Capture, world: &mut World, side: &Side, drop: &[String], threads: usize) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let mut state: MapperState = final_mapper(world, &side.mapper)?;
    let parts = Parts::new(world)?;
    let tflags = SchemaFlags::of(&world.target_defs);
    let on_allocate = if drop.iter().any(|d| d == "serial_normalize") { Vec::new() } else { on_allocate(world) };
    let hooks = Hooks { on_allocate, ..Hooks::default() };
    let later = later_keys(cap, world)?;
    let dropped = if drop.is_empty() { String::new() } else { format!(" without {}", drop.join(",")) };
    let mut report = GateReport { name: format!("10 A{dropped} {}->{} ({threads} workers)", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let mut rows = cap.lines("map", false)?;
    let mut outs = Follow::new(Some(cap.lines("pass_a", false)?), line_index);
    let mut norms = Follow::new(Some(cap.lines("normalize", false)?), line_index);
    let mut recs = Follow::new(Some(Lines::open(&cap.dir.join("records.jsonl.zst"))?), record_index);
    loop {
        let chunk = rows.chunk(CHUNK)?;
        let Some(last) = chunk.last() else { break };
        let last = line_index(last)?;
        let (out_rows, norm_rows, rec_rows) = (outs.upto(last)?, norms.upto(last)?, recs.upto(last)?);
        let w = &*world;
        let prepared: Vec<Result<(Input, Option<RecordRow>), ConversionError>> = pool.install(|| {
            chunk
                .par_iter()
                .map(|line| {
                    let row: StepRow = parse_row(line)?;
                    let rr: Option<RecordRow> = rec_rows.get(&row.i).map(|l| parse_row(l)).transpose()?;
                    Ok((input(w, &parts.decoder, &tflags, row)?, rr))
                })
                .collect()
        });
        let mut items = Vec::with_capacity(prepared.len());
        let mut cands = Vec::with_capacity(prepared.len());
        for p in prepared {
            let (mut inp, rr) = p?;
            let mut c = Cand::new(inp.source, std::mem::replace(&mut inp.trec, empty()), std::mem::take(&mut inp.kinds));
            c.source_sig = inp.source_sig;
            c.seen = true;
            c.collision_donor = rr.as_ref().and_then(|r| r.collision_donor.as_deref()).and_then(|d| world.names.parse(d));
            cands.push(c);
            items.push((inp, rr));
        }
        driver::pass_a(world, &parts, &mut state, &hooks, &mut cands);
        let w = &*world;
        let results: Vec<Result<(u64, String, Vec<(String, String)>), ConversionError>> = pool.install(|| {
            items
                .into_par_iter()
                .zip(cands.into_par_iter())
                .map(|((inp, rr), c)| {
                    let out: Option<StepRow> = out_rows.get(&inp.row.i).map(|l| parse_row(l)).transpose()?;
                    let norm: Option<StepRow> = norm_rows.get(&inp.row.i).map(|l| parse_row(l)).transpose()?;
                    Ok((inp.row.i, inp.row.src.clone(), check_a(w, &tflags, &later, &inp, rr.as_ref(), out.as_ref(), norm.as_ref(), &c)))
                })
                .collect()
        });
        for r in results {
            let (i, src, found) = r?;
            finish(&mut report, i, &src, found);
        }
    }
    Ok(report)
}

fn disposition(text: &str) -> Disposition {
    match text {
        "translated" => Disposition::Translated,
        "dropped" => Disposition::Dropped,
        "deferred" => Disposition::Deferred,
        "vanilla_remapped" => Disposition::VanillaRemapped,
        _ => Disposition::Failed,
    }
}

/// The subrecords the serial normaliser lays out on the FO4 definition.
const RULE_LAID: [(&[u8; 4], &[u8; 4]); 6] = [(b"MGEF", b"DATA"), (b"ALCH", b"ENIT"), (b"BOOK", b"DNAM"), (b"DMGT", b"DNAM"), (b"HAZD", b"DNAM"), (b"EXPL", b"DATA")];

/// The `pass_a` row with each subrecord the rule laid out (`Fitted`) taken from the `normalize` row (the
/// k-th of its signature in both). `None` when the rows do not line up.
fn with_fitted(c: &Cand, out: &StepRow, norm: Option<&StepRow>) -> Option<StepRow> {
    let laid = |j: usize| c.kinds[j] == Kind::Fitted && RULE_LAID.contains(&(&c.rec.sig, &c.rec.subs[j].sig));
    if !(0..c.kinds.len()).any(laid) {
        return Some(out.clone());
    }
    let norm = norm?;
    let nth = |subs: &[conv_core::plugin::Sub], sig: [u8; 4], k: usize| subs.iter().enumerate().filter(|(_, s)| s.sig == sig).nth(k).map(|(j, _)| j);
    let mut row = out.clone();
    for (j, s) in c.rec.subs.iter().enumerate().filter(|(j, _)| laid(*j)) {
        let k = c.rec.subs[..j].iter().filter(|x| x.sig == s.sig).count();
        let (at, from) = (nth(&row.subs, s.sig, k)?, nth(&norm.subs, s.sig, k)?);
        row.subs[at] = norm.subs[from].clone();
        row.sites.retain(|x| x.sub as usize != at);
        row.sites.extend(norm.sites.iter().filter(|x| x.sub as usize == from).map(|x| DumpSite { sub: at as u32, ..x.clone() }));
    }
    Some(row)
}

#[allow(clippy::too_many_arguments)]
fn check_a(world: &World, tflags: &SchemaFlags, later: &Later, inp: &Input, rr: Option<&RecordRow>, out: Option<&StepRow>, norm: Option<&StepRow>, c: &Cand) -> Vec<(String, String)> {
    let now = inp.row.i;
    let names = std::cell::RefCell::new(inp.names.clone());
    let forward = |value: &str| names.borrow_mut().parse(value).and_then(|k| later.get(&k)).is_some_and(|t| *t > now);
    let rec = show(&c.rec.sig);
    let ours = |w: &&String| PASS_A_WARNINGS.iter().any(|p| w.starts_with(p));
    if explain(now) {
        let unresolved: Vec<String> = c.unresolved.iter().map(|k| world.names.render(*k)).collect();
        let extra = format!("mine {:?} {:?} unresolved {unresolved:?} | baseline {:?}", c.disposition, c.warnings, rr.map(|r| (&r.disposition, &r.warnings, &r.unresolved_source_refs)));
        let (subs, sites) = dump_of(world, &inp.names, tflags, &c.source_sig, &c.rec, &c.kinds);
        match out.and_then(|o| with_fitted(c, o, norm)) {
            Some(out) => explain_rows(now, (&subs, &sites), &out, &extra),
            None => println!("i{now} no baseline pass_a row; {extra}"),
        }
    }
    let mut found = Vec::new();
    let baseline = match (out, rr) {
        (Some(_), _) => Disposition::Translated,
        (None, Some(rr)) => disposition(&rr.disposition),
        (None, None) => Disposition::Dropped,
    };
    if let Some(rr) = rr {
        let theirs: Vec<&String> = rr.warnings.iter().filter(ours).collect();
        let mine: Vec<&String> = c.warnings.iter().filter(ours).collect();
        if mine != theirs {
            let kind = theirs.first().or(mine.first()).map_or("", |w| w.split(':').next().unwrap_or(""));
            // A serial reference the baseline deferred (not mapped yet) that the final table maps.
            let deferred_forward = kind == "legacy_serial" && mine.len() < theirs.len() && theirs.iter().filter(|w| !mine.contains(w)).all(|w| w.contains(":reference:") && w.contains("DeferredNull"));
            found.push((if deferred_forward { "forward: serial reference the baseline deferred, mapped later".into() } else { format!("A: warnings ({kind})") }, rec.clone()));
        }
        if rr.disposition == "translated" {
            let theirs: BTreeSet<String> = rr.unresolved_source_refs.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
            let mine: BTreeSet<String> = c.unresolved.iter().map(|k| world.names.render(*k)).collect();
            if mine != theirs {
                let cause = if mine.is_subset(&theirs) && theirs.difference(&mine).all(|k| forward(k)) { "forward: unresolved ref the baseline mapped after this record" } else { "A: unresolved source refs" };
                found.push((cause.into(), rec.clone()));
            }
        }
    }
    match (c.disposition, baseline) {
        (Disposition::Translated, Disposition::Translated) => {
            let out = out.expect("translated has a row");
            let Some(row) = with_fitted(c, out, norm) else {
                found.push(("A: rule-laid subrecord without its normalize row".into(), rec));
                return found;
            };
            let (subs, sites) = dump_of(world, &inp.names, tflags, &c.source_sig, &c.rec, &c.kinds);
            for (cause, name) in compare("A: ", &inp.names, (&c.rec, subs, sites), &row, &forward) {
                found.push(if cause.contains("forward ref") {
                    ("forward: ref the baseline mapped after this record".into(), name)
                } else if inp.round_trip.contains(&name) {
                    ("input: the gate's rebuilt input row does not round-trip (not this pass)".into(), name)
                } else {
                    (cause, name)
                });
            }
        }
        (mine, theirs) if mine == theirs => {}
        (mine, theirs) => found.push((format!("A: mine {mine:?}, baseline {theirs:?}"), rec.clone())),
    }
    if (0..c.kinds.len()).any(|j| c.kinds[j] == Kind::Fitted && RULE_LAID.contains(&(&c.rec.sig, &c.rec.subs[j].sig))) || c.warnings.iter().any(|w| w.starts_with("legacy_serial:")) {
        found.push(("checked: serial normaliser output".into(), rec));
    }
    found
}
