//! Gate: the FO76 quest-child tail ([`crate::tail::run`]) end to end, with the caller's hooks,
//! from the state the main loop left: the baseline's final mapper without the tail's intents, the string
//! tables after replaying the main `encode` rows, the main records' whole-plugin state and stats. Each
//! step's records are compared with the baseline's tail rows as they pass (`pre` in the source schema's
//! dump form, the rest in the target's, `encode` as written); then the run lists, stats, whole-plugin
//! state, string tables and final mapper against the side state.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufReader;
use std::marker::PhantomData;
use std::sync::Mutex;
use std::sync::Arc;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;

use super::driver_gate::{self, compare, explain, explain_rows, pool, relocation_from_dump, Follow, Side, SideSig};
use super::emit_gate;
use super::gate::{show, GateReport};
use super::kernel_gate::{line_index, render_with};
use super::load::{parse_row, Capture, DumpSite, StepRow};
use crate::driver::mapper::MapperState;
use crate::driver::{self, Cand, DriverConfig, Hooks, RunReport};
use crate::emit::Emitter;
use crate::plan::Defs;
use crate::site::{FormKey, PluginNames};
use crate::slots::SchemaFlags;
use crate::tail::{self, Extra};
use crate::world::World;

const CHUNK: usize = 4096;
const STEPS: [&str; 9] = ["pre", "map", "pass_a", "post", "target_hook", "class_a", "normalize", "paths", "encode"];

#[derive(Deserialize)]
struct Light {
    src: String,
    sig: String,
}

/// The mapper the tail started from: the final one without the tail's `map` intents and generated
/// player INFOs (their output ids leave `used`, the tail INFO reservations leave `reserved`),
/// `next_object_id` at the lowest fresh id the tail took.
fn initial_mapper(cap: &Capture, world: &mut World, side: &Side, report: &mut GateReport) -> Result<MapperState, ConversionError> {
    let mut state = driver_gate::final_mapper(world, &side.mapper)?;
    let output = state.options.output;
    let mut fresh: Option<u32> = None;
    let mut lowest = |local: u32| fresh = Some(fresh.map_or(local, |f: u32| f.min(local)));
    let mut intents = 0u64;
    let mut lines = cap.lines("map", true)?;
    loop {
        let chunk = lines.chunk(CHUNK * 4)?;
        if chunk.is_empty() {
            break;
        }
        for line in chunk {
            let l: Light = parse_row(&line)?;
            let key = world.names.parse(&l.src).ok_or_else(|| ConversionError::InvalidData(format!("tail map row {}", l.src)))?;
            if l.sig == "INFO" {
                state.reserved.remove(&key.local);
            }
            let Some(t) = world.mapper.remove(&key) else { continue };
            intents += 1;
            if t.plugin == output {
                state.used.remove(&t.local);
                if t.local != key.local {
                    lowest(t.local);
                }
            }
        }
    }
    let mut players = 0u64;
    let mut lines = cap.lines("encode", true)?;
    loop {
        let chunk = lines.chunk(CHUNK)?;
        if chunk.is_empty() {
            break;
        }
        for line in chunk.iter().filter(|l| l.contains("\"extra\":[{")) {
            let row: StepRow = parse_row(line)?;
            if let Some(fid) = row.fid {
                players += 1;
                state.used.remove(&(fid & 0x00FF_FFFF));
                lowest(fid & 0x00FF_FFFF);
            }
        }
    }
    if let Some(f) = fresh {
        state.next_object_id = f;
    }
    report.info.insert("initial mapper: tail intents removed".into(), intents);
    report.info.insert("initial mapper: generated player INFOs removed".into(), players);
    Ok(state)
}

/// Replays the main `encode` rows' string sites (in pass E order) so the tables are the ones the tail
/// started with, and adds the main QUSTs to `out` (the tail's parents).
///
/// shortcut: only QUSTs go into `out` (placement reads nothing else of the main records); add the rest
/// if a tail record ever replaces a main one.
fn replay_main(cap: &Capture, names: &mut PluginNames, emitter: &mut Emitter, out: &mut conv_core::world::World) -> Result<u64, ConversionError> {
    let mut encode = cap.lines("encode", false)?;
    let mut paths = Follow::new(Some(cap.lines("paths", false)?), line_index);
    let mut quests = 0;
    loop {
        let chunk = encode.chunk(CHUNK)?;
        let Some(last) = chunk.last() else { break };
        let inputs = paths.upto(line_index(last)?)?;
        let parsed: Vec<Result<(StepRow, Option<StepRow>), ConversionError>> = chunk
            .par_iter()
            .map(|line| {
                let row: StepRow = parse_row(line)?;
                let strings = inputs.get(&row.i).filter(|l| l.contains("[\"t\",") || l.contains("[\"i\",")).map(|l| parse_row::<StepRow>(l)).transpose()?;
                Ok((row, strings))
            })
            .collect();
        for p in parsed {
            let (row, input) = p?;
            if row.dropped_at_encode {
                continue;
            }
            if let Some(input) = input.filter(|p| p.err.is_none())
                && let Some(head) = input.fk.as_deref().and_then(|k| names.parse(k)).and_then(|key| emit_gate::head(names, &input.sig, key, input.flags, input.subs.clone(), &input.sites))
            {
                emitter.bind(names, &head, head.subs.clone(), &head.sites);
            }
            if row.sig == "QUST"
                && let Some(rec) = emit_gate::written(&row)
            {
                out.add(rec);
                quests += 1;
            }
        }
    }
    Ok(quests)
}

struct Ctx {
    names: PluginNames,
    sdefs: Arc<Defs>,
    tdefs: Arc<Defs>,
    sflags: SchemaFlags,
    tflags: SchemaFlags,
    index: FxHashMap<FormKey, u64>,
    forward: Mutex<(FxHashSet<u64>, FxHashSet<FormKey>)>,
}

const FORWARD: &str = "delta: forward ref resolved (the old serial tail wrote the source id of a record it mapped later)";
const CODE_PAGE_DELTA: &str = "delta:code-page zstring the baseline wrote as UTF-8, kept by pass E";

fn code_page(mine: &[u8], theirs: &[u8]) -> bool {
    let utf8: Vec<u8> = mine.iter().map(|&b| b as char).collect::<String>().into_bytes();
    mine != theirs && utf8 == theirs
}

fn dump(cx: &Ctx, step: &str, c: &Cand, rec: &crate::rec::TRec, kinds: &[crate::default::Kind]) -> (Vec<conv_core::plugin::Sub>, Vec<DumpSite>) {
    let (subs, sites) = if step == "pre" {
        crate::emit::encode_with(&cx.sdefs, &cx.sdefs, &cx.sflags, &rec.sig, rec, kinds, true)
    } else {
        crate::emit::encode_with(&cx.tdefs, &cx.sdefs, &cx.tflags, &c.source_sig, rec, kinds, true)
    };
    (subs, sites.iter().map(|s| render_with(&cx.names, s)).collect())
}

fn check(cx: &Ctx, step: &str, i: u64, c: &Cand, x: Option<&Extra>, row: Option<&StepRow>) -> Vec<(String, String)> {
    let rec = show(&c.rec.sig);
    if !c.live() {
        return match row {
            Some(_) => vec![(format!("{step}: mine {:?} ({}), baseline kept it", c.disposition, c.warnings.last().map_or("", |w| w.split(':').next().unwrap_or(""))), rec)],
            None => Vec::new(),
        };
    }
    let Some(row) = row else { return vec![(format!("{step}: no baseline row"), rec)] };
    if step == "encode" {
        let x = x.expect("encode has extras");
        let theirs: Vec<&StepRow> = std::iter::once(row).chain(&row.extra).collect();
        if row.dropped_at_encode || theirs.len() != x.written.len() {
            return vec![(format!("encode: wrote {} records, baseline {}", x.written.len(), if row.dropped_at_encode { 0 } else { theirs.len() }), rec)];
        }
        let inputs: Vec<&crate::rec::TRec> = x.player.as_ref().map(|(p, _)| p).into_iter().chain(std::iter::once(&c.rec)).collect();
        let mut found = Vec::new();
        for ((mine, theirs), input) in x.written.iter().zip(theirs).zip(inputs) {
            if explain(i) {
                for (a, b) in mine.subs.iter().zip(&theirs.subs).filter(|(a, b)| a != b) {
                    println!("i{i} encode {:08X} {}: mine {} baseline {}", mine.form_id, show(&a.sig), hex::encode(&a.data), hex::encode(&b.data));
                }
            }
            match emit_gate::written(theirs) {
                Some(want) => {
                    let forward = cx.forward.lock().expect("forward set").0.contains(&i);
                    found.extend(emit_gate::compare(mine, &want, input).into_iter().map(|(cause, name)| {
                        let sub = name.rsplit('.').next().unwrap_or("");
                        let pair = mine.subs.iter().zip(&want.subs).find(|(a, b)| show(&a.sig) == sub && a.data != b.data);
                        match cause.as_str() {
                            "bytes: FormRef" if forward => (format!("encode: {FORWARD}"), name),
                            "bytes" if pair.is_some_and(|(a, b)| code_page(&a.data, &b.data)) => (format!("encode: {CODE_PAGE_DELTA}"), name),
                            _ => (format!("encode: {cause}"), name),
                        }
                    }));
                }
                None => found.push(("encode: baseline row has an unreadable header".into(), rec.clone())),
            }
        }
        return found;
    }
    let (subs, sites) = dump(cx, step, c, &c.rec, &c.kinds);
    if explain(i) {
        explain_rows(i, (&subs, &sites), row, &format!("{step} warnings {:?}", c.warnings));
    }
    let names = std::cell::RefCell::new(cx.names.clone());
    let later = |value: &str| -> bool {
        let Some(key) = names.borrow_mut().parse(value) else { return false };
        let later = cx.index.get(&key).is_some_and(|&j| j > i);
        if later {
            let mut f = cx.forward.lock().expect("forward set");
            f.0.insert(i);
            f.1.insert(key);
        }
        later
    };
    let mut found: Vec<(String, String)> = compare(&format!("{step}: "), &cx.names, (&c.rec, subs, sites), row, &later)
        .into_iter()
        .map(|(cause, name)| if cause.contains("forward ref") { (format!("{step}: {FORWARD}"), name) } else { (cause, name) })
        .collect();
    let mine: Vec<String> = c.rec.warnings.iter().map(ToString::to_string).collect();
    if mine != row.rwarn {
        found.push((format!("{step}: record warnings"), rec));
    }
    found
}

struct Lists {
    warnings: usize,
    decisions: usize,
}

struct Skip<T>(usize, PhantomData<T>);

impl<'de, T: Deserialize<'de>> DeserializeSeed<'de> for Skip<T> {
    type Value = Vec<T>;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Vec<T>, D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de, T: Deserialize<'de>> Visitor<'de> for Skip<T> {
    type Value = Vec<T>;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a list")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut s: A) -> Result<Vec<T>, A::Error> {
        for _ in 0..self.0 {
            if s.next_element::<IgnoredAny>()?.is_none() {
                return Ok(Vec::new());
            }
        }
        let mut out = Vec::new();
        while let Some(v) = s.next_element()? {
            out.push(v);
        }
        Ok(out)
    }
}

type TailLists = (Vec<String>, Vec<(String, String)>);

impl<'de> DeserializeSeed<'de> for Lists {
    type Value = TailLists;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<TailLists, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Lists {
    type Value = TailLists;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the side state")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<TailLists, A::Error> {
        let mut out = TailLists::default();
        while let Some(key) = m.next_key::<String>()? {
            match key.as_str() {
                "warnings" => out.0 = m.next_value_seed(Skip(self.warnings, PhantomData))?,
                "decisions" => out.1 = m.next_value_seed(Skip(self.decisions, PhantomData))?,
                _ => {
                    m.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(out)
    }
}

fn side_tail_lists(cap: &Capture, lists: Lists) -> Result<TailLists, ConversionError> {
    let path = cap.dir.join("side_state.json.zst");
    let file = source_vfs::open(&path).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
    let reader = zstd::stream::read::Decoder::new(file).map_err(ConversionError::external)?;
    let mut de = serde_json::Deserializer::from_reader(BufReader::new(reader));
    lists.deserialize(&mut de).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))
}

pub fn tail_gate(cap: &Capture, world: &mut World, side: &Side, hooks: &Hooks, threads: usize) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    pool.install(|| run(cap, world, side, hooks, &pool, threads))
}

fn run(cap: &Capture, world: &mut World, side: &Side, hooks: &Hooks, pool: &rayon::ThreadPool, threads: usize) -> Result<GateReport, ConversionError> {
    let mut report = GateReport { name: format!("tail {}->{} ({threads} workers)", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let mut state = initial_mapper(cap, world, side, &mut report)?;
    let mut config = DriverConfig::for_pair(world);
    config.relocation = relocation_from_dump(cap, world)?;

    let dumped = cap.strings()?;
    let (strings, expected) = emit_gate::initial_strings(&dumped);
    let mut emitter = Emitter::new(&cap.run.target_game, &cap.run.target_masters, dumped.target_localized.then_some(strings));
    let master_names: Vec<&str> = cap.run.target_masters.iter().map(String::as_str).collect();
    let target = conv_core::plugin::Plugin::from_records(&cap.run.output_plugin, &master_names, &[]).map_err(ConversionError::external)?;
    let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(world.source.clone()));
    let mut names = world.names.clone();
    for name in cap.run.target_masters.iter().chain([&cap.run.output_plugin]) {
        names.intern(name);
    }
    report.info.insert("main QUSTs placed as tail parents".into(), replay_main(cap, &mut names, &mut emitter, &mut out)?);

    let (mut run, main_warnings, main_decisions) = driver_gate::records_report(cap)?;
    driver_gate::capture_full(cap, world, pool, false, &mut run.full_plugin)?;
    let mut index = FxHashMap::default();
    let mut lines = cap.lines("decode", true)?;
    loop {
        let chunk = lines.chunk(CHUNK * 4)?;
        if chunk.is_empty() {
            break;
        }
        for line in chunk {
            let l: Light = parse_row(&line)?;
            let i = line_index(&line)?;
            index.insert(world.names.parse(&l.src).ok_or_else(|| ConversionError::InvalidData(format!("tail decode row {}", l.src)))?, i);
        }
    }
    let cx = Ctx {
        names: world.names.clone(),
        sdefs: world.source_defs.clone(),
        tdefs: world.target_defs.clone(),
        sflags: SchemaFlags::of(&world.source_defs),
        tflags: SchemaFlags::of(&world.target_defs),
        index,
        forward: Mutex::default(),
    };
    let mut follows: Vec<(&str, Follow)> = STEPS.iter().map(|s| Ok((*s, Follow::new(Some(cap.lines(s, true)?), line_index)))).collect::<Result<_, ConversionError>>()?;
    let mut failed: Option<ConversionError> = None;
    let mut tap = |step: &str, cands: &[Cand], extra: &[Extra]| {
        if failed.is_some() {
            return;
        }
        let Some((_, follow)) = follows.iter_mut().find(|(s, _)| *s == step) else { return };
        let ids: Vec<Option<u64>> = cands.iter().map(|c| cx.index.get(&c.source).copied()).collect();
        let Some(max) = ids.iter().flatten().max().copied() else { return };
        let rows = match follow.upto(max) {
            Ok(rows) => rows,
            Err(e) => {
                failed = Some(e);
                return;
            }
        };
        let checked: Vec<Result<(u64, String, Vec<(String, String)>), ConversionError>> = cands
            .par_iter()
            .enumerate()
            .map(|(k, c)| {
                let src = cx.names.render(c.source);
                let Some(i) = ids[k] else { return Ok((u64::MAX, src, vec![(format!("{step}: record not in the baseline tail"), show(&c.source_sig))])) };
                let row = rows.get(&i).map(|l| parse_row::<StepRow>(l)).transpose()?;
                Ok((i, src, check(&cx, step, i, c, extra.get(k), row.as_ref())))
            })
            .collect();
        let mut seen: FxHashSet<u64> = FxHashSet::default();
        for r in checked {
            match r {
                Ok((i, src, found)) => {
                    seen.insert(i);
                    let counted = !found.is_empty() || rows.contains_key(&i);
                    if counted {
                        report.add(i, &src, found);
                    }
                }
                Err(e) => failed = Some(e),
            }
        }
        let mut stray: Vec<&u64> = rows.keys().filter(|i| !seen.contains(i)).collect();
        stray.sort();
        for i in stray {
            report.add(*i, "", vec![(format!("{step}: baseline row for a record outside the chunk"), String::new())]);
        }
    };
    tail::run(world, &mut state, hooks, &config, true, &mut out, &mut emitter, &mut run, &mut tap)?;
    if let Some(e) = failed {
        return Err((e).into());
    }
    driver::finish(&mut run, &config);

    let (side_warnings, side_decisions) = side_tail_lists(cap, Lists { warnings: main_warnings, decisions: main_decisions })?;
    lists(&mut report, "warnings", &run.warnings, &side_warnings);
    let mine: Vec<String> = run.decisions.iter().map(|d| format!("{}: {}", d.kind, d.message)).collect();
    let theirs: Vec<String> = side_decisions.iter().map(|(k, m)| format!("{k}: {m}")).collect();
    lists(&mut report, "decisions", &mine, &theirs);
    stats(&mut report, &run, side);
    let (_, forward_keys) = std::mem::take(&mut *cx.forward.lock().expect("forward set"));
    let targets: FxHashSet<String> = forward_keys.iter().filter_map(|k| world.mapper.get(k)).map(|t| world.names.render(*t)).collect();
    let sources: FxHashSet<String> = forward_keys.iter().map(|k| world.names.render(*k)).collect();
    let relabel = |cause: &str, key: &str| match cause {
        "unresolved_source_ref_owners: ref only baseline" if sources.contains(key) => Some(format!("{cause}: {FORWARD}")),
        "target_master_ref_owners: ref only mine" if targets.contains(key) => Some(format!("{cause}: {FORWARD}")),
        _ => None,
    };
    driver_gate::compare_full(world, &run.full_plugin, side, &mut report, &relabel);
    if let Some(strings) = &emitter.strings {
        emit_gate::compare_strings(strings, &dumped, &expected, &mut report);
    }
    final_mapper(&mut report, world, &state, side);
    Ok(report)
}

fn lists(report: &mut GateReport, what: &str, mine: &[String], theirs: &[String]) {
    report.info.insert(format!("{what}: tail appended (baseline {})", theirs.len()), mine.len() as u64);
    let kind = |s: &str| s.split(':').next().unwrap_or("").to_string();
    for j in 0..mine.len().max(theirs.len()) {
        let (a, b) = (mine.get(j), theirs.get(j));
        // The summary counts move between unresolved and target-master refs with the forward refs.
        let refs = |s: &str| -> Option<u64> { s.strip_prefix("full_plugin_state:")?.split(';').map(|p| p.split_once('=').and_then(|(_, n)| n.parse::<u64>().ok())).sum() };
        let moved = a.zip(b).is_some_and(|(a, b)| refs(a).is_some() && refs(a) == refs(b));
        let found = match (a == b, moved) {
            (true, _) => Vec::new(),
            (false, true) => vec![(format!("{what}: {FORWARD} (full_plugin_state summary counts)"), "full_plugin_state".into())],
            (false, false) => vec![(format!("{what} differ in order or text"), kind(b.or(a).map_or("", |s| s.as_str())))],
        };
        if !found.is_empty() && std::env::var("TRANSLATE_EXPLAIN_LISTS").is_ok() && report.causes.get(&found[0].0).is_none_or(|c| c.records < 5) {
            println!("{what}[{j}]: mine {a:?} baseline {b:?}");
        }
        report.add(j as u64, what, found);
    }
}

fn stats(report: &mut GateReport, run: &RunReport, side: &Side) {
    let theirs: BTreeMap<String, SideSig> = side.stats.by_signature.iter().cloned().collect();
    let mine: BTreeMap<String, SideSig> = run
        .by_sig
        .iter()
        .map(|(s, v)| (show(s), SideSig { seen: v.seen, translated: v.translated, vanilla_remapped: v.vanilla_remapped, dropped: v.dropped, deferred: v.deferred, failed: v.failed }))
        .collect();
    for sig in mine.keys().chain(theirs.keys()).collect::<BTreeSet<_>>() {
        let (a, b) = (mine.get(sig).copied().unwrap_or_default(), theirs.get(sig).copied().unwrap_or_default());
        let found = match (a == b, sig.as_str()) {
            (true, _) => Vec::new(),
            (false, "NAVM") => vec![("stats: projected NAVM tail (written with the worldspace rebuild; not in the step dumps)".into(), sig.clone())],
            (false, _) => vec![(format!("stats: main + tail {a:?} baseline {b:?}"), sig.clone())],
        };
        report.add(0, sig, found);
    }
}

fn final_mapper(report: &mut GateReport, world: &mut World, state: &MapperState, side: &Side) {
    let mut theirs: FxHashMap<FormKey, FormKey> = FxHashMap::default();
    for (s, t) in &side.mapper.source_to_target {
        if let (Some(s), Some(t)) = (world.names.parse(s), world.names.parse(t)) {
            theirs.insert(s, t);
        }
    }
    let missing = theirs.iter().filter(|(k, _)| !world.mapper.contains_key(k)).count() as u64;
    let extra = world.mapper.keys().filter(|k| !theirs.contains_key(k)).count() as u64;
    let differ = theirs.iter().filter(|(k, t)| world.mapper.get(k).is_some_and(|m| m != *t)).count() as u64;
    let used_theirs: FxHashSet<u32> = side.mapper.used_object_ids.iter().copied().collect();
    let used = state.used.symmetric_difference(&used_theirs).count() as u64;
    let reserved_theirs: FxHashSet<u32> = side.mapper.reserved_generated_object_ids.iter().copied().collect();
    let reserved = state.reserved.symmetric_difference(&reserved_theirs).count() as u64;
    let next = u64::from(state.next_object_id != side.mapper.next_object_id);
    for (what, n) in [("mapper: pairs only baseline", missing), ("mapper: pairs only mine", extra), ("mapper: targets differ", differ), ("mapper: used ids differ", used), ("mapper: reserved ids differ", reserved), ("mapper: next_object_id differs", next)] {
        report.add(0, "mapper", if n > 0 { vec![(what.into(), format!("{n}"))] } else { Vec::new() });
    }
}
