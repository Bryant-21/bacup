//! Pass A gate (`map` → `pass_a`) against the FNV/FO3 recorded dump: the `map` row, rebuilt into a `TRec` plus kinds, runs
//! through the driver's pass A with the baseline's final mapper table and the lanes' `on_allocate` steps. It must equal the
//! `pass_a` row (FormRef values included), the disposition, the pass-A warnings and unresolved refs, and the serial
//! normaliser's log lines. A `Kind::Fitted` subrecord is compared with the `normalize` row's, since the `pass_a` row holds
//! that struct in its dump form until pass F laid it out. FNV preallocates every main record before pass A, so there are no
//! forward refs here.

use conv_core::error::ConversionError;
use std::collections::BTreeSet;
use std::path::Path;

use rayon::prelude::*;
use rustc_hash::FxHashMap;

use conv_core::plugin::Sub;
use conv_translate::default::{Decoder, Kind};
use conv_translate::driver::{self, Cand, Disposition, Hooks, Parts};
use conv_translate::baseline::driver_gate::{compare, explain, explain_rows, final_mapper, pool, record_index, Follow, Side};
use conv_translate::baseline::gate::{show, source_raw_id, GateReport};
use conv_translate::baseline::kernel_gate::{dump_of, kernel_input, line_index};
use conv_translate::baseline::load::{parse_row, Capture, DumpSite, Lines, RecordRow, StepRow};
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, PluginNames};
use conv_translate::slots::SchemaFlags;
use conv_translate::world::World;

use super::serial::SerialLog;
use super::{on_allocate_steps, Family, Lane};

const CHUNK: usize = 4096;

/// Warning prefixes pass A writes (the driver's own and the serial normaliser's).
const PASS_A_WARNINGS: [&str; 3] = ["rewrite_record:", "collision_donor_merge:", "legacy_serial:"];

/// The *rt* subrecords: the `pass_a` row holds a Struct in its dump form.
const RT_SUBS: &[&str] = &["LVLN.LVLO", "IMAD.DNAM", "AMMO.DNAM", "LGTM.DALC"];

/// The run's `legacy_serial:` log lines (info and warn) by `SIG:LOCAL` (the allocated object id).
pub fn serial_log(path: &Path) -> Result<FxHashMap<String, Vec<String>>, ConversionError> {
    let text = source_vfs::read_to_string(path).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
    let mut out: FxHashMap<String, Vec<String>> = FxHashMap::default();
    for line in text.lines() {
        let Some(at) = line.find("legacy_serial:") else { continue };
        let msg = canon(&line[at..]);
        let msg = msg.as_str();
        let mut parts = msg.splitn(4, ':');
        parts.next();
        let (sig, local) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        out.entry(format!("{sig}:{local}")).or_default().push(msg.to_string());
    }
    Ok(out)
}

/// The recorded FormKey `Debug` printed its interner symbol (`Spur(1)` for the source, `Spur(8159)` for `Fallout4.esm`);
/// this prints names.
pub fn canon(text: &str) -> String {
    text.replace("Sym(Spur(1))", "Sym(FalloutNV.esm)").replace("Sym(Spur(8159))", "Sym(Fallout4.esm)")
}

fn fitted(c: &Cand, j: usize) -> bool {
    c.kinds[j] == Kind::Fitted
}

/// The `pass_a` row with each rule-built struct taken from the `normalize` row (the k-th of its
/// signature in both). `None` when the rows do not line up.
fn with_fitted(c: &Cand, out: &StepRow, norm: Option<&StepRow>) -> Option<StepRow> {
    if !(0..c.kinds.len()).any(|j| fitted(c, j)) {
        return Some(out.clone());
    }
    let norm = norm?;
    let nth = |subs: &[Sub], sig: [u8; 4], k: usize| subs.iter().enumerate().filter(|(_, s)| s.sig == sig).nth(k).map(|(j, _)| j);
    let mut row = out.clone();
    for (j, s) in c.rec.subs.iter().enumerate().filter(|(j, _)| fitted(c, *j)) {
        let k = c.rec.subs[..j].iter().filter(|x| x.sig == s.sig).count();
        let (at, from) = (nth(&row.subs, s.sig, k)?, nth(&norm.subs, s.sig, k)?);
        row.subs[at] = norm.subs[from].clone();
        row.sites.retain(|x| x.sub as usize != at);
        row.sites.extend(norm.sites.iter().filter(|x| x.sub as usize == from).map(|x| DumpSite { sub: at as u32, ..x.clone() }));
    }
    Some(row)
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

fn disposition(text: &str) -> Disposition {
    match text {
        "translated" => Disposition::Translated,
        "dropped" => Disposition::Dropped,
        "deferred" => Disposition::Deferred,
        "vanilla_remapped" => Disposition::VanillaRemapped,
        _ => Disposition::Failed,
    }
}

fn empty() -> TRec {
    TRec { sig: [0; 4], key: FormKey { plugin: 0, local: 0 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() }
}

pub fn a_gate(cap: &Capture, world: &mut World, side: &Side, log: &FxHashMap<String, Vec<String>>, lanes: &[Lane], drop: &[String], threads: usize) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let family = Family::of(world).ok_or(ConversionError::InvalidData("not a legacy source".into()))?;
    let mut state = final_mapper(world, &side.mapper)?;
    let parts = Parts::new(world)?;
    let tflags = SchemaFlags::of(&world.target_defs);
    let on_allocate = on_allocate_steps(world, family, lanes, drop).into_iter().map(|(_, s)| s).collect();
    let hooks = Hooks { on_allocate, ..Hooks::default() };
    let label: String = lanes.iter().map(|l| format!("{l:?}").to_lowercase()).collect();
    let dropped = if drop.is_empty() { String::new() } else { format!(" without {}", drop.join(",")) };
    let mut report = GateReport { name: format!("8{label}{dropped} PassA {}->{} ({threads} workers)", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let mut rows = cap.lines("map", false)?;
    let mut outs = Follow::new(Some(cap.lines("pass_a", false)?), line_index);
    let mut norms = Follow::new(Some(cap.lines("normalize", false)?), line_index);
    let mut recs = Follow::new(Some(Lines::open(&cap.dir.join("records.jsonl.zst"))?), record_index);
    // `TRANSLATE_KINDS=SIG,...`: the input kinds of those records' subrecords (debugging aid).
    let mut kinds: std::collections::BTreeMap<String, u64> = Default::default();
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
        if let Ok(sigs) = std::env::var("TRANSLATE_KINDS") {
            for c in cands.iter().filter(|c| sigs.split(',').any(|s| s.as_bytes() == c.rec.sig)) {
                for (s, k) in c.rec.subs.iter().zip(&c.kinds) {
                    *kinds.entry(format!("{}.{} {k:?} len {}", show(&c.rec.sig), show(&s.sig), s.data.len())).or_default() += 1;
                }
            }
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
                    Ok((inp.row.i, inp.row.src.clone(), check(w, &tflags, log, &inp, rr.as_ref(), out.as_ref(), norm.as_ref(), &c)))
                })
                .collect()
        });
        for r in results {
            let (i, src, found) = r?;
            let (info, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|(c, _)| c.starts_with("checked:") || c.starts_with("rt:") || c.starts_with("input:"));
            for (what, _) in info {
                *report.info.entry(what).or_default() += 1;
            }
            report.add(i, &src, found);
        }
    }
    for (k, n) in kinds {
        println!("kind {k}: {n}");
    }
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn check(world: &World, tflags: &SchemaFlags, log: &FxHashMap<String, Vec<String>>, inp: &Input, rr: Option<&RecordRow>, out: Option<&StepRow>, norm: Option<&StepRow>, c: &Cand) -> Vec<(String, String)> {
    let now = inp.row.i;
    let rec = show(&c.rec.sig);
    let ours = |w: &&String| PASS_A_WARNINGS.iter().any(|p| w.starts_with(p));
    let lines = SerialLog::lines(c);
    let theirs_log = log.get(&format!("{rec}:{:06X}", c.rec.key.local)).cloned().unwrap_or_default();
    if explain(now) {
        let unresolved: Vec<String> = c.unresolved.iter().map(|k| world.names.render(*k)).collect();
        let extra = format!("mine {:?} {:?} unresolved {unresolved:?} | baseline {:?}\n  log mine {lines:#?}\n  log baseline {theirs_log:#?}", c.disposition, c.warnings, rr.map(|r| (&r.disposition, &r.warnings, &r.unresolved_source_refs)));
        let (subs, sites) = dump_of(world, &inp.names, tflags, &c.source_sig, &c.rec, &c.kinds);
        match out.and_then(|o| with_fitted(c, o, norm)) {
            Some(out) => explain_rows(now, (&subs, &sites), &out, &extra),
            None => println!("i{now} no baseline pass_a row; {extra}"),
        }
    }
    let mut found = Vec::new();
    // The recorded log event was a `try_send`: a full channel dropped lines, so the baseline's lines must be an ordered
    // subsequence of ours (equal when nothing was lost).
    let mut mine_lines = lines.iter();
    if !theirs_log.iter().all(|t| mine_lines.any(|m| m == t)) {
        found.push(("A: serial normaliser log lines".into(), rec.clone()));
    } else if lines != theirs_log {
        found.push(("checked: serial log, baseline lines lost by the old try_send (subsequence equal)".into(), rec.clone()));
    }
    let baseline = match (out, rr) {
        (Some(_), _) => Disposition::Translated,
        (None, Some(rr)) => disposition(&rr.disposition),
        (None, None) => Disposition::Dropped,
    };
    if let Some(rr) = rr {
        let theirs: Vec<String> = rr.warnings.iter().filter(ours).map(|w| canon(w)).collect();
        let mine: Vec<String> = c.warnings.iter().filter(ours).cloned().collect();
        if mine != theirs {
            let kind = theirs.first().or(mine.first()).map_or("", |w| w.split(':').next().unwrap_or(""));
            found.push((format!("A: warnings ({kind})"), rec.clone()));
        }
        if rr.disposition == "translated" {
            let theirs: BTreeSet<String> = rr.unresolved_source_refs.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
            let mine: BTreeSet<String> = c.unresolved.iter().map(|k| world.names.render(*k)).collect();
            if mine != theirs {
                found.push(("A: unresolved source refs".into(), rec.clone()));
            }
        }
    }
    match (c.disposition, baseline) {
        (Disposition::Translated, Disposition::Translated) => {
            let out = out.expect("translated has a row");
            let Some(row) = with_fitted(c, out, norm) else {
                found.push(("A: rule-built struct without its normalize row".into(), rec));
                return found;
            };
            let (subs, sites) = dump_of(world, &inp.names, tflags, &c.source_sig, &c.rec, &c.kinds);
            for (cause, name) in compare("A: ", &inp.names, (&c.rec, subs, sites), &row, &|_| false) {
                if inp.round_trip.contains(&name) {
                    found.push(("input: the gate's rebuilt input row does not round-trip (rt, not this pass)".into(), name));
                } else if RT_SUBS.contains(&name.as_str()) && matches!(cause.as_str(), "A: bytes" | "A: site positions") {
                    found.push((format!("rt: {cause} (old Struct dump form)"), name));
                } else {
                    found.push((cause, name));
                }
            }
        }
        (mine, theirs) if mine == theirs => {}
        (mine, theirs) => found.push((format!("A: mine {mine:?}, baseline {theirs:?}"), rec.clone())),
    }
    if !lines.is_empty() {
        found.push(("checked: serial normaliser output".into(), rec));
    }
    found
}
