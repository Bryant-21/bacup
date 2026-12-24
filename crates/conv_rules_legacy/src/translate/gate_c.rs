//! Lane C's gates against the recorded FNV/FO3 dump. [`pass_a_gate`]: every enumerated record through the lanes' `admit`
//! steps, the baseline's disposition and lane C's pass-A steps over the baseline's final mapper, checking the record's FNV
//! `SCRI` links and lane C's run warnings; then the run gates over every chunk and [`super::lane_c::finish`] against the
//! run log's coverage line. [`seed_gate`]: [`super::seed::seed_mapper`] on an empty mapper, then the preallocation replayed
//! from it, checking every intent, the whole table and the allocator state against the baseline's final mapper, and the
//! generated `EQUP` records against the `after` tap.

use conv_core::error::ConversionError;
use std::collections::BTreeSet;
use std::path::Path;

use conv_core::plugin::{Plugin, Sig};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde::Deserialize;

use conv_translate::default::Decoder;
use conv_translate::driver::mapper::{EidIndex, Mapper, MapperState};
use conv_translate::driver::{self, Cand, Disposition, Pass};
use conv_translate::emit::Emitter;
use conv_translate::baseline::driver_gate::{explain, final_mapper, pool, record_index, side};
use conv_translate::baseline::gate::{show, source_raw_id, GateReport};
use conv_translate::baseline::load::{parse_row, Capture, Lines, RecordRow};
use conv_translate::site::FormKey;
use conv_translate::slots::SchemaFlags;
use conv_translate::world::{Deferred, World};

use super::lane_c::{self, FnvScriLink};
use super::seed::{self, PreflightRow};
use super::{lane_steps, order, Family, Lane, Named, NamedSerial, Slot};

const CHUNK: usize = 4096;

const WARNINGS: &[&str] = &["fnv_scri:", "strict FNV quest slice SCRI capture failed:", "translated FNV SCRI attachment:"];

fn ordered<T>(slot: Slot, family: Family, mut named: Vec<(&'static str, T)>, drop: &[String]) -> Vec<(&'static str, T)> {
    named.retain(|(n, _)| !drop.iter().any(|d| d == n));
    let order = order(family, slot);
    named.sort_by_key(|(n, _)| order.iter().position(|(o, _)| o == n));
    named
}

pub fn admit_steps(world: &World, family: Family, lanes: &[Lane], drop: &[String]) -> Named {
    ordered(Slot::Admit, family, lanes.iter().flat_map(|&l| lane_steps(world, family, l).admit).collect(), drop)
}

struct Serial {
    on_allocate: NamedSerial,
    after_remap: NamedSerial,
    on_deferred: NamedSerial,
}

fn serial_steps(world: &World, family: Family, lanes: &[Lane], drop: &[String]) -> Serial {
    let (mut a, mut r, mut d) = (Vec::new(), Vec::new(), Vec::new());
    for &l in lanes {
        let s = lane_steps(world, family, l);
        a.extend(s.on_allocate);
        r.extend(s.after_remap);
        d.extend(s.on_deferred);
    }
    Serial { on_allocate: ordered(Slot::OnAllocate, family, a, drop), after_remap: ordered(Slot::AfterRemap, family, r, drop), on_deferred: ordered(Slot::OnDeferred, family, d, drop) }
}

fn lane_warnings(ws: &[String]) -> Vec<&String> {
    ws.iter().filter(|w| WARNINGS.iter().any(|p| w.starts_with(p))).collect()
}

/// The `legacy_creature_race_coverage:` line of the run's log.
fn logged_coverage(run_log: &Path) -> Option<String> {
    let text = source_vfs::read_to_string(run_log).ok()?;
    text.lines().rev().find_map(|l| l.find("legacy_creature_race_coverage:").map(|at| l[at..].trim_end().to_string()))
}

pub fn pass_a_gate(cap: &Capture, world: &mut World, lanes: &[Lane], drop: &[String], threads: usize, run_log: &Path) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let family = Family::of(world).ok_or(ConversionError::InvalidData("not a legacy source".into()))?;
    let side = side(cap)?;
    let mut state = final_mapper(world, &side.mapper)?;
    let mut map = std::mem::take(&mut world.mapper);
    let w = &*world;
    let admit = admit_steps(w, family, lanes, drop);
    let serial = serial_steps(w, family, lanes, drop);
    let gates: Vec<_> = lanes.iter().flat_map(|&l| lane_steps(w, family, l).gates).collect();
    let decoder = Decoder::new(w);
    let dropped = if drop.is_empty() { String::new() } else { format!(" without {}", drop.join(",")) };
    let label: String = lanes.iter().map(|l| format!("{l:?}").to_lowercase()).collect();
    let mut report = GateReport { name: format!("8{label}{dropped} PassA {}->{} ({threads} workers)", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let mut rows = Lines::open(&cap.dir.join("records.jsonl.zst"))?;
    loop {
        let chunk = rows.chunk(CHUNK)?;
        if chunk.is_empty() {
            break;
        }
        let prepared: Vec<Result<(RecordRow, Cand), ConversionError>> = pool.install(|| {
            chunk
                .par_iter()
                .map(|line| {
                    let row: RecordRow = parse_row(line)?;
                    let rec = source_raw_id(w, &row.src).and_then(|raw| w.source.read(raw)).ok_or_else(|| ConversionError::InvalidData(format!("{}: not in source", row.src)))?;
                    let d = decoder.decode(w, &rec);
                    let mut c = Cand::new(d.trec.key, d.trec, d.kinds);
                    c.seen = true;
                    for (_, step) in &admit {
                        let outcome = step(w, &mut c);
                        if !c.apply(outcome) {
                            break;
                        }
                    }
                    Ok((row, c))
                })
                .collect()
        });
        let mut items = Vec::with_capacity(prepared.len());
        for p in prepared {
            items.push(p?);
        }
        // The baseline's pass-P outcome, then lane C's pass-A steps in position order.
        let mut mapper = Mapper { state: &mut state, map: &mut map };
        let mut found_by: Vec<Vec<(String, String)>> = Vec::with_capacity(items.len());
        for (row, c) in &mut items {
            let mut found = Vec::new();
            let baseline = driver_disposition(&row.disposition);
            if c.live() && baseline != Disposition::Translated && baseline != Disposition::VanillaRemapped {
                c.disposition = baseline;
                if baseline == Disposition::Deferred {
                    c.deferred.push((c.source, if row.deferred.iter().any(|(_, k)| k == "FnvLegacyScripting") { Deferred::FnvLegacyScripting } else { Deferred::V2Pipeline }));
                }
            } else if !c.live() && c.disposition != baseline {
                found.push((format!("admit: {:?}, baseline {baseline:?}", c.disposition), show(&c.source_sig)));
            }
            if c.disposition == Disposition::Deferred {
                for (_, step) in &serial.on_deferred {
                    let outcome = step(w, &mut mapper, c);
                    c.warnings.extend(outcome.warnings.iter().map(ToString::to_string));
                }
            } else if c.live() {
                match mapper.lookup(c.source) {
                    Some(target) => c.rec.key = target,
                    None => found.push(("A: no target in the baseline's final table".into(), show(&c.source_sig))),
                }
                let mut live = true;
                for (_, step) in &serial.on_allocate {
                    let outcome = step(w, &mut mapper, c);
                    live = c.apply(outcome);
                    if !live {
                        break;
                    }
                }
                if live && baseline == Disposition::VanillaRemapped {
                    c.disposition = Disposition::VanillaRemapped;
                } else if live {
                    for (_, step) in &serial.after_remap {
                        let outcome = step(w, &mut mapper, c);
                        if !c.apply(outcome) {
                            break;
                        }
                    }
                }
            }
            if let Some(f) = &c.fatal {
                found.push((format!("A: run error {}", f.split(':').next().unwrap_or(f)), show(&c.source_sig)));
            }
            found_by.push(found);
        }
        std::mem::drop(mapper);
        let cands: Vec<Cand> = items.iter_mut().map(|(_, c)| std::mem::replace(c, Cand::new(FormKey { plugin: 0, local: 0 }, empty(), Vec::new()))).collect();
        for gate in &gates {
            for pass in [Pass::P, Pass::F, Pass::E] {
                if let Err(e) = gate(w, pass, &cands) {
                    let e = e.to_string();
        report.add(0, "run gate", vec![(format!("run gate {pass:?}: {}", e.split(':').next().unwrap_or(&e)), e.to_string())]);
                }
            }
        }
        for (((row, _), c), mut found) in items.iter().zip(&cands).zip(found_by) {
            let mine: Vec<(String, String)> = c.reports.iter().filter_map(|r| r.downcast_ref::<FnvScriLink>()).map(|l| (l.target_form_key.clone(), l.source_scpt_form_key.clone())).collect();
            if mine != row.fnv_scri_links {
                found.push(("A: FNV SCRI links".into(), show(&c.source_sig)));
            } else if !mine.is_empty() {
                *report.info.entry(format!("SCRI links equal ({})", if c.disposition == Disposition::Deferred { "deferred" } else { "written" })).or_default() += 1;
            }
            if lane_warnings(&c.warnings) != lane_warnings(&row.warnings) {
                found.push(("P/A: lane C run warnings".into(), show(&c.source_sig)));
            }
            if c.note::<lane_c::ScriTarget>().is_some() {
                *report.info.entry("SCRI captured, not linked (vanilla-remapped, dropped or failed)".into()).or_default() += 1;
            }
            if explain(row.i) {
                println!("i{} {} mine {:?} {:?} links {mine:?} | baseline {} {:?} {:?}", row.i, row.src, c.disposition, c.warnings, row.disposition, row.warnings, row.fnv_scri_links);
            }
            report.add(row.i, &row.src, found);
        }
    }
    world.mapper = map;
    match (lane_c::finish(world), logged_coverage(run_log)) {
        (Ok(mine), Some(theirs)) if mine == theirs => {
            report.info.insert("finish: coverage line equal to the run log".into(), 1);
        }
        (mine, theirs) => report.add(u64::MAX, "finish", vec![(format!("finish: {mine:?} vs log {theirs:?}"), "finish".into())]),
    }
    Ok(report)
}

fn driver_disposition(text: &str) -> Disposition {
    match text {
        "translated" => Disposition::Translated,
        "dropped" => Disposition::Dropped,
        "deferred" => Disposition::Deferred,
        "vanilla_remapped" => Disposition::VanillaRemapped,
        _ => Disposition::Failed,
    }
}

fn empty() -> conv_translate::rec::TRec {
    conv_translate::rec::TRec { sig: [0; 4], key: FormKey { plugin: 0, local: 0 }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() }
}

#[derive(Deserialize)]
struct Light {
    i: u64,
    src: String,
    sig: String,
    eid: Option<String>,
}

fn sig_of(text: &str) -> Sig {
    let mut s = [b' '; 4];
    s.iter_mut().zip(text.bytes()).for_each(|(d, b)| *d = b);
    s
}

/// The target preflight built from the target masters: the first record per (EditorID, signature), in master order.
pub fn preflight_from_masters(eids: &EidIndex) -> Vec<PreflightRow> {
    let mut rows: Vec<PreflightRow> = Vec::new();
    for (eid, entries) in &eids.by_eid {
        let mut seen: BTreeSet<Sig> = BTreeSet::new();
        for (key, sig) in entries {
            if seen.insert(*sig) {
                rows.push(PreflightRow { editor_id: eid.clone(), target: *key, sig: *sig });
            }
        }
    }
    rows
}

pub fn seed_gate(cap: &Capture, world: &mut World, after_tap: &Path, drop: &[String]) -> Result<GateReport, ConversionError> {
    let dropped = if drop.is_empty() { String::new() } else { format!(" without {}", drop.join(",")) };
    let mut report = GateReport { name: format!("seed{dropped} {}->{}", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let side = side(cap)?;
    let baseline_state = final_mapper(world, &side.mapper)?;
    let baseline = std::mem::take(&mut world.mapper);

    let mut state = MapperState::new(driver::mapper_options(world), baseline_state.eids.clone());
    let preflight = preflight_from_masters(&state.eids);
    let records = seed::seed_mapper_without(world, &mut state, &preflight, drop)?;
    let seeded: FxHashMap<FormKey, FormKey> = world.mapper.clone();
    report.info.insert("seeded mappings".into(), seeded.len() as u64);
    report.info.insert("generated EQUP".into(), records.len() as u64);

    // Every seed survives to the baseline's final table.
    for (n, (s, t)) in seeded.iter().enumerate() {
        let found = match baseline.get(s) {
            Some(o) if o == t => Vec::new(),
            Some(_) => vec![("seed: differs from the baseline's final table".to_string(), world.names.render(*s))],
            None => vec![("seed: not in the baseline's final table".to_string(), world.names.render(*s))],
        };
        report.add(n as u64, &world.names.render(*s), found);
    }

    // The preallocation from the seeded state: the legacy floor, then every intent in order.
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
            if line.contains("FnvLegacyScripting") {
                let r: RecordRow = parse_row(&line)?;
                if r.deferred.iter().any(|(_, k)| k == "FnvLegacyScripting") {
                    let rec = source_raw_id(world, &r.src).and_then(|raw| world.source.read(raw)).ok_or_else(|| ConversionError::InvalidData(format!("{}: not in source", r.src)))?;
                    intents.push((record_index(&line)?, r.src, decoder.decode(world, &rec).eid, rec.sig));
                }
            }
        }
    }
    intents.sort_by_key(|t| t.0);
    driver::legacy_allocation_floor(world, &mut state, &enumeration)?;
    let mut map = std::mem::take(&mut world.mapper);
    let mut mapper = Mapper { state: &mut state, map: &mut map };
    for (i, src, eid, sig) in &intents {
        let Some(key) = world.names.parse(src) else {
            report.add(*i, src, vec![("source FormKey unparsable".into(), show(sig))]);
            continue;
        };
        let mine = mapper.try_allocate_or_resolve(key, eid.as_deref(), *sig)?;
        let found = match baseline.get(&key) {
            Some(t) if *t == mine => Vec::new(),
            Some(_) => vec![("intent: target differs".into(), show(sig))],
            None => vec![("intent: missing from the baseline table".into(), show(sig))],
        };
        report.add(*i, src, found);
    }
    report.info.insert("intents replayed".into(), intents.len() as u64);

    let mut table = Vec::new();
    for (s, t) in &map {
        match baseline.get(s) {
            Some(o) if o == t => {}
            Some(_) => table.push(("table: entry differs".to_string(), world.names.name(s.plugin).to_string())),
            None => table.push(("table: entry the baseline lacks".to_string(), world.names.name(s.plugin).to_string())),
        }
    }
    // Entries the baseline added after the preallocation, each an identity: the projected NAVM tail
    // (source NAVM, preserved ids) and pass A's serial normaliser identity registrations
    // (lane B: FO4 actor values, generated ids).
    let output = state.options.output;
    let mut later_used = state.used.clone();
    for s in baseline.keys().filter(|s| !map.contains_key(s)) {
        let t = baseline[s];
        let source_sig = (world.names.name(s.plugin).eq_ignore_ascii_case(&world.source.name)).then(|| world.source.read((world.source.masters.len() as u32) << 24 | s.local)).flatten().map(|r| r.sig);
        if std::env::var("TRANSLATE_SEED_SAMPLE").is_ok() {
            println!("later {} -> {}", world.names.render(*s), world.names.render(t));
        }
        if t.plugin == output {
            later_used.insert(t.local);
        }
        let what = match (source_sig, *s == t) {
            (Some(sig), true) if sig == *b"NAVM" => "projected NAVM tail (identity, after translate)",
            (None, true) => "serial normaliser identity registration (lane B, pass A)",
            _ => {
                table.push(("table: baseline entry missing (not seeded, not an intent)".to_string(), world.names.render(*s)));
                continue;
            }
        };
        *report.info.entry(format!("baseline entries added later: {what}")).or_default() += 1;
    }
    let st = &state;
    if st.next_object_id != baseline_state.next_object_id {
        table.push((format!("allocator: next {:06X} vs {:06X}", st.next_object_id, baseline_state.next_object_id), "next".into()));
    }
    if later_used != baseline_state.used {
        table.push((format!("allocator: used ({} + later identities vs {})", st.used.len(), baseline_state.used.len()), "used".into()));
    }
    for (what, mine, theirs) in [("reserved", &st.reserved, &baseline_state.reserved), ("leased", &st.leased, &baseline_state.leased)] {
        if mine != theirs {
            table.push((format!("allocator: {what} ({} vs {})", mine.len(), theirs.len()), what.into()));
        }
    }
    report.add(u64::MAX - 1, "table+allocator", table);

    let plugin = Plugin::open(after_tap).map_err(|e| ConversionError::context(format!("{}: {e}", after_tap.display()), e))?;
    let mut emitter = Emitter::new(&cap.run.target_game, &cap.run.target_masters, None);
    let tflags = SchemaFlags::of(&world.target_defs);
    for g in records {
        let rec = emitter.emit(&world.target_defs, &world.source_defs, &tflags, &world.names, &g.trec.sig, &g.trec, &g.kinds);
        let found = match plugin.read(rec.form_id) {
            None => vec![("EQUP: no record in the after tap".to_string(), show(&rec.sig))],
            Some(t) if t.sig != rec.sig || t.subs.len() != rec.subs.len() || t.subs.iter().zip(&rec.subs).any(|(a, b)| a.sig != b.sig) => {
                vec![(format!("EQUP: shape {:?} vs {:?}", rec.subs.iter().map(|s| show(&s.sig)).collect::<Vec<_>>(), t.subs.iter().map(|s| show(&s.sig)).collect::<Vec<_>>()), show(&rec.sig))]
            }
            Some(t) => rec.subs.iter().zip(&t.subs).filter(|(a, b)| a != b).map(|(a, _)| ("EQUP: bytes".to_string(), format!("EQUP.{}", show(&a.sig)))).collect(),
        };
        report.add(u64::from(rec.form_id), &world.names.render(g.trec.key), found);
    }
    Ok(report)
}
