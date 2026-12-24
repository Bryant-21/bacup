//! The emit step gate: every `encode` row (main, then the quest-child tail, in the order pass E ran) is
//! rebuilt from the `paths` row of the same record by [`Emitter::bind`] and must equal it: header (form id,
//! flags, version control, form version) and every subrecord's bytes. String ids are allocated serially in that
//! order, starting from the target tables pass E started with (the final tables minus the default-language ids
//! no other language holds, which only pass E's allocator writes); the tables at the end must equal the dumped
//! ones.
//!
//! The input rows are in dump form (encoded, sites at placeholders), so this gates binding, TPTA, CK limits and
//! the header; the encoder half ([`crate::emit::encode`]) is what the kernel gate writes its output with. Also
//! counted, not mismatches here: delta (code-page zstrings the baseline re-wrote as UTF-8 and pass E keeps) and
//! CELL `LTMP` from source to output.

use conv_core::error::ConversionError;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::{Rec, Sub};
use conv_core::strings::{Kind as Table, StringTables};

use super::gate::{show, source_raw_id, GateReport};
use super::load::{parse_row, Capture, DumpSite, DumpStrings, Lines, RunInfo, StepRow};
use crate::emit::Emitter;
use crate::rec::TRec;
use crate::site::{FormKey, LStr, PluginNames, Site, SiteKind};
use crate::world::World;

pub fn initial_strings(dumped: &DumpStrings) -> (StringTables, FxHashSet<u32>) {
    let default = dumped.default_language.trim();
    let others: FxHashSet<u32> = dumped.by_language.iter().filter(|(l, _)| l.as_str() != default).flat_map(|(_, rows)| rows.iter().map(|(id, _)| *id)).collect();
    let allocated: FxHashSet<u32> =
        if others.is_empty() { FxHashSet::default() } else { dumped.by_language.get(default).into_iter().flatten().map(|(id, _)| *id).filter(|id| !others.contains(id)).collect() };
    let languages = dumped.by_language.iter().map(|(l, rows)| (l.clone(), rows.iter().filter(|(id, _)| !allocated.contains(id)).cloned().collect()));
    let kinds = dumped.table_types.iter().filter(|(id, _)| !allocated.contains(id)).filter_map(|(id, t)| Some((*id, Table::from_ext(t)?)));
    (StringTables::new(default, languages, kinds), allocated)
}

fn sites(names: &mut PluginNames, dumped: &[DumpSite]) -> Vec<Site> {
    let mut out: Vec<Site> = dumped
        .iter()
        .filter_map(|s| {
            let kind = match s.kind {
                'f' if s.value.is_empty() => return None,
                'f' => SiteKind::FormRef(names.parse(&s.value)?),
                't' => SiteKind::LStr(LStr::Text(s.value.clone())),
                'i' => SiteKind::LStr(LStr::Id(s.value.parse().ok()?)),
                _ => return None,
            };
            Some(Site { sub: s.sub, off: s.off, kind })
        })
        .collect();
    out.sort_by_key(|s| (s.sub, s.off));
    out
}

pub(crate) fn head(names: &mut PluginNames, sig: &str, key: FormKey, flags: u32, subs: Vec<Sub>, dumped: &[DumpSite]) -> Option<TRec> {
    let sites = sites(names, dumped);
    Some(TRec { sig: sig.as_bytes().try_into().ok()?, key, flags, version_control: 0, form_version: 0, version2: 0, subs, sites, warnings: Vec::new() })
}

pub(crate) fn written(row: &StepRow) -> Option<Rec> {
    Some(Rec {
        sig: row.sig.as_bytes().try_into().ok()?,
        form_id: row.fid?,
        flags: row.flags,
        version_control: row.vc?,
        form_version: row.fv?,
        version2: 0,
        subs: row.subs.clone(),
    })
}

pub(crate) fn compare(mine: &Rec, theirs: &Rec, input: &TRec) -> Vec<(String, String)> {
    let rec = show(&theirs.sig);
    let mut found = Vec::new();
    for (what, a, b) in [("form id", mine.form_id, theirs.form_id), ("flags", mine.flags, theirs.flags), ("version control", mine.version_control, theirs.version_control), ("form version", u32::from(mine.form_version), u32::from(theirs.form_version))] {
        if a != b {
            found.push((format!("header {what}"), rec.clone()));
        }
    }
    if mine.subs.len() != theirs.subs.len() || mine.subs.iter().zip(&theirs.subs).any(|(a, b)| a.sig != b.sig) {
        let snam = |r: &Rec| r.subs.iter().filter(|s| s.sig == *b"SNAM").count();
        let rest = |r: &Rec| r.subs.iter().filter(|s| s.sig != *b"SNAM").map(|s| (s.sig, s.data.clone())).collect::<Vec<_>>();
        let term_marker = mine.sig == *b"TERM" && !mine.subs.iter().any(|s| s.sig == *b"XMRK") && snam(mine) == snam(theirs) + 1 && rest(mine) == rest(theirs);
        // the delta: the kernel drops these in pass F; the baseline's pass F kept them and its encode pass
        // dropped them, so the baseline's `paths` row still holds them.
        found.push(if term_marker {
            ("delta:term marker parameters without XMRK (baseline: dropped at encode; kernel: dropped in pass F)".into(), format!("{rec}.SNAM"))
        } else {
            ("sub-list".into(), rec)
        });
        return found;
    }
    for (j, (a, b)) in mine.subs.iter().zip(&theirs.subs).enumerate() {
        if a.data != b.data {
            let cause = match input.sites_in(j).next().map(|s| &s.kind) {
                Some(SiteKind::LStr(_)) => "bytes: lstring id",
                Some(SiteKind::FormRef(_)) => "bytes: FormRef",
                None => "bytes",
            };
            found.push((cause.into(), format!("{rec}.{}", show(&a.sig))));
        }
    }
    found
}

fn census(world: &World, row: &StepRow) -> (Vec<String>, Option<&'static str>) {
    let Some(source) = source_raw_id(world, &row.src).and_then(|raw| world.source.read(raw)) else { return (Vec::new(), None) };
    let mut code_page = Vec::new();
    for s in &source.subs {
        let cut = &s.data[..s.data.iter().position(|&b| b == 0).unwrap_or(s.data.len())];
        if std::str::from_utf8(cut).is_ok() {
            continue;
        }
        let utf8: Vec<u8> = cut.iter().map(|&b| b as char).collect::<String>().into_bytes();
        if row.subs.iter().any(|o| o.sig == s.sig && o.data.strip_suffix(&[0]) == Some(utf8.as_slice())) {
            code_page.push(format!("{}.{}", row.sig, show(&s.sig)));
        }
    }
    let ltmp = (row.sig == "CELL").then(|| {
        let out = row.subs.iter().any(|s| s.sig == *b"LTMP");
        match (source.first(b"LTMP").map(|d| d.iter().all(|&b| b == 0)), out) {
            (None, false) => "CELL: no LTMP in source or output",
            (None, true) => "CELL: LTMP added",
            (Some(true), true) => "CELL: null LTMP kept",
            (Some(true), false) => "CELL: null LTMP dropped (normalise drops a null optional FormID)",
            (Some(false), true) => "CELL: LTMP kept",
            (Some(false), false) => "CELL: non-null LTMP lost",
        }
    });
    (code_page, ltmp)
}

fn line_index(line: &str) -> Result<u64, ConversionError> {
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

struct Parsed {
    encode: StepRow,
    paths: Option<StepRow>,
    code_page: Vec<String>,
    ltmp: Option<&'static str>,
}

pub fn emit_gate(cap: &Capture, world: &World, threads: usize) -> Result<GateReport, ConversionError> {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(ConversionError::external)?;
    let dumped = cap.strings()?;
    let (strings, expected) = initial_strings(&dumped);
    let mut emitter = Emitter::new(&cap.run.target_game, &cap.run.target_masters, dumped.target_localized.then_some(strings));
    let mut names = world.names.clone();
    for name in cap.run.target_masters.iter().chain([&cap.run.output_plugin]) {
        names.intern(name);
    }
    let mut report = GateReport { name: format!("emit {}->{} ({} workers)", cap.run.source_game, cap.run.target_game, threads), ..GateReport::default() };
    let mut code_page: FxHashMap<String, u64> = FxHashMap::default();
    let mut ltmp: FxHashMap<&'static str, u64> = FxHashMap::default();
    for tail in [false, true] {
        let Ok(mut encode) = cap.lines("encode", tail) else { continue };
        let mut paths = Follow { lines: cap.lines("paths", tail)?, pending: None };
        let part = if tail { "tail " } else { "" };
        let (mut seen, mut last) = (0u64, None::<u64>);
        loop {
            let chunk = encode.chunk(4096)?;
            let Some(end) = chunk.last() else { break };
            let inputs = paths.upto(line_index(end)?)?;
            let parsed: Vec<Result<Parsed, ConversionError>> = pool.install(|| {
                chunk
                    .par_iter()
                    .map(|line| {
                        let encode: StepRow = parse_row(line)?;
                        let paths = inputs.get(&encode.i).map(|l| parse_row::<StepRow>(l)).transpose()?;
                        let (code_page, ltmp) = census(world, &encode);
                        Ok(Parsed { encode, paths, code_page, ltmp })
                    })
                    .collect()
            });
            seen += inputs.len() as u64;
            for p in parsed {
                let Parsed { encode, paths, code_page: found_code_page, ltmp: cell } = p?;
                if last.is_some_and(|l| l >= encode.i) {
                    return Err(ConversionError::InvalidData(format!("{part}encode rows out of order at i{}", encode.i)));
                }
                last = Some(encode.i);
                seen -= u64::from(paths.is_some());
                for k in found_code_page {
                    *code_page.entry(k).or_default() += 1;
                }
                if let Some(what) = cell {
                    *ltmp.entry(what).or_default() += 1;
                }
                let found = check(&mut emitter, &mut names, &cap.run, &encode, paths.as_ref(), &mut report);
                report.add(encode.i, &encode.src, found);
            }
        }
        // `seen` counts paths rows without an encode row (never reached pass E).
        seen += paths.upto(u64::MAX)?.len() as u64;
        if seen > 0 {
            *report.info.entry(format!("{part}paths rows with no encode row (not inserted)")).or_default() += seen;
        }
    }
    let mut code_page: Vec<(String, u64)> = code_page.into_iter().collect();
    code_page.sort();
    for (k, n) in code_page {
        report.info.insert(format!("delta:code-page zstring the baseline wrote as UTF-8, kept by pass E: {k}"), n);
    }
    for (what, n) in ltmp {
        report.info.insert(what.into(), n);
    }
    if let Some(strings) = &emitter.strings {
        compare_strings(strings, &dumped, &expected, &mut report);
    }
    Ok(report)
}

fn check(emitter: &mut Emitter, names: &mut PluginNames, run: &RunInfo, encode: &StepRow, paths: Option<&StepRow>, report: &mut GateReport) -> Vec<(String, String)> {
    let rec = encode.sig.clone();
    if encode.dropped_at_encode {
        return vec![("dropped at encode (target-only normalise)".into(), rec)];
    }
    let Some(paths) = paths else { return vec![("no paths row".into(), rec)] };
    if paths.err.is_some() {
        return vec![("paths row has an encode error".into(), rec)];
    }
    let Some(input) = paths.fk.as_deref().and_then(|k| names.parse(k)).and_then(|key| head(names, &paths.sig, key, paths.flags, paths.subs.clone(), &paths.sites)) else {
        return vec![("input: unreadable key or signature".into(), rec)];
    };
    let own = emitter.raw(names, input.key);
    let mut found = Vec::new();
    // A tail encode can insert more than one record (the XDI player INFO first): the others are
    // replayed from their own rows so string ids stay in order.
    for theirs in std::iter::once(encode).chain(&encode.extra) {
        let Some(want) = written(theirs) else {
            found.push(("baseline row: unreadable header".into(), rec.clone()));
            continue;
        };
        if want.form_id == own && want.sig == input.sig {
            let mine = emitter.bind(names, &input, input.subs.clone(), &input.sites);
            found.extend(compare(&mine, &want, &input));
            continue;
        }
        *report.info.entry("tail records generated at encode, replayed from their encode row".into()).or_default() += 1;
        let master = run.target_masters.get((want.form_id >> 24) as usize).unwrap_or(&run.output_plugin);
        let key = FormKey { plugin: names.intern(master), local: want.form_id & 0x00FF_FFFF };
        let Some(replay) = head(names, &theirs.sig, key, want.flags, want.subs.clone(), &theirs.sites) else { continue };
        let mine = emitter.bind(names, &replay, replay.subs.clone(), &replay.sites);
        found.extend(compare(&mine, &want, &replay).into_iter().map(|(c, s)| (format!("replayed generated record: {c}"), s)));
    }
    found
}

pub fn compare_strings(mine: &StringTables, dumped: &DumpStrings, expected: &FxHashSet<u32>, report: &mut GateReport) {
    let mut add = |what: &str, n: u64| {
        if n > 0 {
            report.info.insert(what.into(), n);
        }
    };
    let allocated: FxHashSet<u32> = mine.touched().into_iter().collect();
    add("strings: ids allocated by pass E", allocated.len() as u64);
    add("strings: ids the baseline allocated", expected.len() as u64);
    let default = dumped.default_language.trim();
    let mut text = 0;
    for (lang, rows) in &dumped.by_language {
        text += rows.iter().filter(|(id, t)| mine.get(lang, *id) != Some(t.as_str())).count() as u64;
    }
    let kinds: FxHashMap<u32, &str> = dumped.table_types.iter().map(|(id, t)| (*id, t.as_str())).collect();
    let kind = allocated.iter().filter(|id| mine.kind(**id).map(|k| k.ext().to_ascii_lowercase()).as_deref() != kinds.get(id).copied()).count() as u64;
    let extra = allocated.iter().filter(|id| !expected.contains(id)).count() as u64;
    let missing = expected.iter().filter(|id| !allocated.contains(id)).count() as u64;
    let copies = allocated.iter().filter(|id| dumped.by_language.keys().any(|l| l != default && mine.get(l, **id).is_some())).count() as u64;
    add("strings: mismatched text (any language)", text);
    add("strings: allocated id with another table", kind);
    add("strings: allocated, baseline did not", extra);
    add("strings: baseline allocated, pass E did not", missing);
    add("strings: allocated ids also written to the other languages (conv_core::StringTables; the old writer filled them at save)", copies);
    let differ = text + kind + extra + missing > 0;
    report.add(0, "strings.json", if differ { vec![("strings: final tables differ".into(), "strings".into())] } else { Vec::new() });
}
