//! Gates: the pair map (`pre` → `map`) and the FO4 target hook (`post` → `target_hook`), each on every row of
//! the main loop and the FO76 quest-child tail.
//!
//! The input row is rebuilt into a `TRec` plus kinds by [`input_in`] (the `pre` row in the source schema's dump
//! form, the `post` row in the target's); the output is written in the target dump form and compared with the
//! baseline's row (FormRef values included), the record's warning list too. Records the map stops are compared
//! with `records.jsonl.zst` (disposition, decision, deferral, the unsupported-target warning). FO76 EditorID
//! collision renames (pass P after the map) are applied from the baseline's warning (the driver gate covers the
//! rename itself).
//!
//! Labels: *rt* = the input row does not survive the gate's own rebuild (not this step); *admit* = an admit
//! hook let the record through `skip_records` (`Cand::ignore_skip`, set here from the baseline); *fitted* = a
//! rule-built struct written at the FO4 layout where the baseline row holds the widened form (checked equal to
//! the row laid back out, as the kernel gate does).

use conv_core::error::ConversionError;
use std::collections::BTreeSet;

use rayon::prelude::*;

use super::driver_gate::{compare, explain, explain_rows, pool, record_index, Follow};
use super::gate::{show, source_raw_id, GateReport};
use super::kernel_gate::{dump_of, input_in, kernel_input, line_index, render_with};
use super::load::{parse_row, Capture, DumpSite, Lines, RecordRow, StepRow};
use crate::default::{Decoder, Kind};
use crate::driver::{collision, Cand, Disposition};
use crate::maps::layouts::{self, SourceFamily};
use crate::maps::{target, PairMap};
use crate::site::PluginNames;
use crate::slots::SchemaFlags;
use crate::world::{Deferred, Verdict, World};

const CHUNK: usize = 4096;

struct Ctx<'w> {
    world: &'w World,
    decoder: Decoder,
    map: PairMap,
    sflags: SchemaFlags,
    tflags: SchemaFlags,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Map,
    Target,
    Layouts,
    TxstLayout,
}

impl Step {
    fn files(self) -> (&'static str, &'static str) {
        match self {
            Step::Map => ("pre", "map"),
            Step::Target => ("post", "target_hook"),
            Step::Layouts => ("pre", "map"),
            Step::TxstLayout => ("map", "post"),
        }
    }
}

fn round_trip(names: &PluginNames, mine: (&crate::rec::TRec, Vec<conv_core::plugin::Sub>, Vec<DumpSite>), row: &StepRow) -> BTreeSet<String> {
    compare("", names, mine, row, &|_| false).into_iter().map(|(_, n)| n).collect()
}

fn check(cx: &Ctx<'_>, step: Step, row: &StepRow, out: Option<&StepRow>, rr: Option<&RecordRow>, norm: Option<&StepRow>) -> Vec<(String, String)> {
    let world = cx.world;
    let Some(rec) = source_raw_id(world, &row.src).and_then(|raw| world.source.read(raw)) else {
        return vec![("lookup: source record".into(), row.sig.clone())];
    };
    let d = cx.decoder.decode(world, &rec);
    if matches!(step, Step::Layouts | Step::TxstLayout) {
        return check_layout(cx, step, row, out, &d, rec.sig);
    }
    let mut names = world.names.clone();
    let mut origins = Vec::new();
    let (defs, flags) = match step {
        Step::Map => (&world.source_defs, &cx.sflags),
        _ => (&world.target_defs, &cx.tflags),
    };
    let (mut trec, kinds) = input_in(world, defs, &mut names, flags, &d, row, &mut origins);
    trec.flags = row.flags;
    if let Some(fk) = row.fk.as_deref().and_then(|t| names.parse(t)) {
        trec.key = fk;
    }
    let (rs, rsites) = crate::emit::encode_with(defs, &world.source_defs, flags, &rec.sig, &trec, &kinds, true);
    let rsites: Vec<DumpSite> = rsites.iter().map(|s| render_with(&names, s)).collect();
    let rt = round_trip(&names, (&trec, rs, rsites), row);
    let _ = &rt;
    let before = (trec.clone(), kinds.clone());
    let mut c = Cand::new(d.trec.key, trec, kinds);
    c.source_sig = rec.sig;
    c.seen = true;
    let rec_name = row.sig.trim_end().to_string();
    let mut found = Vec::new();
    match step {
        Step::Map => {
            let skipped_by_run = format!("sig {} in skip_records", show(&c.rec.sig));
            if !cx.map.skip.contains(&c.rec.sig) && rr.is_some_and(|r| r.decisions.iter().any(|(k, m)| k == "skip_records" && *m == skipped_by_run)) {
                return vec![("admit: run-level skip_records (--exclude-record; the caller adds them to PairMap::skip)".into(), rec_name)];
            }
            // The creature-imagespace pre hook's own warning, which the projection reads.
            if row.rwarn.iter().any(|w| w == "fnv_creature_imagespace_curves_preserved") {
                c.rec.warnings.push(crate::world::Warning::new("fnv_creature_imagespace_curves_preserved", ""));
            }
            if cx.map.skip.contains(&c.rec.sig) && (out.is_some() || rr.is_some_and(|r| !r.decisions.iter().any(|(k, _)| k == "skip_records"))) {
                c.ignore_skip = true;
                found.push(("admit: skip_records bypassed by an admit hook (ignore_skip from the baseline)".into(), rec_name.clone()));
            }
            let outcome = cx.map.apply(world, &mut c);
            let verdict = outcome.verdict.clone();
            if c.apply(outcome) && world.target_defs.rec(&c.rec.sig).is_none() {
                c.warnings.push(format!("unsupported_target_record:{} not in {} generated schema", show(&c.rec.sig), world.config.target_game));
                c.disposition = Disposition::Dropped;
            }
            if c.live()
                && let Some((_, new)) = rr.and_then(|r| r.warnings.iter().find_map(|w| w.strip_prefix("fo76_target_edid_collision_renamed:")).and_then(|s| s.split_once("->")))
            {
                collision::set_editor_id(&mut c.rec, &mut c.kinds, new);
            }
            if c.live() && rr.is_none()
                && let (Some(out), Some(mine)) = (out.and_then(|o| o.eid.as_deref()), collision::editor_id(&c.rec))
                && out != mine && out.starts_with(&format!("{mine}fo76"))
            {
                // Tail rows have no outcome row: the rename is the map row's own EditorID.
                collision::set_editor_id(&mut c.rec, &mut c.kinds, out);
            }
            match (c.disposition, out) {
                (Disposition::Translated, Some(_)) => {}
                (Disposition::Translated, None) => {
                    if rr.is_some_and(|r| r.decisions.iter().any(|(k, _)| k == "starfield_mvp_record_fence")) {
                        return vec![("admit: Starfield MVP record fence removed (widened; what stays out goes to PairMap::skip)".into(), rec_name)];
                    }
                    let why = rr.map_or("tail: no map row".to_string(), |r| format!("{} {:?}", r.disposition, r.decisions.first().map(|d| &d.0)));
                    found.push((format!("map: kept, baseline {why}"), rec_name.clone()));
                    return found;
                }
                (_, Some(_)) => {
                    found.push((format!("map: {:?} ({:?}), baseline kept it", c.disposition, c.decisions.first().map(|d| d.kind)), rec_name.clone()));
                    return found;
                }
                (mine, None) => {
                    if let Some(rr) = rr {
                        let same = match (&verdict, mine) {
                            (Verdict::Drop(dec), _) => rr.disposition == "dropped" && rr.decisions.iter().any(|(k, m)| k == dec.kind && *m == dec.message),
                            (Verdict::Defer(k), _) => rr.disposition == "deferred" && rr.deferred.iter().any(|(_, kind)| kind == deferred_name(*k)),
                            (Verdict::Keep, Disposition::Dropped) => rr.disposition == "dropped" && c.warnings.iter().all(|w| rr.warnings.contains(w)),
                            _ => false,
                        };
                        if !same {
                            found.push((format!("map: {mine:?}, baseline {} {:?}", rr.disposition, rr.decisions.first().map(|d| &d.0)), rec_name.clone()));
                        }
                    }
                    return found;
                }
            }
        }
        Step::Target => {
            target::run(world, &mut c);
        }
        Step::Layouts | Step::TxstLayout => unreachable!(),
    }
    let Some(out) = out else {
        return vec![("no baseline output row".into(), rec_name)];
    };
    let (subs, sites) = dump_of(world, &names, &cx.tflags, &c.source_sig, &c.rec, &c.kinds);
    if explain(row.i) {
        explain_rows(row.i, (&subs, &sites), out, &format!("rwarn mine {:?} baseline {:?}", c.rec.warnings.iter().map(ToString::to_string).collect::<Vec<_>>(), out.rwarn));
    }
    let source_size = |sig: &[u8; 4]| world.source_defs.rec(&c.source_sig).and_then(|r| r.first(sig)).and_then(|i| world.source_defs.rec(&c.source_sig)?.def(i).fixed_size());
    let mentioned = |sig: &[u8; 4], kind: Kind| match step {
        Step::Map => cx.map.mentions(&c.source_sig, sig, kind),
        _ => target::mentions(&c.rec.sig, sig),
    };
    let mut expected: Option<(crate::rec::TRec, Vec<Kind>)> = None;
    let mut label_of = |j: usize| -> Option<&'static str> {
        let (a, b) = (&subs[j], &out.subs[j]);
        let k = a.data.iter().rposition(|&x| x != 0).map_or(0, |p| p + 1);
        // A hook value longer than the source definition: the input row's dump kept only that many bytes.
        if step == Step::Map && a.data.len() == b.data.len() && source_size(&a.sig).is_some_and(|n| n >= k && n < b.data.len() && a.data[..n] == b.data[..n]) {
            return Some("dump: pre-hook value longer than the source definition, clamped in the input row (not this step)");
        }
        let untouched = before.0.subs.iter().zip(&before.1).enumerate().any(|(i, (s, kind))| *s == c.rec.subs[j] && *kind == c.kinds[j] && before.0.sites_in(i).map(|x| (x.off, &x.kind)).eq(c.rec.sites_in(j).map(|x| (x.off, &x.kind))));
        if rt.contains(&format!("{}.{}", show(&before.0.sig), show(&a.sig))) && untouched {
            return Some("rt: input row does not survive the gate round trip (not this step)");
        }
        if untouched && !mentioned(&a.sig, c.kinds[j]) {
            return Some("hook value: left as is by this step, the dump rows cannot carry it (owner: the hook's lane)");
        }
        if c.kinds[j] == Kind::Fitted && !untouched {
            let e = expected.get_or_insert_with(|| {
                let mut o = Vec::new();
                let mut n = names.clone();
                kernel_input(world, &mut n, &cx.tflags, &d, out, &mut o)
            });
            if e.0.subs.get(j).is_some_and(|s| s.data == c.rec.subs[j].data) {
                return Some("fitted: rule-built struct at the FO4 layout (row laid back out matches)");
            }
            let nth = subs[..j].iter().filter(|s| s.sig == a.sig).count();
            if norm.and_then(|n| n.subs.iter().filter(|s| s.sig == a.sig).nth(nth)).is_some_and(|s| s.data == a.data) {
                return Some("fitted: equals the baseline's normalised value (the map row holds the old named struct)");
            }
        }
        None
    };
    let mut labels: Vec<Option<&'static str>> = Vec::new();
    let differs: Vec<usize> = if subs.len() == out.subs.len() && subs.iter().zip(&out.subs).all(|(a, b)| a.sig == b.sig) {
        (0..subs.len()).filter(|&j| subs[j].data != out.subs[j].data || sites.iter().filter(|s| s.sub as usize == j).ne(out.sites.iter().filter(|s| s.sub as usize == j))).collect()
    } else {
        Vec::new()
    };
    for &j in &differs {
        labels.push(label_of(j));
    }
    for (cause, name) in compare("", &names, (&c.rec, subs.clone(), sites.clone()), out, &|_| false) {
        let sig = name.rsplit('.').next().unwrap_or("");
        let mine: Vec<Option<&'static str>> = differs.iter().zip(&labels).filter(|(j, _)| show(&subs[**j].sig) == sig).map(|(_, l)| *l).collect();
        let label = match mine.first() {
            Some(Some(l)) if mine.iter().all(|x| x == &Some(*l)) && (cause == "bytes" || cause.starts_with("site")) => l.to_string(),
            _ => cause,
        };
        found.push((label, name));
    }
    let mut mine = row.rwarn.clone();
    for w in c.rec.warnings.iter().map(ToString::to_string) {
        if !mine.contains(&w) {
            mine.push(w);
        }
    }
    if mine != out.rwarn {
        found.push(("record warnings".into(), rec_name));
    }
    found
}

fn family(source_game: &str) -> Option<SourceFamily> {
    match source_game {
        "fnv" | "fo3" => Some(SourceFamily::LegacyFallout),
        "skyrimse" => Some(SourceFamily::SkyrimSe),
        "starfield" => Some(SourceFamily::Starfield),
        _ => None,
    }
}

fn pre_layout(source_game: &str, c: &mut Cand) -> Option<&'static [&'static [u8; 4]]> {
    const EFSH: &[&[u8; 4]] = &[b"ICON", b"ICO2", b"NAM7", b"NAM8", b"NAM9", b"DATA", b"DNAM"];
    let family = family(source_game);
    match (&c.rec.sig, family) {
        (b"REFR", Some(_)) => layouts::normalize_refr_xloc(c),
        (b"EFSH", Some(f)) => layouts::normalize_efsh(c, f),
        (b"PROJ", Some(SourceFamily::SkyrimSe)) => layouts::normalize_skyrim_proj(c),
        (b"WTHR", Some(SourceFamily::LegacyFallout)) => layouts::normalize_legacy_wthr(c),
        (b"IMGS", Some(SourceFamily::LegacyFallout)) => layouts::normalize_legacy_imgs(c),
        (b"WATR", Some(SourceFamily::LegacyFallout)) => layouts::normalize_legacy_watr(c),
        (b"WATR", None) if source_game == "fo76" => layouts::normalize_fo76_watr(c),
        _ => return None,
    }
    Some(match (&c.rec.sig, family) {
        (b"REFR", _) => &[b"XLOC"],
        (b"EFSH", _) => EFSH,
        (b"PROJ", _) => &[b"DATA", b"DNAM", b"NAM2"],
        (b"WTHR", _) => &[],
        (b"IMGS", _) => &[b"HNAM", b"CNAM", b"TNAM", b"DNAM", b"ENAM"],
        (b"WATR", Some(_)) => &[b"DATA", b"DNAM", b"NNAM", b"MNAM", b"NAM0", b"NAM1", b"NAM2", b"NAM3", b"NAM4"],
        _ => &[b"DNAM", b"NAM2", b"NAM3", b"NAM4"],
    })
}

fn owned(subs: &[conv_core::plugin::Sub], rec: &[u8; 4], sigs: &[&[u8; 4]]) -> Vec<(String, Vec<u8>)> {
    subs.iter().filter(|s| rec == b"WTHR" || sigs.contains(&&s.sig)).map(|s| (show(&s.sig), s.data.clone())).collect()
}

fn check_layout(cx: &Ctx<'_>, step: Step, row: &StepRow, out: Option<&StepRow>, d: &crate::default::Decoded, source_sig: [u8; 4]) -> Vec<(String, String)> {
    let world = cx.world;
    let rec_name = row.sig.trim_end().to_string();
    let mut names = world.names.clone();
    let (c, sigs) = match step {
        Step::Layouts => {
            let mut c = Cand::new(d.trec.key, d.trec.clone(), d.kinds.clone());
            c.source_sig = source_sig;
            c.seen = true;
            c.ignore_skip = true;
            let Some(sigs) = pre_layout(&world.config.source_game, &mut c) else { return Vec::new() };
            let outcome = cx.map.apply(world, &mut c);
            if !c.apply(outcome) {
                return Vec::new();
            }
            (c, sigs)
        }
        _ => {
            let Some(family) = family(&world.config.source_game).filter(|f| *f != SourceFamily::Starfield && row.sig.trim_end() == "TXST") else { return Vec::new() };
            let mut origins = Vec::new();
            let (trec, kinds) = input_in(world, &world.target_defs, &mut names, &cx.tflags, d, row, &mut origins);
            let mut c = Cand::new(d.trec.key, trec, kinds);
            c.source_sig = source_sig;
            layouts::normalize_txst_smooth_spec(&mut c, family);
            (c, &[b"TX02", b"TX07"][..])
        }
    };
    let Some(out) = out else { return Vec::new() };
    let (subs, _) = dump_of(world, &names, &cx.tflags, &c.source_sig, &c.rec, &c.kinds);
    let (mine, theirs) = (owned(&subs, &c.rec.sig, sigs), owned(&out.subs, &c.rec.sig, sigs));
    let mut found = vec![(format!("checked: {rec_name}"), rec_name.clone())];
    if mine == theirs {
        return found;
    }
    if explain(row.i) {
        eprintln!("layout {} mine {:?}\n baseline {:?}", row.i, mine.iter().map(|(s, d)| (s, d.len())).collect::<Vec<_>>(), theirs.iter().map(|(s, d)| (s, d.len())).collect::<Vec<_>>());
    }
    let sig_names: BTreeSet<&String> = mine.iter().chain(&theirs).map(|(s, _)| s).collect();
    for s in sig_names {
        let a: Vec<_> = mine.iter().filter(|(x, _)| x == s).collect();
        let b: Vec<_> = theirs.iter().filter(|(x, _)| x == s).collect();
        if a != b {
            found.push((if a.len() == b.len() { "layout: bytes".into() } else { "layout: count".into() }, format!("{rec_name}.{s}")));
        }
    }
    if found.len() == 1 {
        found.push(("layout: order".into(), rec_name));
    }
    found
}

fn deferred_name(k: Deferred) -> &'static str {
    match k {
        Deferred::FnvLegacyScripting => "FnvLegacyScripting",
        Deferred::V2Pipeline => "V2Pipeline",
    }
}

pub fn map_gate(cap: &Capture, world: &World, step: Step, threads: usize, tail: bool) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let cx = Ctx {
        world,
        decoder: Decoder::new(world),
        map: PairMap::for_pair(&world.config.source_game, &world.config.target_game)?,
        sflags: SchemaFlags::of(&world.source_defs),
        tflags: SchemaFlags::of(&world.target_defs),
    };
    let (input, output) = step.files();
    let mut report = GateReport {
        name: format!("{}{output}{} {}->{} ({threads} workers)", if matches!(step, Step::Layouts | Step::TxstLayout) { "layouts → " } else { "" }, if tail { " tail" } else { "" }, cap.run.source_game, cap.run.target_game),
        ..GateReport::default()
    };
    let mut rows = cap.lines(input, tail)?;
    let mut outs = Follow::new(Some(cap.lines(output, tail)?), line_index);
    let mut recs = Follow::new((!tail && step == Step::Map).then(|| Lines::open(&cap.dir.join("records.jsonl.zst"))).transpose()?, record_index);
    let mut norms = Follow::new((step == Step::Map).then(|| cap.lines("normalize", tail)).transpose()?, line_index);
    loop {
        let chunk = rows.chunk(CHUNK)?;
        let Some(last) = chunk.last() else { break };
        let last = line_index(last)?;
        let (out_rows, rec_rows, norm_rows) = (outs.upto(last)?, recs.upto(last)?, norms.upto(last)?);
        let results: Vec<Result<(u64, String, Vec<(String, String)>), ConversionError>> = pool.install(|| {
            chunk
                .par_iter()
                .map(|line| {
                    let row: StepRow = parse_row(line)?;
                    let out: Option<StepRow> = out_rows.get(&row.i).map(|l| parse_row(l)).transpose()?;
                    let rr: Option<RecordRow> = rec_rows.get(&row.i).map(|l| parse_row(l)).transpose()?;
                    let norm: Option<StepRow> = norm_rows.get(&row.i).map(|l| parse_row(l)).transpose()?;
                    Ok((row.i, row.src.clone(), check(&cx, step, &row, out.as_ref(), rr.as_ref(), norm.as_ref())))
                })
                .collect()
        });
        for r in results {
            let (i, src, found) = r?;
            let (info, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|(c, _)| c.starts_with("admit:") || c.starts_with("fitted:") || c.starts_with("checked:"));
            for (what, _) in info {
                *report.info.entry(what).or_default() += 1;
            }
            report.add(i, &src, found);
        }
    }
    Ok(report)
}
