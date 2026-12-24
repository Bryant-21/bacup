//! Gates: each driver pass alone, its input the baseline's preceding step row (rebuilt into a `TRec` plus
//! kinds by the kernel gate's [`kernel_input`]) and its output compared with the baseline's step row
//! (FormRef values included). Side state comes from `side_state.json.zst` and `records.jsonl.zst`.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;

use conv_core::plugin::{Plugin, Sig, Sub};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Deserialize;

use super::gate::{show, source_raw_id, GateReport};
use super::kernel_gate::{dump_of, kernel_input, line_index};
use super::load::{parse_row, Capture, DumpSite, Lines, RecordRow, StepRow};
use crate::default::{Decoder, Kind};
use crate::driver::full_plugin::FullPluginState;
use crate::driver::mapper::{EidIndex, Mapper, MapperState};
use crate::driver::paths::{self, Relocation};
use crate::driver::{self, collision, policy, Cand, Disposition, DriverConfig, Hooks, Parts, RunReport};
use crate::rec::TRec;
use crate::site::{FormKey, PluginNames, SiteKind};
use crate::slots::SchemaFlags;
use crate::world::{Deferred, World};

const CHUNK: usize = 4096;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SideMapper {
    pub source_to_target: Vec<(String, String)>,
    pub next_object_id: u32,
    pub used_object_ids: Vec<u32>,
    pub reserved_generated_object_ids: Vec<u32>,
    pub leased_object_ids: Vec<u32>,
    pub target_eid_index_len: usize,
}

type Owners = Vec<(String, Vec<(String, String)>)>;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SideFull {
    pub translated_by_signature: Vec<(String, u32)>,
    pub unresolved_source_ref_owners: Owners,
    pub target_master_ref_owners: Owners,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SideSig {
    pub seen: u32,
    pub translated: u32,
    pub vanilla_remapped: u32,
    pub dropped: u32,
    pub deferred: u32,
    pub failed: u32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SideStats {
    pub by_signature: Vec<(String, SideSig)>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Side {
    pub mapper: SideMapper,
    pub full_plugin_state: SideFull,
    pub stats: SideStats,
}

pub fn side(cap: &Capture) -> Result<Side, ConversionError> {
    let path = cap.dir.join("side_state.json.zst");
    let file = source_vfs::open(&path).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
    let reader = zstd::stream::read::Decoder::new(file).map_err(ConversionError::external)?;
    serde_json::from_reader(BufReader::new(reader)).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))
}

pub fn add_masters(cap: &Capture, world: &mut World, dir: &Path) -> Result<(), ConversionError> {
    for name in &cap.run.target_masters {
        let plugin = Plugin::open(&dir.join(name)).map_err(|e| ConversionError::context(format!("{name}: {e}"), e))?;
        world.names.intern(&plugin.name);
        world.masters.push(Arc::new(plugin));
    }
    Ok(())
}

pub fn final_mapper(world: &mut World, side: &SideMapper) -> Result<MapperState, ConversionError> {
    let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
    let masters = world.masters.clone();
    let eids = EidIndex::from_masters(&masters, &sigs, &mut world.names);
    let mut state = MapperState::new(driver::mapper_options(world), Arc::new(eids));
    state.next_object_id = side.next_object_id;
    state.used = side.used_object_ids.iter().copied().collect();
    state.reserved = side.reserved_generated_object_ids.iter().copied().collect();
    state.leased = side.leased_object_ids.iter().copied().collect();
    let mut map = FxHashMap::default();
    for (s, t) in &side.source_to_target {
        let (Some(s), Some(t)) = (world.names.parse(s), world.names.parse(t)) else { return Err(ConversionError::InvalidData(format!("mapper pair {s} {t}"))) };
        map.insert(s, t);
    }
    world.mapper = map;
    Ok(state)
}

fn eid_len(state: &MapperState) -> usize {
    state.eids.by_eid.len()
}

pub fn record_index(line: &str) -> Result<u64, ConversionError> {
    let at = line.rfind(",\"i\":").ok_or_else(|| ConversionError::InvalidData(format!("record row without i: {}", &line[..line.len().min(80)])))?;
    let rest = &line[at + 5..];
    rest[..rest.find([',', '}']).unwrap_or(rest.len())].trim().parse().map_err(|e| ConversionError::context(format!("{e}"), e))
}

pub struct Follow {
    lines: Option<Lines>,
    pending: Option<String>,
    index: fn(&str) -> Result<u64, ConversionError>,
    last: u64,
}

impl Follow {
    pub fn new(lines: Option<Lines>, index: fn(&str) -> Result<u64, ConversionError>) -> Self {
        Follow { lines, pending: None, index, last: 0 }
    }

    pub fn upto(&mut self, max: u64) -> Result<FxHashMap<u64, String>, ConversionError> {
        let mut out = FxHashMap::default();
        let Some(lines) = self.lines.as_mut() else { return Ok(out) };
        loop {
            let line = match self.pending.take() {
                Some(line) => line,
                None => match lines.chunk(1)?.pop() {
                    Some(line) => line,
                    None => return Ok(out),
                },
            };
            let i = (self.index)(&line)?;
            if i < self.last {
                return Err(ConversionError::InvalidData(format!("rows out of order at i{i}")));
            }
            self.last = i;
            if i > max {
                self.pending = Some(line);
                return Ok(out);
            }
            out.insert(i, line);
        }
    }
}

struct Input {
    row: StepRow,
    source: FormKey,
    source_sig: Sig,
    names: PluginNames,
    trec: TRec,
    kinds: Vec<Kind>,
    round_trip: BTreeSet<String>,
}

fn input(world: &World, decoder: &Decoder, tflags: &SchemaFlags, row: StepRow) -> Result<Input, ConversionError> {
    let rec = source_raw_id(world, &row.src).and_then(|raw| world.source.read(raw)).ok_or_else(|| ConversionError::Missing(format!("i{} {}: source record not found", row.i, row.src)))?;
    let d = decoder.decode(world, &rec);
    let mut names = world.names.clone();
    let mut origins = Vec::new();
    let (mut trec, kinds) = kernel_input(world, &mut names, tflags, &d, &row, &mut origins);
    trec.flags = row.flags;
    if let Some(fk) = row.fk.as_deref().and_then(|t| names.parse(t)) {
        trec.key = fk;
    }
    let (subs, sites) = dump_of(world, &names, tflags, &rec.sig, &trec, &kinds);
    let round_trip = compare("", &names, (&trec, subs, sites), &row, &|_| false).into_iter().map(|(_, n)| n).collect();
    Ok(Input { source: d.trec.key, source_sig: rec.sig, names, trec, kinds, row, round_trip })
}

fn sig_of(text: &str) -> Sig {
    let mut s = [b' '; 4];
    s.iter_mut().zip(text.bytes()).for_each(|(d, b)| *d = b);
    s
}

/// Mismatches between a driver record (in dump form) and a baseline step row, FormRef values included.
/// `forward(value)`: the baseline FormRef `value` was mapped only after this record (its table had not got
/// it yet; the gate's final table has).
pub fn compare(prefix: &str, names: &PluginNames, mine: (&TRec, Vec<Sub>, Vec<DumpSite>), row: &StepRow, forward: &dyn Fn(&str) -> bool) -> Vec<(String, String)> {
    let (trec, subs, sites) = mine;
    let rec = show(&trec.sig);
    let mut found = Vec::new();
    if rec != row.sig.trim_end() {
        found.push((format!("{prefix}signature {rec} vs {}", row.sig), rec.clone()));
        return found;
    }
    if row.fk.as_deref().is_some_and(|fk| names.render(trec.key) != fk) {
        found.push((format!("{prefix}target FormKey"), rec.clone()));
    }
    if trec.flags != row.flags {
        found.push((format!("{prefix}header flags"), rec.clone()));
    }
    if subs.len() != row.subs.len() || subs.iter().zip(&row.subs).any(|(a, b)| a.sig != b.sig) {
        found.push((format!("{prefix}subrecord sequence"), rec));
        return found;
    }
    let keep = |s: &&DumpSite| !(s.kind == 'f' && s.value.is_empty());
    for (j, (a, b)) in subs.iter().zip(&row.subs).enumerate() {
        let name = format!("{rec}.{}", show(&a.sig));
        let mut sa: Vec<&DumpSite> = sites.iter().filter(|s| s.sub as usize == j).filter(keep).collect();
        let mut sb: Vec<&DumpSite> = row.sites.iter().filter(|s| s.sub as usize == j).filter(keep).collect();
        sa.sort();
        sb.sort();
        let later = sa != sb && sa.len() == sb.len() && sa.iter().zip(&sb).all(|(x, y)| x == y || (x.kind == 'f' && y.kind == 'f' && x.off == y.off && forward(&y.value)));
        if (a.data != b.data || sa != sb) && later {
            found.push((format!("{prefix}forward ref the baseline mapped after this record"), name));
            continue;
        }
        if a.data != b.data {
            found.push((format!("{prefix}bytes"), name.clone()));
        }
        if sa != sb {
            let what = if sa.iter().map(|s| (s.kind, s.off)).ne(sb.iter().map(|s| (s.kind, s.off))) { "site positions" } else { "site values" };
            found.push((format!("{prefix}{what}"), name));
        }
    }
    found
}

pub(crate) fn disposition(text: &str) -> Disposition {
    match text {
        "translated" => Disposition::Translated,
        "dropped" => Disposition::Dropped,
        "deferred" => Disposition::Deferred,
        "vanilla_remapped" => Disposition::VanillaRemapped,
        _ => Disposition::Failed,
    }
}

const PASS_A_WARNINGS: [&str; 5] = ["rewrite_record:", "fo76_navm:", "skyrimse_navm:", "skyrim_navm:", "collision_donor_merge:"];

pub fn pool(threads: usize) -> Result<rayon::ThreadPool, ConversionError> {
    rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(ConversionError::external)
}

fn p_rename(world: &World, state: &MapperState, inp: &Input, rr: &RecordRow) -> Vec<(String, String)> {
    let pair = driver::pair(world);
    let rec = show(&inp.trec.sig);
    let baseline = rr.warnings.iter().find_map(|w| w.strip_prefix("fo76_target_edid_collision_renamed:")).and_then(|s| s.split_once("->"));
    let (mut trec, mut kinds) = (inp.trec.clone(), inp.kinds.clone());
    if let Some((old, _)) = baseline {
        collision::set_editor_id(&mut trec, &mut kinds, old);
    }
    let mine = collision::rename(pair, &state.eids, &state.options, &mut trec, &mut kinds);
    let mut found = Vec::new();
    match (&mine, baseline) {
        (None, None) => {}
        (Some(_), None) => found.push(("P: renamed, baseline did not".into(), rec.clone())),
        (None, Some(_)) => found.push(("P: not renamed, baseline did".into(), rec.clone())),
        (Some((_, new)), Some((_, theirs))) if new != theirs => found.push(("P: rename target differs".into(), rec.clone())),
        _ => {}
    }
    let donor = mine.as_ref().and_then(|(old, _)| collision::donor(&state.eids, &state.options, old, &trec.sig)).filter(|_| {
        !(world.names.name(inp.source.plugin).eq_ignore_ascii_case(policy::FO76_MASTER) && pair.keeps_source_vmad(inp.source.local))
    });
    if donor.map(|d| world.names.render(d)) != rr.collision_donor {
        found.push(("P: collision donor differs".into(), rec));
    }
    found
}

/// When the baseline first mapped a key: (tail?, row). Preallocating pairs mapped every main record before
/// pass A, so only tail rows count there.
type Later = FxHashMap<FormKey, (bool, u64)>;

fn later_keys(cap: &Capture, world: &mut World) -> Result<Later, ConversionError> {
    let preallocated = DriverConfig::for_pair(world).preallocate;
    let mut later = Later::default();
    for tail in [false, true] {
        if (!tail && preallocated) || (tail && !source_vfs::is_file(&cap.dir.join("tail/map.jsonl.zst"))) {
            continue;
        }
        let mut lines = cap.lines("map", tail)?;
        loop {
            let chunk = lines.chunk(CHUNK * 4)?;
            if chunk.is_empty() {
                break;
            }
            for line in chunk {
                let l: Light = parse_row(&line)?;
                if let Some(k) = world.names.parse(&l.src) {
                    later.entry(k).or_insert((tail, l.i));
                }
            }
        }
    }
    Ok(later)
}

pub fn pass_a_gate(cap: &Capture, world: &mut World, side: &Side, threads: usize, tail: bool) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let mut state = final_mapper(world, &side.mapper)?;
    let parts = Parts::new(world)?;
    let tflags = SchemaFlags::of(&world.target_defs);
    let hooks = Hooks::default();
    let fo76 = driver::pair(world).is_fo76_fo4();
    let later = later_keys(cap, world)?;
    let mut report = GateReport {
        name: format!("pass_a{} {}->{} ({threads} workers)", if tail { " tail" } else { "" }, cap.run.source_game, cap.run.target_game),
        ..GateReport::default()
    };
    report.info.insert(format!("target EditorID index keys (baseline {} incl. preflight rows)", side.mapper.target_eid_index_len), eid_len(&state) as u64);
    let mut rows = cap.lines("map", tail)?;
    let mut outs = Follow::new(Some(cap.lines("pass_a", tail)?), line_index);
    let mut recs = Follow::new((!tail).then(|| Lines::open(&cap.dir.join("records.jsonl.zst"))).transpose()?, record_index);
    loop {
        let chunk = rows.chunk(CHUNK)?;
        let Some(last) = chunk.last() else { break };
        let last = line_index(last)?;
        let (out_rows, rec_rows) = (outs.upto(last)?, recs.upto(last)?);
        let w = &*world;
        let prepared: Vec<Result<(Input, Option<RecordRow>, Vec<(String, String)>), ConversionError>> = pool.install(|| {
            chunk
                .par_iter()
                .map(|line| {
                    let row: StepRow = parse_row(line)?;
                    let rr: Option<RecordRow> = rec_rows.get(&row.i).map(|l| parse_row(l)).transpose()?;
                    let inp = input(w, &parts.decoder, &tflags, row)?;
                    let p = match (&rr, fo76) {
                        (Some(rr), true) => p_rename(w, &state, &inp, rr),
                        _ => Vec::new(),
                    };
                    Ok((inp, rr, p))
                })
                .collect()
        });
        let mut items = Vec::with_capacity(prepared.len());
        let mut cands = Vec::with_capacity(prepared.len());
        for p in prepared {
            let (mut inp, rr, p) = p?;
            let mut c = Cand::new(inp.source, std::mem::replace(&mut inp.trec, empty()), std::mem::take(&mut inp.kinds));
            c.source_sig = inp.source_sig;
            c.seen = true;
            c.collision_donor = rr.as_ref().and_then(|r| r.collision_donor.as_deref()).and_then(|d| world.names.parse(d));
            cands.push(c);
            items.push((inp, rr, p));
        }
        driver::pass_a(world, &parts, &mut state, &hooks, &mut cands);
        let w = &*world;
        let results: Vec<Result<(u64, String, Vec<(String, String)>), ConversionError>> = pool.install(|| {
            items
                .into_par_iter()
                .zip(cands.into_par_iter())
                .map(|((inp, rr, mut found), c)| {
                    let out: Option<StepRow> = out_rows.get(&inp.row.i).map(|l| parse_row(l)).transpose()?;
                    found.extend(check_a(w, &tflags, &later, (tail, inp.row.i), &inp, rr.as_ref(), out.as_ref(), &c));
                    Ok((inp.row.i, inp.row.src.clone(), found))
                })
                .collect()
        });
        for r in results {
            let (i, src, found) = r?;
            report.add(i, &src, found);
        }
    }
    Ok(report)
}

fn empty() -> TRec {
    TRec { sig: [0; 4], key: FormKey { plugin: 0, local: 0 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() }
}

/// `TRANSLATE_EXPLAIN=<i>,...`: print both sides of these rows.
pub fn explain(i: u64) -> bool {
    std::env::var("TRANSLATE_EXPLAIN").is_ok_and(|v| v.split(',').any(|x| x.trim() == i.to_string()))
}

pub fn explain_rows(i: u64, mine: (&[Sub], &[DumpSite]), theirs: &StepRow, extra: &str) {
    let mut out = format!("i{i} {} {extra}\n", theirs.src);
    for j in 0..mine.0.len().max(theirs.subs.len()) {
        let (a, b) = (mine.0.get(j), theirs.subs.get(j));
        let sa: Vec<&DumpSite> = mine.1.iter().filter(|s| s.sub as usize == j).collect();
        let sb: Vec<&DumpSite> = theirs.sites.iter().filter(|s| s.sub as usize == j).collect();
        let same = a.map(|a| (a.sig, &a.data)) == b.map(|b| (b.sig, &b.data)) && sa == sb;
        out.push_str(&format!("  #{j} {} {}\n", a.map_or("-".into(), |a| show(&a.sig)), if same { "=" } else { "DIFF" }));
        if !same {
            out.push_str(&format!("    mine   {} {sa:?}\n    baseline {} {sb:?}\n", a.map_or(String::new(), |a| hex::encode(&a.data)), b.map_or(String::new(), |b| hex::encode(&b.data))));
        }
    }
    println!("{out}");
}

fn pass_a_owner(game: &str, name: &str) -> Option<&'static str> {
    let rec = name.split('.').next().unwrap_or(name);
    Some(match (game, rec) {
        ("fnv" | "fo3", "IDLE" | "MGEF" | "ALCH" | "ENCH" | "SPEL" | "WRLD" | "PERK") => "legacy serial normaliser (on_allocate hook)",
        ("starfield", "MGEF" | "ALCH" | "BOOK" | "DMGT" | "ARTO" | "HAZD" | "EXPL" | "WEAP") => "Starfield serial normaliser (on_allocate hook)",
        ("starfield", _) if name.ends_with(".PRPS") => "Starfield object-property normaliser (on_allocate hook)",
        ("skyrimse", "MGEF") => "Skyrim creature-script AV binding (after_walk hook)",
        ("skyrimse", "IDLE") if name == "IDLE.CTDA" => "CTDA parameter FormID the decoder types (mapped here; the old pass left it raw for the struct-FormID fixup)",
        _ => return None,
    })
}

fn check_a(world: &World, tflags: &SchemaFlags, later: &Later, now: (bool, u64), inp: &Input, rr: Option<&RecordRow>, out: Option<&StepRow>, c: &Cand) -> Vec<(String, String)> {
    let names = std::cell::RefCell::new(inp.names.clone());
    let forward = |value: &str| names.borrow_mut().parse(value).and_then(|k| later.get(&k)).is_some_and(|t| *t > now);
    let forward_keys: BTreeSet<String> = rr.map(|r| r.unresolved_source_refs.as_array().into_iter().flatten().filter_map(|v| v.as_str()).filter(|v| forward(v)).map(str::to_string).collect()).unwrap_or_default();
    let rec = show(&c.rec.sig);
    if explain(inp.row.i) {
        let unresolved: Vec<String> = c.unresolved.iter().map(|k| world.names.render(*k)).collect();
        let extra = format!("mine {:?} {:?} unresolved {unresolved:?} | baseline {:?}", c.disposition, c.warnings, rr.map(|r| (&r.disposition, &r.warnings, &r.unresolved_source_refs)));
        let (subs, sites) = dump_of(world, &inp.names, tflags, &c.source_sig, &c.rec, &c.kinds);
        match out {
            Some(out) => explain_rows(inp.row.i, (&subs, &sites), out, &extra),
            None => println!("i{} no baseline pass_a row; {extra}", inp.row.i),
        }
    }
    let mut found = Vec::new();
    let baseline = match (out, rr) {
        (Some(_), _) => Disposition::Translated,
        (None, Some(rr)) => disposition(&rr.disposition),
        // The tail has no outcome rows: a record that left it matches any of mine that left.
        (None, None) if c.disposition != Disposition::Translated => c.disposition,
        (None, None) => Disposition::Dropped,
    };
    if let Some(rr) = rr {
        let theirs: Vec<&String> = rr.warnings.iter().filter(|w| PASS_A_WARNINGS.iter().any(|p| w.starts_with(p))).collect();
        let mine: Vec<&String> = c.warnings.iter().filter(|w| PASS_A_WARNINGS.iter().any(|p| w.starts_with(p))).collect();
        if mine != theirs {
            let kind = theirs.first().or(mine.first()).map_or("", |w| w.split(':').next().unwrap_or(""));
            found.push((format!("A: driver warnings ({kind})"), rec.clone()));
        }
        if rr.disposition == "translated" {
            let theirs: BTreeSet<String> = rr.unresolved_source_refs.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
            let mine: BTreeSet<String> = c.unresolved.iter().map(|k| world.names.render(*k)).collect();
            if mine != theirs {
                let cause = if mine.is_subset(&theirs) && theirs.difference(&mine).all(|k| forward_keys.contains(k)) { "A: unresolved: forward ref the baseline mapped after this record" } else { "A: unresolved source refs" };
                found.push((cause.into(), rec.clone()));
            }
        }
    }
    match (c.disposition, baseline) {
        (Disposition::Translated, Disposition::Translated) => {
            let (subs, sites) = dump_of(world, &inp.names, tflags, &c.source_sig, &c.rec, &c.kinds);
            found.extend(compare("A: ", &inp.names, (&c.rec, subs, sites), out.expect("translated has a row"), &forward).into_iter().map(|(cause, name)| {
                if inp.round_trip.contains(&name) && !cause.contains("forward ref") { ("A: input row does not survive the gate round trip (not this pass)".into(), name) } else { (cause, name) }
            }));
        }
        (mine, theirs) if mine == theirs => {}
        (Disposition::Translated, theirs) => {
            // Records pass A's serial hooks (normalisers, AV binding, ACRE) drop or fail.
            let why = rr.and_then(|r| r.warnings.iter().rev().find(|w| !w.starts_with("fo76_target_edid")).map(|w| w.split(':').next().unwrap_or("").to_string())).unwrap_or_default();
            found.push((format!("A: baseline {theirs:?} (serial hook: {why})"), rec));
        }
        (mine, theirs) => found.push((format!("A: mine {mine:?}, baseline {theirs:?}"), rec)),
    }
    let game = world.config.source_game.as_str();
    found
        .into_iter()
        .map(|(cause, name)| match pass_a_owner(game, &name) {
            Some(owner) if !cause.contains("forward ref") && !cause.contains("round trip") && !cause.contains("serial hook") => (format!("A: {owner}"), name),
            _ => (cause, name),
        })
        .collect()
}

#[derive(Deserialize)]
struct Light {
    i: u64,
    src: String,
    sig: String,
    eid: Option<String>,
}

/// Every allocation intent (`map` rows; FNV-scripting deferred records) in enumeration order, from the
/// initial state the final one implies: the table without the intents, `used` without their output
/// ids, `next_object_id` at the floor. Single-threaded (allocation is serial).
pub fn allocation_gate(cap: &Capture, world: &mut World, side: &Side) -> Result<GateReport, ConversionError> {
    let mut state = final_mapper(world, &side.mapper)?;
    let output = state.options.output;
    let mut report = GateReport { name: format!("allocation {}->{}", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let mut intents: Vec<(u64, String, Option<String>, Sig)> = Vec::new();
    let mut lines = cap.lines("map", false)?;
    loop {
        let chunk = lines.chunk(CHUNK * 4)?;
        if chunk.is_empty() {
            break;
        }
        for line in chunk {
            let l: Light = parse_row(&line)?;
            intents.push((l.i, l.src, l.eid, sig_of(&l.sig)));
        }
    }
    let decoder = Decoder::new(world);
    let mut recs = Lines::open(&cap.dir.join("records.jsonl.zst"))?;
    loop {
        let chunk = recs.chunk(CHUNK * 4)?;
        if chunk.is_empty() {
            break;
        }
        for line in chunk.iter().filter(|l| l.contains("FnvLegacyScripting")) {
            let r: RecordRow = parse_row(line)?;
            if r.deferred.iter().any(|(_, k)| k == "FnvLegacyScripting") {
                let rec = source_raw_id(world, &r.src).and_then(|raw| world.source.read(raw)).ok_or_else(|| ConversionError::InvalidData(format!("{}: not in source", r.src)))?;
                let eid = decoder.decode(world, &rec).eid;
                intents.push((r.i, r.src, eid, rec.sig));
            }
        }
    }
    intents.sort_by_key(|t| t.0);
    let final_map = world.mapper.clone();
    let keys: Vec<Option<FormKey>> = intents.iter().map(|(_, src, _, _)| world.names.parse(src)).collect();
    // The initial table: the final one without the intents, except intents mapped to a target-master
    // record that is not their namesake (seeded before allocation: forced substitutions), and intents
    // with a fresh id below an earlier intent's fresh id (fresh ids rise in allocation order, so a seed
    // allocated it: Skyrim runtime and skill records).
    let mut map = final_map.clone();
    let final_used = state.used.clone();
    let masters: FxHashSet<u16> = state.options.target_masters.iter().copied().collect();
    let mut first_fresh: Option<u32> = None;
    let mut last_fresh = 0;
    let mut seeded = 0u64;
    for ((_, _, eid, sig), k) in intents.iter().zip(&keys) {
        let Some(k) = k else { continue };
        let Some(t) = final_map.get(k).copied() else { continue };
        let namesake = eid.as_deref().and_then(|e| state.eids.find(e, sig));
        let fresh = t.plugin == output && t.local != k.local;
        if (masters.contains(&t.plugin) && namesake != Some(t)) || (fresh && t.local < last_fresh) {
            seeded += 1;
            continue;
        }
        if fresh {
            last_fresh = t.local;
        }
        map.remove(k);
        if t.plugin == output {
            state.used.remove(&t.local);
            if t.local != k.local {
                first_fresh = Some(first_fresh.map_or(t.local, |f| f.min(t.local)));
            }
        }
    }
    let final_next = state.next_object_id;
    state.next_object_id = state.options.generated_floor.max(driver::mapper::FIRST_ALLOCATION_ID);
    let mut enumeration: Vec<(Sig, u32)> = Vec::new();
    let mut recs = Lines::open(&cap.dir.join("records.jsonl.zst"))?;
    loop {
        let chunk = recs.chunk(CHUNK * 4)?;
        if chunk.is_empty() {
            break;
        }
        for line in chunk {
            let src = line.split_once("\"src\":\"").and_then(|(_, r)| r.split_once('@')).map(|(hex, _)| hex).unwrap_or("0");
            enumeration.push((*b"    ", u32::from_str_radix(src, 16).map_err(ConversionError::external)?));
        }
    }
    driver::legacy_allocation_floor(world, &mut state, &enumeration)?;
    // Seeds allocated below the first id an intent got fresh.
    state.next_object_id = state.next_object_id.max(first_fresh.unwrap_or(0));
    report.info.insert("intents mapped by seeds (kept in the initial table)".into(), seeded);
    let mut mapper = Mapper { state: &mut state, map: &mut map };
    for ((i, src, eid, sig), key) in intents.iter().zip(&keys) {
        let Some(key) = *key else {
            report.add(*i, src, vec![("source FormKey unparsable".into(), show(sig))]);
            continue;
        };
        let mine = mapper.allocate_or_resolve(key, eid.as_deref(), *sig);
        if explain(*i) {
            println!("i{i} {src} {} eid {eid:?}: mine {} baseline {:?}", show(sig), world.names.render(mine), final_map.get(&key).map(|t| world.names.render(*t)));
        }
        let found = match final_map.get(&key) {
            None => vec![("intent missing from the final table".into(), show(sig))],
            Some(t) if *t == mine => Vec::new(),
            Some(t) => {
                let by_name = eid.as_deref().and_then(|e| mapper.state.eids.find(e, sig)) == Some(*t);
                let cause = match (masters.contains(&mine.plugin), masters.contains(&t.plugin)) {
                    (true, false) => "vanilla remap: mine remapped, baseline kept",
                    (false, true) if by_name => "vanilla remap: baseline remapped to the namesake, mine kept",
                    (false, true) => "vanilla remap: baseline remapped to another record",
                    (true, true) => "vanilla remap target differs",
                    (false, false) if t.local == key.local => "output id: baseline preserved the source id, mine did not",
                    (false, false) if key.local < driver::mapper::FIRST_ALLOCATION_ID => "output id: fresh allocation order (seed reservations)",
                    (false, false) => "output id differs",
                };
                vec![(cause.into(), show(sig))]
            }
        };
        report.add(*i, src, found);
    }
    let missing = final_used.iter().filter(|id| !mapper.state.used.contains(id)).count() as u64;
    let extra = mapper.state.used.iter().filter(|id| !final_used.contains(id)).count() as u64;
    report.info.insert("used ids: final ids mine lacks".into(), missing);
    report.info.insert("used ids: ids mine has beyond the final".into(), extra);
    report.info.insert(format!("next_object_id mine (baseline {final_next:#X})"), mapper.state.next_object_id as u64);
    Ok(report)
}

/// One pass F step from `from` rows to `to` rows. `f` returns the step's decisions; with `decisions`
/// (main only) they must equal the `records` row's decisions of that kind. A subrecord whose input row
/// does not survive the gate's own round trip (rebuilt kind, dump form) is labelled as such; `others`
/// labels `REC.SUB`s another lane owns at this step.
#[allow(clippy::too_many_arguments)]
pub fn transform_gate(
    cap: &Capture,
    world: &World,
    threads: usize,
    tail: bool,
    (from, to): (&str, &str),
    decisions: Option<&str>,
    others: &[(&str, &str)],
    f: &(dyn Fn(&Sig, &mut TRec, &mut Vec<Kind>) -> Vec<String> + Sync),
) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let decoder = Decoder::new(world);
    let tflags = SchemaFlags::of(&world.target_defs);
    let mut report = GateReport {
        name: format!("{to}{} {}->{} ({threads} workers, input {from})", if tail { " tail" } else { "" }, cap.run.source_game, cap.run.target_game),
        ..GateReport::default()
    };
    let mut rows = cap.lines(from, tail)?;
    let mut outs = Follow::new(Some(cap.lines(to, tail)?), line_index);
    let mut recs = Follow::new(decisions.filter(|_| !tail).map(|_| Lines::open(&cap.dir.join("records.jsonl.zst"))).transpose()?, record_index);
    loop {
        let chunk = rows.chunk(CHUNK)?;
        let Some(last) = chunk.last() else { break };
        let last = line_index(last)?;
        let (out_rows, rec_rows) = (outs.upto(last)?, recs.upto(last)?);
        let results: Vec<Result<(u64, String, Vec<(String, String)>), ConversionError>> = pool.install(|| {
            chunk
                .par_iter()
                .map(|line| {
                    let row: StepRow = parse_row(line)?;
                    let (i, src) = (row.i, row.src.clone());
                    let mut inp = input(world, &decoder, &tflags, row)?;
                    let round_trip = std::mem::take(&mut inp.round_trip);
                    let made = f(&inp.source_sig, &mut inp.trec, &mut inp.kinds);
                    let rec = show(&inp.trec.sig);
                    let mut found = Vec::new();
                    if let (Some(kind), Some(line)) = (decisions, rec_rows.get(&i)) {
                        let rr: RecordRow = parse_row(line)?;
                        let theirs: Vec<&String> = rr.decisions.iter().filter(|(k, _)| k == kind).map(|(_, m)| m).collect();
                        if made.iter().ne(theirs.iter().copied()) {
                            found.push((format!("{to}: {kind} decisions"), rec.clone()));
                        }
                    }
                    match out_rows.get(&i).map(|l| parse_row::<StepRow>(l)).transpose()? {
                        Some(out) => {
                            let (subs, sites) = dump_of(world, &inp.names, &tflags, &inp.source_sig, &inp.trec, &inp.kinds);
                            if explain(i) {
                                explain_rows(i, (&subs, &sites), &out, &format!("{made:?}"));
                            }
                            found.extend(compare(&format!("{to}: "), &inp.names, (&inp.trec, subs, sites), &out, &|_| false).into_iter().map(|(cause, name)| {
                                match others.iter().find(|(n, _)| *n == name) {
                                    Some((_, owner)) => (format!("{to}: {owner}"), name),
                                    None if round_trip.contains(&name) => (format!("{to}: input row does not survive the gate round trip (not this step)"), name),
                                    None => (cause, name),
                                }
                            }));
                        }
                        None => found.push((format!("{to}: no baseline row"), rec)),
                    }
                    Ok((i, src, found))
                })
                .collect()
        });
        for r in results {
            let (i, src, found) = r?;
            report.add(i, &src, found);
        }
    }
    Ok(report)
}

const PATH_SIGS: [&Sig; 5] = [b"MODL", b"MOD2", b"MOD3", b"MOD4", b"MOD5"];

pub fn relocation_from_dump(cap: &Capture, world: &World) -> Result<Relocation, ConversionError> {
    let mut reloc = DriverConfig::for_pair(world).relocation;
    for tail in [false, true] {
        if tail && !source_vfs::is_file(&cap.dir.join("tail/paths.jsonl.zst")) {
            continue;
        }
        let mut rows = cap.lines("normalize", tail)?;
        let mut outs = Follow::new(Some(cap.lines("paths", tail)?), line_index);
        loop {
            let chunk = rows.chunk(CHUNK)?;
            let Some(last) = chunk.last() else { break };
            let out_rows = outs.upto(line_index(last)?)?;
            for line in &chunk {
                let row: StepRow = parse_row(line)?;
                let Some(out) = out_rows.get(&row.i).map(|l| parse_row::<StepRow>(l)).transpose()? else { continue };
                for (a, _) in row.subs.iter().zip(&out.subs).filter(|(a, b)| a.sig == b.sig && a.data != b.data) {
                    let text = crate::default::zstring(&a.data);
                    let key = match (row.sig.as_str(), &a.sig) {
                        (_, s) if PATH_SIGS.contains(&s) => paths::rooted(&text, "meshes/"),
                        ("TXST", b"MNAM") => paths::rooted(&text, "materials/"),
                        ("TXST" | "IMGS", s) if s.starts_with(b"TX0") => paths::texture_member(&text),
                        _ => continue,
                    };
                    reloc.members.insert(key);
                }
            }
        }
    }
    Ok(reloc)
}

/// Pass P's excluded-base drop: every placed record of `records`, decoded from the source; the excluded
/// set is every record of a `skip` signature (the pair map's `skip_records`) the baseline did not
/// translate (translated ones were exempt).
pub fn excluded_gate(cap: &Capture, world: &World, skip: &BTreeSet<String>, threads: usize) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let mut report = GateReport { name: format!("excluded_base {}->{} ({threads} workers)", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let each = |f: &mut dyn FnMut(RecordRow) -> Result<(), ConversionError>| -> Result<(), ConversionError> {
        let mut lines = Lines::open(&cap.dir.join("records.jsonl.zst"))?;
        loop {
            let chunk = lines.chunk(CHUNK * 4)?;
            if chunk.is_empty() {
                return Ok(());
            }
            let rows: Vec<Result<RecordRow, ConversionError>> = pool.install(|| chunk.par_iter().map(|l| parse_row(l)).collect());
            for r in rows {
                f(r?)?;
            }
        }
    };
    // Run options add signatures to the map's list (`--mvp`): their `skip_records` decisions name them.
    let mut skip = skip.clone();
    each(&mut |r| {
        for (k, m) in &r.decisions {
            if k == "skip_records"
                && let Some(sig) = m.strip_prefix("sig ").and_then(|m| m.strip_suffix(" in skip_records"))
            {
                skip.insert(sig.to_string());
            }
        }
        Ok(())
    })?;
    let mut names = world.names.clone();
    let mut excluded: FxHashSet<FormKey> = FxHashSet::default();
    let mut fenced: FxHashSet<FormKey> = FxHashSet::default();
    let mut placed: Vec<(u64, String, bool)> = Vec::new();
    each(&mut |r| {
        if r.decisions.iter().any(|(k, _)| k == "starfield_mvp_record_fence")
            && let Some(k) = names.parse(&r.src)
        {
            fenced.insert(k);
        }
        if skip.contains(&r.src_sig) && !matches!(r.disposition.as_str(), "translated" | "vanilla_remapped")
            && let Some(k) = names.parse(&r.src)
        {
            excluded.insert(k);
        }
        if matches!(r.src_sig.as_str(), "REFR" | "ACHR") {
            placed.push((r.i, r.src, r.decisions.iter().any(|(k, _)| k == "excluded_base")));
        }
        Ok(())
    })?;
    report.info.insert("records in the excluded set".into(), excluded.len() as u64);
    let decoder = Decoder::new(world);
    let results: Vec<(u64, String, Vec<(String, String)>)> = pool.install(|| {
        placed
            .par_iter()
            .map(|(i, src, theirs)| {
                let rec = source_raw_id(world, src).and_then(|raw| world.source.read(raw));
                let found = match rec {
                    None => vec![("source record not found".into(), String::new())],
                    Some(rec) => {
                        let d = decoder.decode(world, &rec);
                        match (driver::placed_with_excluded_base(&d.trec, &excluded), theirs) {
                            (true, false) => vec![("P: excluded_base, baseline kept it (its base is exempt or it fell earlier)".into(), show(&rec.sig))],
                            (false, true) if driver::placed_with_excluded_base(&d.trec, &fenced) => {
                                vec![("P: base dropped by the Starfield record fence first (the run's added skip signatures are not in the dump)".into(), show(&rec.sig))]
                            }
                            (false, true) => vec![("P: kept, baseline dropped excluded_base".into(), show(&rec.sig))],
                            _ => Vec::new(),
                        }
                    }
                };
                (*i, src.clone(), found)
            })
            .collect()
    });
    for (i, src, found) in results {
        report.add(i, &src, found);
    }
    Ok(report)
}

pub fn full_plugin_gate(cap: &Capture, world: &World, side: &Side, threads: usize) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let mut state = FullPluginState::default();
    for tail in [false, true] {
        if tail && !source_vfs::is_file(&cap.dir.join("tail/paths.jsonl.zst")) {
            continue;
        }
        capture_full(cap, world, &pool, tail, &mut state)?;
    }
    let mut report = GateReport { name: format!("full_plugin {}->{} ({threads} workers)", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    compare_full(world, &state, side, &mut report, &|_, _| None);
    Ok(report)
}

pub(crate) fn capture_full(cap: &Capture, world: &World, pool: &rayon::ThreadPool, tail: bool, state: &mut FullPluginState) -> Result<(), ConversionError> {
    let decoder = Decoder::new(world);
    let tflags = SchemaFlags::of(&world.target_defs);
    let target_masters: Vec<u16> = world.masters.iter().filter_map(|m| world.names.get(&m.name)).collect();
    let first = target_masters.first().copied();
    let source = world.names.get(&world.source.name);
    // The tail captured its records as written (after the XDI player-INFO split re-pointed them).
    let mut rows = cap.lines(if tail { "encode" } else { "paths" }, tail)?;
    let mut recs = Follow::new((!tail).then(|| Lines::open(&cap.dir.join("records.jsonl.zst"))).transpose()?, record_index);
    loop {
        let chunk = rows.chunk(CHUNK)?;
        let Some(last) = chunk.last() else { break };
        let last = line_index(last)?;
        let rec_rows = recs.upto(last)?;
        let built: Vec<Result<Vec<(TRec, Vec<Kind>, FxHashSet<FormKey>)>, ConversionError>> = pool.install(|| {
            chunk
                .par_iter()
                .map(|line| {
                    let row: StepRow = parse_row(line)?;
                    let mut out = Vec::new();
                    let refs_into_source = |trec: &TRec| -> FxHashSet<FormKey> {
                        trec.sites.iter().filter_map(|s| match s.kind {
                            SiteKind::FormRef(k) if Some(k.plugin) == source => Some(k),
                            _ => None,
                        }).collect()
                    };
                    let unresolved_text: Option<Vec<String>> = if tail {
                        if !row.dropped_at_encode {
                            for written in std::iter::once(&row).chain(&row.extra) {
                                let trec = encoded_trec(world, &target_masters, written);
                                let unresolved = refs_into_source(&trec);
                                let kinds = vec![Kind::Bytes; trec.subs.len()];
                                out.push((trec, kinds, unresolved));
                            }
                        }
                        return Ok(out);
                    } else {
                        let Some(rr) = rec_rows.get(&row.i).map(|l| parse_row::<RecordRow>(l)).transpose()? else { return Ok(out) };
                        if rr.disposition != "translated" {
                            return Ok(out);
                        }
                        Some(rr.unresolved_source_refs.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect())
                    };
                    let mut inp = input(world, &decoder, &tflags, row)?;
                    // The tail captured every ref into the source plugin as unresolved.
                    let unresolved = match unresolved_text {
                        Some(list) => list.iter().filter_map(|t| inp.names.parse(t)).collect(),
                        None => refs_into_source(&inp.trec),
                    };
                    out.push((std::mem::replace(&mut inp.trec, empty()), inp.kinds, unresolved));
                    Ok(out)
                })
                .collect()
        });
        for b in built {
            for (trec, kinds, unresolved) in b? {
                state.capture(&trec, &kinds, &unresolved, &target_masters, first);
            }
        }
    }
    Ok(())
}

pub fn compare_full(world: &World, state: &FullPluginState, side: &Side, report: &mut GateReport, relabel: &dyn Fn(&str, &str) -> Option<String>) {
    let mine_sigs: BTreeMap<String, u32> = state.translated_by_signature.iter().map(|(s, n)| (show(s), *n)).collect();
    let theirs_sigs: BTreeMap<String, u32> = side.full_plugin_state.translated_by_signature.iter().cloned().collect();
    for sig in mine_sigs.keys().chain(theirs_sigs.keys()).collect::<BTreeSet<_>>() {
        let (a, b) = (mine_sigs.get(sig), theirs_sigs.get(sig));
        let found = if a != b { vec![(format!("translated_by_signature mine {a:?} baseline {b:?}"), sig.clone())] } else { Vec::new() };
        report.add(0, sig, found);
    }
    let render = |m: &FxHashMap<FormKey, Vec<driver::full_plugin::RefOwner>>| -> BTreeMap<String, BTreeSet<(String, String)>> {
        m.iter().map(|(k, owners)| (world.names.render(*k), owners.iter().map(|o| (world.names.render(o.owner), show(&o.owner_sig))).collect())).collect()
    };
    let parse = |o: &Owners| -> BTreeMap<String, BTreeSet<(String, String)>> { o.iter().map(|(k, v)| (k.clone(), v.iter().cloned().collect())).collect() };
    for (what, mine, theirs) in [
        ("unresolved_source_ref_owners", render(&state.unresolved_source_ref_owners), parse(&side.full_plugin_state.unresolved_source_ref_owners)),
        ("target_master_ref_owners", render(&state.target_master_ref_owners), parse(&side.full_plugin_state.target_master_ref_owners)),
    ] {
        for key in mine.keys().chain(theirs.keys()).collect::<BTreeSet<_>>() {
            let found = match (mine.get(key), theirs.get(key)) {
                (Some(a), Some(b)) if a == b => Vec::new(),
                (Some(_), Some(_)) => vec![(format!("{what}: owners differ"), String::new())],
                (Some(_), None) => vec![(format!("{what}: ref only mine"), String::new())],
                _ => vec![(format!("{what}: ref only baseline"), String::new())],
            };
            if !found.is_empty() && std::env::var("TRANSLATE_EXPLAIN_FULL").is_ok() {
                println!("{what} {key}: mine {:?} baseline {:?}", mine.get(key), theirs.get(key));
            }
            let found = found.into_iter().map(|(cause, sub)| (relabel(&cause, key).unwrap_or(cause), sub)).collect();
            report.add(0, key, found);
        }
    }
}

fn encoded_trec(world: &World, target_masters: &[u16], row: &StepRow) -> TRec {
    let output = world.names.get(&world.config.output_plugin).expect("output interned");
    let fid = row.fid.unwrap_or(0);
    let plugin = target_masters.get((fid >> 24) as usize).copied().unwrap_or(output);
    let mut names = world.names.clone();
    let sites = row
        .sites
        .iter()
        .filter(|s| s.kind == 'f')
        .filter_map(|s| Some(crate::site::Site { sub: s.sub, off: s.off, kind: SiteKind::FormRef(names.parse(&s.value)?) }))
        .collect();
    TRec { sig: sig_of(&row.sig), key: FormKey { plugin, local: fid & 0x00FF_FFFF }, flags: row.flags, subs: row.subs.clone(), sites, ..empty() }
}

pub fn merge_gate(cap: &Capture, side: &Side) -> Result<GateReport, ConversionError> {
    let (run, _, _) = records_report(cap)?;
    let mut report = GateReport { name: format!("merge {}->{}", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let theirs: BTreeMap<String, SideSig> = side.stats.by_signature.iter().cloned().collect();
    let mine: BTreeMap<String, SideSig> = run
        .by_sig
        .iter()
        .map(|(s, v)| (show(s), SideSig { seen: v.seen, translated: v.translated, vanilla_remapped: v.vanilla_remapped, dropped: v.dropped, deferred: v.deferred, failed: v.failed }))
        .collect();
    for sig in mine.keys().chain(theirs.keys()).collect::<BTreeSet<_>>() {
        let (a, b) = (mine.get(sig).copied().unwrap_or_default(), theirs.get(sig).copied().unwrap_or_default());
        let found = if a == b {
            Vec::new()
        } else if [(a.seen, b.seen), (a.translated, b.translated), (a.vanilla_remapped, b.vanilla_remapped), (a.dropped, b.dropped), (a.deferred, b.deferred), (a.failed, b.failed)].iter().all(|(x, y)| x <= y) {
            match (cap.run.source_game.as_str(), sig.as_str()) {
                ("fo76", "DIAL" | "INFO" | "SCEN") => {
                    *report.info.entry("stats: the quest-child tail's (the tail gate: main + tail = baseline)".into()).or_default() += 1;
                    Vec::new()
                }
                (_, "NAVM") => vec![("stats: projected NAVM tail (written with the worldspace rebuild; not in the step dumps)".into(), sig.clone())],
                _ => vec![("stats: baseline counts more (tail emissions absorbed after the main loop)".into(), sig.clone())],
            }
        } else {
            vec![(format!("stats differ: mine {a:?} baseline {b:?}"), sig.clone())]
        };
        report.add(0, sig, found);
    }
    report.info.insert("records".into(), u64::from(run.totals.translated + run.totals.dropped + run.totals.deferred + run.totals.failed + run.totals.vanilla_remapped));
    Ok(report)
}

pub(crate) fn records_report(cap: &Capture) -> Result<(RunReport, usize, usize), ConversionError> {
    let (mut run, mut warnings, mut decisions) = (RunReport::default(), 0, 0);
    let mut lines = Lines::open(&cap.dir.join("records.jsonl.zst"))?;
    let mut names = PluginNames::default();
    loop {
        let chunk = lines.chunk(CHUNK * 4)?;
        if chunk.is_empty() {
            break;
        }
        let mut cands = Vec::with_capacity(chunk.len());
        for line in chunk {
            let r: RecordRow = parse_row(&line)?;
            warnings += r.warnings.len();
            decisions += r.decisions.len();
            let key = names.parse(&r.src).unwrap_or(FormKey { plugin: 0, local: 0 });
            let mut c = Cand::new(key, TRec { sig: sig_of(&r.src_sig), ..empty() }, Vec::new());
            c.seen = r.seen;
            c.disposition = disposition(&r.disposition);
            c.deferred = r.deferred.iter().map(|_| (key, Deferred::V2Pipeline)).collect();
            cands.push(c);
        }
        driver::merge(&mut run, cands);
    }
    Ok((run, warnings, decisions))
}
