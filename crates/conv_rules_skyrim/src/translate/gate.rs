//! Chain gate against the Skyrim dump: every enumerated record runs the whole translate chain with the Skyrim hooks
//! (the map and target slots included) and is compared with the baseline at every step it reached (`pre`, `map`,
//! `pass_a`, `post`, `target_hook`, `normalize`, `paths`), then its outcome against `records.jsonl.zst`
//! (disposition, seen, decisions, run warnings). Record warnings are compared at every step.
//!
//! A rule-built struct (`Kind::Fitted`) is written at the FO4 layout from `pre` on, where the baseline's rows up to
//! `target_hook` hold the struct in its source layout: those subrecords are labelled `fitted:` (counted, not
//! mismatches) and checked at `normalize`. `encode` follows from `paths`: an equal `paths` row encodes equally.

use conv_core::error::ConversionError;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::Sig;
use conv_translate::default::Kind;
use conv_translate::driver::{self, Cand, Disposition, DriverConfig, Hooks, Parts};
use conv_translate::maps::{self, PairMap};
use conv_translate::baseline::driver_gate::{compare, explain, explain_rows, final_mapper, pool, record_index, relocation_from_dump, side, Follow};
use conv_translate::baseline::gate::{show, source_raw_id, GateReport};
use conv_translate::baseline::kernel_gate::{dump_of, line_index, render_with, KernelCheck};
use conv_translate::baseline::load::{parse_row, Capture, DumpSite, Lines, RecordRow, StepRow};
use conv_translate::order::Normalized;
use conv_translate::slots::SchemaFlags;
use conv_translate::world::{Deferred, World};

const CHUNK: usize = 4096;
const STEPS: [&str; 7] = ["pre", "map", "pass_a", "post", "target_hook", "normalize", "paths"];

pub fn full_hooks(world: &World, drop: &[String]) -> Result<Hooks, ConversionError> {
    let mut hooks = super::hooks(world, drop)?;
    hooks.map = Some(maps::map_step(PairMap::for_pair(&world.config.source_game, &world.config.target_game)?));
    hooks.target.push(maps::target::target_step());
    Ok(hooks)
}

fn disposition_name(d: Disposition) -> &'static str {
    match d {
        Disposition::Translated => "translated",
        Disposition::Dropped => "dropped",
        Disposition::Deferred => "deferred",
        Disposition::Failed => "failed",
        Disposition::VanillaRemapped => "vanilla_remapped",
    }
}

struct Rows {
    step: [FxHashMap<u64, String>; 7],
    records: FxHashMap<u64, String>,
}

struct Ctx<'w> {
    sflags: SchemaFlags,
    tflags: SchemaFlags,
    names: &'w conv_translate::site::PluginNames,
    widened: FxHashSet<conv_translate::site::FormKey>,
}

pub const WIDENINGS: [(&str, &Sig); 2] = [("widen-vtyp", b"VTYP"), ("widen-imad", b"IMAD")];

fn check_step(world: &World, cx: &Ctx<'_>, step: usize, c: &Cand, row: Option<&str>) -> Result<Vec<(String, String)>, ConversionError> {
    let name = STEPS[step];
    let rec = show(&c.rec.sig);
    let Some(row) = row else {
        return Ok(vec![(format!("{name}: no baseline row (mine {:?})", c.disposition), rec)]);
    };
    let row: StepRow = parse_row(row)?;
    let (subs, sites): (Vec<conv_core::plugin::Sub>, Vec<DumpSite>) = if step == 0 {
        let (subs, sites) = conv_translate::emit::encode_with(&world.source_defs, &world.source_defs, &cx.sflags, &c.source_sig, &c.rec, &c.kinds, true);
        (subs, sites.iter().map(|s| render_with(cx.names, s)).collect())
    } else {
        dump_of(world, cx.names, &cx.tflags, &c.source_sig, &c.rec, &c.kinds)
    };
    if explain(row.i) {
        explain_rows(row.i, (&subs, &sites), &row, &format!("{name} rwarn mine {:?} baseline {:?}", c.rec.warnings.iter().map(ToString::to_string).collect::<Vec<_>>(), row.rwarn));
    }
    let fitted: FxHashSet<String> = c.rec.subs.iter().zip(&c.kinds).filter(|(_, k)| **k == Kind::Fitted).map(|(s, _)| format!("{rec}.{}", show(&s.sig))).collect();
    let mut found: Vec<(String, String)> = compare(&format!("{name}: "), cx.names, (&c.rec, subs, sites), &row, &|_| false)
        .into_iter()
        .map(|(cause, sub)| if step < 5 && fitted.contains(&sub) && (cause.ends_with("bytes") || cause.contains("site")) { (format!("fitted: rule-built struct at the FO4 layout, the {name} row holds the old named struct (checked at normalize)"), sub) } else { (cause, sub) })
        .collect();
    let mine: Vec<String> = c.rec.warnings.iter().map(ToString::to_string).collect();
    if mine != row.rwarn {
        found.push((format!("{name}: record warnings"), rec));
    }
    Ok(found)
}

fn check_outcome(world: &World, c: &Cand, rr: Option<&str>) -> Result<Vec<(String, String)>, ConversionError> {
    let rec = show(&c.source_sig);
    let Some(rr) = rr else { return Ok(vec![("records: no baseline row".into(), rec)]) };
    let rr: RecordRow = parse_row(rr)?;
    let mut found = Vec::new();
    if disposition_name(c.disposition) != rr.disposition {
        // Pass E (encode, insertion) is not run here: its failures are the baseline's alone.
        let cause = if rr.disposition == "failed" && rr.warnings.iter().any(|w| w.starts_with("write_error:")) { "E: baseline failed at encode (pass E not run)".to_string() } else { format!("records: mine {}, baseline {}", disposition_name(c.disposition), rr.disposition) };
        found.push((cause, rec.clone()));
        return Ok(found);
    }
    if c.seen != rr.seen {
        found.push(("records: seen".into(), rec.clone()));
    }
    let decisions: Vec<(String, String)> = c.decisions.iter().map(|d| (d.kind.to_string(), d.message.clone())).collect();
    if decisions != rr.decisions {
        found.push(("records: decisions".into(), rec.clone()));
    }
    let deferred: Vec<String> = c.deferred.iter().map(|(_, k)| match k {
        Deferred::FnvLegacyScripting => "FnvLegacyScripting".to_string(),
        Deferred::V2Pipeline => "V2Pipeline".to_string(),
    }).collect();
    if deferred != rr.deferred.iter().map(|(_, k)| k.clone()).collect::<Vec<_>>() {
        found.push(("records: deferred".into(), rec.clone()));
    }
    if c.warnings != rr.warnings {
        let kind = rr.warnings.iter().chain(&c.warnings).find(|w| !c.warnings.contains(w) || !rr.warnings.contains(w)).map_or("order", |w| w.split(':').next().unwrap_or(""));
        found.push((format!("records: run warnings ({kind})"), rec.clone()));
    }
    if rr.disposition == "translated" {
        let theirs: std::collections::BTreeSet<String> = rr.unresolved_source_refs.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
        let mine: std::collections::BTreeSet<String> = c.unresolved.iter().map(|k| world.names.render(*k)).collect();
        if mine != theirs {
            found.push(("records: unresolved source refs".into(), rec));
        }
    }
    Ok(found)
}

fn sub_of(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// A widening's expected difference, `delta:` (counted, not a mismatch): a widened record the baseline
/// dropped, or (after the upstream labels) a subrecord / unresolved-ref set of another record whose
/// remaining cause is a reference to a widened record now resolving.
fn widening(world: &World, cx: &Ctx<'_>, d: &conv_translate::default::Decoded, rr: Option<&str>, cause: &str, name: &str) -> Option<String> {
    if cause.starts_with("fitted:") {
        return None;
    }
    if cx.widened.contains(&d.trec.key) {
        let rr: RecordRow = parse_row(rr?).ok()?;
        return (rr.disposition == "dropped").then(|| format!("delta: widened {}: translated (the baseline dropped it: {})", show(&d.trec.sig), rr.decisions.first().map_or("", |x| x.0.as_str())));
    }
    let hits = |j: usize| d.trec.sites_in(j).any(|s| matches!(s.kind, conv_translate::site::SiteKind::FormRef(k) if cx.widened.contains(&k)));
    if cause.ends_with("unresolved source refs") {
        let rr: RecordRow = parse_row(rr?).ok()?;
        let theirs: FxHashSet<String> = rr.unresolved_source_refs.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
        let widened: FxHashSet<String> = cx.widened.iter().map(|k| world.names.render(*k)).collect();
        return theirs.iter().any(|t| widened.contains(t)).then(|| "delta: widened record referenced: the ref resolves (the baseline left it unresolved)".to_string());
    }
    let sub = sub_of(name);
    let any = (0..d.trec.subs.len()).filter(|&j| show(&d.trec.subs[j].sig) == sub).any(hits);
    any.then(|| format!("delta: widened record referenced: {} resolves (the baseline wrote it unresolved)", cause.split(':').next().unwrap_or("")))
}

/// Mismatches another lane's gate explains, relabelled `upstream:` (counted, not mismatches): a
/// subrecord (or the record warnings) the decoder already writes differently from the baseline's `decode`
/// row (the decode deltas), and `normalize`/`paths` differences the kernel gate labels a delta on the
/// baseline's own `target_hook` → `normalize` rows.
#[allow(clippy::too_many_arguments)]
fn attribute(world: &World, cx: &Ctx<'_>, kernel: &KernelCheck<'_>, decoder: &conv_translate::default::Decoder, decode_line: &str, rows: &Rows, i: u64, found: Vec<(String, String)>) -> Result<Vec<(String, String)>, ConversionError> {
    if found.iter().all(|(c, _)| c.starts_with("fitted:")) {
        return Ok(found);
    }
    let drow: StepRow = parse_row(decode_line)?;
    let rec = source_raw_id(world, &drow.src).and_then(|raw| world.source.read(raw)).ok_or(ConversionError::InvalidData("decode row: no source record".into()))?;
    let d = decoder.decode(world, &rec);
    let rr = rows.records.get(&i).map(String::as_str);
    if cx.widened.contains(&d.trec.key) {
        return Ok(found.into_iter().map(|(cause, name)| (widening(world, cx, &d, rr, &cause, &name).unwrap_or(cause), name)).collect());
    }
    let (subs, sites) = conv_translate::emit::encode_with(&world.source_defs, &world.source_defs, &cx.sflags, &rec.sig, &d.trec, &d.kinds, true);
    let sites: Vec<DumpSite> = sites.iter().map(|s| render_with(cx.names, s)).collect();
    let decode_bad: FxHashSet<String> = compare("", cx.names, (&d.trec, subs, sites), &drow, &|_| false).into_iter().map(|(_, n)| sub_of(&n).to_string()).collect();
    let rwarn_bad = d.trec.warnings.iter().map(ToString::to_string).ne(drow.rwarn.iter().cloned());
    let kernel_found = if found.iter().any(|(c, _)| c.starts_with("normalize:") || c.starts_with("paths:")) {
        let input: Option<StepRow> = rows.step[4].get(&i).map(|l| parse_row(l)).transpose()?;
        let norm: Option<StepRow> = rows.step[5].get(&i).map(|l| parse_row(l)).transpose()?;
        input.map(|input| kernel.check(&input, norm.as_ref())).unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(found
        .into_iter()
        .map(|(cause, name)| {
            let step = cause.split(':').next().unwrap_or("");
            if cause.ends_with("record warnings") && rwarn_bad {
                return (format!("upstream: {step}: decode delta (decode gate): record warnings"), name);
            }
            if !cause.ends_with("record warnings") && name.contains('.') && decode_bad.contains(sub_of(&name)) {
                return (format!("upstream: {step}: decode delta (decode gate) on this subrecord"), name);
            }
            if name == "IDLE.CTDA" && matches!(step, "pass_a" | "post" | "target_hook") && cause.ends_with("bytes") {
                return (format!("upstream: {step}: pass A label: CTDA parameter FormID the decoder types (mapped here; the old pass left it raw for the struct-FormID fixup)"), name);
            }
            if matches!(step, "normalize" | "paths") {
                let rec = name.split('.').next().unwrap_or(&name);
                if let Some((k, _)) = kernel_found.iter().find(|(k, n)| (k.starts_with("delta:") || k.starts_with("order:")) && (*n == name || n == rec || n.starts_with(&format!("{rec}@")))) {
                    return (format!("upstream: {step}: kernel gate label on the baseline's own row: {k}"), name);
                }
            }
            (widening(world, cx, &d, rr, &cause, &name).unwrap_or(cause), name)
        })
        .collect())
}

/// The chain gate over the main loop on `threads` workers (`TRANSLATE_LIST_CAUSE=<text>` prints the rows
/// whose cause or `REC.SUB` contains it); `drop` is the hook steps left out of `hooks` (the widenings
/// still on are labelled).
pub fn chain_gate(cap: &Capture, world: &mut World, hooks: &Hooks, drop: &[String], threads: usize) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let side = side(cap)?;
    let mut state = final_mapper(world, &side.mapper)?;
    let parts = Parts::new(world)?;
    let mut config = DriverConfig::for_pair(world);
    config.relocation = relocation_from_dump(cap, world)?;
    let skip = PairMap::for_pair(&world.config.source_game, &world.config.target_game)?.skip;
    for sig in &skip {
        if !super::planner::planned(&skip, sig) {
            config.excluded_bases.extend(world.source.form_ids(sig).iter().filter_map(|&raw| world.source_key(raw)));
        }
    }
    let names = world.names.clone();
    let widened = WIDENINGS.iter().filter(|(step, _)| !drop.iter().any(|d| d == step)).flat_map(|(_, sig)| world.source.form_ids(sig).iter().filter_map(|&raw| world.source_key(raw))).collect();
    let cx = Ctx { sflags: SchemaFlags::of(&world.source_defs), tflags: SchemaFlags::of(&world.target_defs), names: &names, widened };
    let mut report = GateReport { name: format!("chain {}->{} ({threads} workers)", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let mut decode = cap.lines("decode", false)?;
    let mut follow: Vec<Follow> = STEPS.iter().map(|s| Ok(Follow::new(Some(cap.lines(s, false)?), line_index))).collect::<Result<_, ConversionError>>()?;
    let mut records = Follow::new(Some(Lines::open(&cap.dir.join("records.jsonl.zst"))?), record_index);
    loop {
        let chunk = decode.chunk(CHUNK)?;
        let Some(last) = chunk.last() else { break };
        let last = line_index(last)?;
        let mut step: Vec<FxHashMap<u64, String>> = Vec::with_capacity(7);
        for f in &mut follow {
            step.push(f.upto(last)?);
        }
        let rows = Rows { step: step.try_into().map_err(|_| ConversionError::InvalidData("steps".into()))?, records: records.upto(last)? };
        let heads: Vec<(u64, String, Sig, u32)> = chunk
            .iter()
            .map(|l| {
                let r: Head = parse_row(l)?;
                let raw = source_raw_id(world, &r.src).ok_or_else(|| ConversionError::InvalidData(format!("i{} {}: no source record", r.i, r.src)))?;
                Ok((r.i, r.src, r.sig.as_bytes().try_into().map_err(|_| ConversionError::InvalidData("sig".into()))?, raw))
            })
            .collect::<Result<_, ConversionError>>()?;
        let lines: FxHashMap<u64, &str> = heads.iter().zip(&chunk).map(|(h, l)| (h.0, l.as_str())).collect();
        let w = &*world;
        let (mut cands, mut found): (Vec<Cand>, Vec<Vec<(String, String)>>) = pool.install(|| {
            heads
                .par_iter()
                .map(|(i, _, sig, raw)| {
                    let mut c = driver::p_pre(w, &parts, hooks, &config, *sig, *raw);
                    let mut found = Vec::new();
                    if c.live() {
                        found.extend(check_step(w, &cx, 0, &c, rows.step[0].get(i).map(String::as_str))?);
                        driver::p_map(w, &state, hooks, &mut c);
                        if c.live() {
                            found.extend(check_step(w, &cx, 1, &c, rows.step[1].get(i).map(String::as_str))?);
                        }
                    }
                    Ok((c, found))
                })
                .collect::<Result<Vec<_>, ConversionError>>()
        })?
        .into_iter()
        .unzip();
        if let Some(fatal) = cands.iter().find_map(|c| c.fatal.clone()) {
            return Err((fatal).into());
        }
        driver::pass_a(world, &parts, &mut state, hooks, &mut cands);
        let w = &*world;
        let kernel = KernelCheck::new(w);
        let results: Vec<Vec<(String, String)>> = pool.install(|| {
            heads
                .par_iter()
                .zip(cands.par_iter_mut())
                .zip(found.par_iter_mut())
                .map(|(((i, _, _, _), c), found)| {
                    let mut out = std::mem::take(found);
                    let reached_a = rows.step[1].contains_key(i) || c.live();
                    if c.live() {
                        out.extend(check_step(w, &cx, 2, c, rows.step[2].get(i).map(String::as_str))?);
                        for (k, hook) in [&hooks.post, &hooks.target].into_iter().enumerate() {
                            for h in hook {
                                let outcome = h(w, c);
                                if !c.apply(outcome) {
                                    break;
                                }
                            }
                            if !c.live() {
                                break;
                            }
                            out.extend(check_step(w, &cx, 3 + k, c, rows.step[3 + k].get(i).map(String::as_str))?);
                        }
                        if c.live() {
                            if let Normalized::Drop(_) = parts.kernel.normalize(Some(&c.source_sig), &mut c.rec, &mut c.kinds) {
                                c.disposition = Disposition::Dropped;
                            } else {
                                out.extend(check_step(w, &cx, 5, c, rows.step[5].get(i).map(String::as_str))?);
                                config.relocation.apply(&mut c.rec, &c.kinds);
                                out.extend(check_step(w, &cx, 6, c, rows.step[6].get(i).map(String::as_str))?);
                            }
                        }
                    } else if reached_a && rows.step[2].contains_key(i) {
                        out.push((format!("pass_a: mine {:?}, baseline kept it", c.disposition), show(&c.rec.sig)));
                    }
                    out.extend(check_outcome(w, c, rows.records.get(i).map(String::as_str))?);
                    attribute(w, &cx, &kernel, &parts.decoder, lines[i], &rows, *i, out)
                })
                .collect::<Result<Vec<_>, ConversionError>>()
        })?;
        let list = std::env::var("TRANSLATE_LIST_CAUSE").ok();
        for ((i, src, _, _), found) in heads.iter().zip(results) {
            if let Some(needle) = &list
                && found.iter().any(|(c, n)| c.contains(needle.as_str()) || n.contains(needle.as_str()))
            {
                println!("cause i{i} {src}: {:?}", found.iter().filter(|(c, n)| c.contains(needle.as_str()) || n.contains(needle.as_str())).collect::<Vec<_>>());
            }
            let (info, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|(c, _)| c.starts_with("fitted:") || c.starts_with("upstream:") || c.starts_with("delta:"));
            for (what, sub) in info {
                *report.info.entry(format!("{what} [{sub}]")).or_default() += 1;
            }
            report.add(*i, src, found);
        }
    }
    Ok(report)
}

#[derive(serde::Deserialize)]
struct Head {
    i: u64,
    src: String,
    sig: String,
}

/// The seeding gate: [`super::seed::seed_mappings`] against the baseline's final mapper table, and
/// [`super::seed::allocate_runtime_records`] (run on a fresh allocator, its fresh ids renamed to the
/// baseline's through the runtime source keys) against the records the baseline wrote, read from the
/// `after` tap plugin (`after_tap`).
pub fn seed_gate(cap: &Capture, world: &World, after_tap: &std::path::Path) -> Result<GateReport, ConversionError> {
    use conv_translate::driver::mapper::{EidIndex, Mapper, MapperState};
    use conv_translate::site::{FormKey, SiteKind};
    let mut report = GateReport { name: format!("seed {}->{}", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let side = side(cap)?;
    let mut names = world.names.clone();
    let mut baseline: FxHashMap<FormKey, FormKey> = FxHashMap::default();
    for (s, t) in &side.mapper.source_to_target {
        if let (Some(s), Some(t)) = (names.parse(s), names.parse(t)) {
            baseline.insert(s, t);
        }
    }
    for (n, (s, t)) in super::seed::seed_mappings(world).into_iter().enumerate() {
        let found = if baseline.get(&s) == Some(&t) { Vec::new() } else { vec![("seed: mapping differs from the baseline table".to_string(), names.render(s))] };
        report.add(n as u64, &names.render(s), found);
    }
    let mut state = MapperState::new(driver::mapper_options(world), std::sync::Arc::new(EidIndex::from_masters(&[], &[], &mut names)));
    let mut map = FxHashMap::default();
    let records = super::seed::allocate_runtime_records(world, &conv_translate::default::Decoder::new(world), &mut Mapper { state: &mut state, map: &mut map })?;
    let mut rename: FxHashMap<FormKey, FormKey> = FxHashMap::default();
    for (s, mine) in &map {
        match baseline.get(s) {
            Some(theirs) => {
                rename.insert(*mine, *theirs);
            }
            None => report.add(0, &names.render(*s), vec![("seed: runtime source key not in the baseline table".into(), names.render(*s))]),
        }
    }
    let plugin = conv_core::plugin::Plugin::open(after_tap).map_err(|e| ConversionError::context(format!("{}: {e}", after_tap.display()), e))?;
    let mut emitter = conv_translate::emit::Emitter::new(&cap.run.target_game, &cap.run.target_masters, None);
    let tflags = SchemaFlags::of(&world.target_defs);
    for g in records {
        let mut trec = g.trec;
        let Some(key) = rename.get(&trec.key).copied() else { continue };
        trec.key = key;
        for site in &mut trec.sites {
            if let SiteKind::FormRef(k) = &mut site.kind
                && let Some(t) = rename.get(k)
            {
                *k = *t;
            }
        }
        let rec = emitter.emit(&world.target_defs, &world.source_defs, &tflags, &names, &trec.sig, &trec, &g.kinds);
        let theirs = plugin.read(rec.form_id);
        let found = match theirs {
            None => vec![("seed: no record in the after tap".to_string(), show(&rec.sig))],
            Some(t) if t.sig != rec.sig || t.subs.len() != rec.subs.len() => vec![(format!("seed: shape {:?} vs {:?}", rec.subs.iter().map(|s| show(&s.sig)).collect::<Vec<_>>(), t.subs.iter().map(|s| show(&s.sig)).collect::<Vec<_>>()), show(&rec.sig))],
            Some(t) => rec.subs.iter().zip(&t.subs).filter(|(a, b)| a != b).map(|(a, b)| (format!("seed: bytes {} vs {}", hex(&a.data), hex(&b.data)), format!("{}.{}", show(&rec.sig), show(&a.sig)))).collect(),
        };
        report.add(u64::from(rec.form_id), &names.render(key), found);
    }
    Ok(report)
}

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}
