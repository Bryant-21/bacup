//! Step gate over a capture: run a step on every record of the dump and count mismatches by
//! cause. The decode gate reads each `decode` row's source record from the capture's source plugin.

use conv_core::error::ConversionError;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use conv_core::plugin::{FLAG_COMPRESSED, Plugin, Rec};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use super::decode_step::{decode_step, DecodeStep};
use super::load::{parse_row, Capture, DumpSite, StepRow};
use crate::site::{LStr, Site, SiteKind};
use crate::default::{Decoder, Kind};
use crate::slots::{Dec, Hand};
use crate::world::{RunConfig, World};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CauseCount {
    pub records: u64,
    pub subs: u64,
    pub first: (u64, String),
    pub by_sub: BTreeMap<String, (u64, u64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GateReport {
    pub name: String,
    pub rows: u64,
    pub equal: u64,
    pub causes: BTreeMap<String, CauseCount>,
    pub info: BTreeMap<String, u64>,
}

impl GateReport {
    pub fn text(&self) -> String {
        let mut out = format!("{}: rows={} equal={} mismatched={}\n", self.name, self.rows, self.equal, self.rows - self.equal);
        for (cause, c) in &self.causes {
            let _ = writeln!(out, "  {cause}: records={} subs={} first=i{} {}", c.records, c.subs, c.first.0, c.first.1);
            let mut top: Vec<(&String, &(u64, u64))> = c.by_sub.iter().collect();
            top.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
            let list: Vec<String> = top.iter().take(8).map(|(k, (n, i))| format!("{k} {n} (i{i})")).collect();
            let _ = writeln!(out, "    {}{}", list.join(", "), if top.len() > 8 { format!(", +{} more", top.len() - 8) } else { String::new() });
        }
        for (what, n) in &self.info {
            let _ = writeln!(out, "  info {what}: {n}");
        }
        out
    }

    pub fn add(&mut self, i: u64, src: &str, found: Vec<(String, String)>) {
        self.rows += 1;
        if found.is_empty() {
            self.equal += 1;
            return;
        }
        let mut seen: Vec<&str> = Vec::new();
        for (cause, sub) in &found {
            let c = self.causes.entry(cause.clone()).or_insert_with(|| CauseCount { first: (i, src.to_string()), ..CauseCount::default() });
            c.subs += 1;
            c.by_sub.entry(sub.clone()).or_insert((0, i)).0 += 1;
            if !seen.contains(&cause.as_str()) {
                seen.push(cause);
                c.records += 1;
            }
        }
    }
}

pub fn load_source_strings(plugin_name: &str, dir: &Path, language: &str) -> FxHashMap<u32, String> {
    esp_authoring_core::plugin_runtime::strings::load_string_tables_native(plugin_name, Some(&dir.to_string_lossy()), Some(language))
        .unwrap_or_default()
        .into_iter()
        .collect()
}

pub type RecoveredStrings = (FxHashMap<u32, String>, Vec<(u32, String, String)>);

type RowResult = (u64, String, Vec<(String, String)>);

/// Source lstring id → text as the baseline resolved it: every `t` site of the `decode` rows, and every
/// localized string the baseline wrote inline as a zstring (an encode definition that is not `lstring`, e.g.
/// Starfield INFO `NAM1`), keyed by the id in the source subrecord. For merged sources whose string tables the
/// capture did not keep. Ids that resolved to two texts go in the second map.
pub fn recover_source_strings(cap: &Capture, world: &World) -> Result<RecoveredStrings, ConversionError> {
    let decoder = Decoder::new(world);
    let mut lines = cap.step_lines("decode")?;
    let mut map: FxHashMap<u32, String> = FxHashMap::default();
    let mut conflicts = Vec::new();
    loop {
        let chunk = lines.chunk(8192)?;
        if chunk.is_empty() {
            break;
        }
        let found: Vec<Vec<(u32, String)>> = chunk
            .par_iter()
            .map(|line| {
                let Ok(row) = parse_row::<StepRow>(line) else { return Vec::new() };
                let Some(rec) = source_raw_id(world, &row.src).and_then(|raw| world.source.read(raw)) else { return Vec::new() };
                // Output subs are the source subs minus skipped ones; texts are only taken when the
                // signatures line up one to one.
                if rec.subs.len() != row.subs.len() || rec.subs.iter().zip(&row.subs).any(|(a, b)| a.sig != b.sig) {
                    return Vec::new();
                }
                let id = |j: usize| {
                    let data = &rec.subs[j].data;
                    (data.len() == 4).then(|| u32::from_le_bytes(data[..4].try_into().unwrap()))
                };
                let mut out: Vec<(u32, String)> =
                    row.sites.iter().filter(|s| s.kind == 't' && s.off == 0).filter_map(|s| Some((id(s.sub as usize)?, s.value.clone()))).collect();
                let kinds = decoder.decode(world, &rec).kinds;
                if kinds.len() == rec.subs.len() {
                    for (j, sub) in row.subs.iter().enumerate() {
                        let inline = kinds[j] == Kind::LStr && sub.data.last() == Some(&0) && sub.data != rec.subs[j].data && !row.sites.iter().any(|s| s.sub as usize == j);
                        if inline && let Some(id) = id(j).filter(|&id| id != 0) {
                            out.push((id, crate::default::zstring(&sub.data)));
                        }
                    }
                }
                out
            })
            .collect();
        for (id, text) in found.into_iter().flatten() {
            match map.get(&id) {
                Some(old) if *old != text => conflicts.push((id, old.clone(), text)),
                Some(_) => {}
                None => {
                    map.insert(id, text);
                }
            }
        }
    }
    Ok((map, conflicts))
}

pub fn capture_world(cap: &Capture, source: &Path, strings: FxHashMap<u32, String>) -> Result<World, ConversionError> {
    let plugin = Plugin::open(source).map_err(|e| ConversionError::context(format!("{}: {e}", source.display()), e))?;
    let config = RunConfig {
        source_game: cap.run.source_game.clone(),
        target_game: cap.run.target_game.clone(),
        output_plugin: cap.run.output_plugin.clone(),
        target_localized: true,
    };
    World::new(config, Arc::new(plugin), cap.run.source_localized, strings, Vec::new(), Vec::new())
}

pub fn decode_gate(cap: &Capture, world: &World, threads: usize, tail: bool) -> Result<GateReport, ConversionError> {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(ConversionError::external)?;
    let decoder = Decoder::new(world);
    let mut lines = cap.lines("decode", tail)?;
    let name = format!("decode{} {}->{} ({} workers)", if tail { " tail" } else { "" }, cap.run.source_game, cap.run.target_game, threads);
    let mut report = GateReport { name, ..GateReport::default() };
    loop {
        let chunk = lines.chunk(8192)?;
        if chunk.is_empty() {
            break;
        }
        let results: Vec<Result<RowResult, ConversionError>> =
            pool.install(|| chunk.par_iter().map(|line| compare_decode_row(world, &decoder, line)).collect());
        for result in results {
            let (i, src, found) = result?;
            report.add(i, &src, found);
        }
    }
    Ok(report)
}

pub fn explain_decode_row(cap: &Capture, world: &World, i: u64, tail: bool) -> Result<String, ConversionError> {
    let decoder = Decoder::new(world);
    let mut lines = cap.lines("decode", tail)?;
    loop {
        let chunk = lines.chunk(8192)?;
        if chunk.is_empty() {
            return Err(ConversionError::InvalidData(format!("no decode row {i}")));
        }
        for line in chunk {
            let row: StepRow = parse_row(&line)?;
            if row.i != i {
                continue;
            }
            let rec = world.source.read(source_raw_id(world, &row.src).ok_or(ConversionError::InvalidData("lookup".into()))?).ok_or(ConversionError::InvalidData("read".into()))?;
            let step = decode_step(world, &decoder, &rec);
            let mut out = format!("i{i} {} {} flags baseline={:#x} mine={:#x}
", row.src, row.sig, row.flags, step.trec.flags);
            for (j, sub) in row.subs.iter().enumerate() {
                let mine = step.trec.subs.get(j);
                let same = mine.is_some_and(|m| m == sub);
                let _ = writeln!(out, "  {j} {} {} baseline={}", if same { "=" } else { "!" }, show(&sub.sig), hex(&sub.data));
                if let Some(m) = mine.filter(|_| !same) {
                    let _ = writeln!(out, "        mine  {} {} [{}]", show(&m.sig), hex(&m.data), label(world, &step, j));
                }
            }
            let _ = writeln!(out, "  baseline sites {:?}
  mine   sites {:?}", row.sites, step.trec.sites.iter().map(|s| render(world, s)).collect::<Vec<_>>());
            let _ = writeln!(out, "  baseline rwarn {:?}
  mine   rwarn {:?}", row.rwarn, step.trec.warnings.iter().map(ToString::to_string).collect::<Vec<_>>());
            return Ok(out);
        }
    }
}

fn hex(data: &[u8]) -> String {
    let text: String = data.iter().take(48).map(|b| format!("{b:02x}")).collect();
    if data.len() > 48 { format!("{text}..({} B)", data.len()) } else { text }
}

fn compare_decode_row(world: &World, decoder: &Decoder, line: &str) -> Result<RowResult, ConversionError> {
    let row: StepRow = parse_row(line)?;
    let rec_name = row.sig.clone();
    let Some(raw) = source_raw_id(world, &row.src) else {
        return Ok((row.i, row.src, vec![("lookup: source FormKey not in the source plugin".into(), rec_name)]));
    };
    let Some(rec) = world.source.read(raw) else {
        return Ok((row.i, row.src, vec![("lookup: source record not readable".into(), rec_name)]));
    };
    let step = decode_step(world, decoder, &rec);
    Ok((row.i, row.src.clone(), compare(world, &rec, &step, &row)))
}

pub fn source_raw_id(world: &World, src: &str) -> Option<u32> {
    let (hex, plugin) = src.split_once('@')?;
    let local = u32::from_str_radix(hex, 16).ok()?;
    let source = &world.source;
    let index = if plugin.eq_ignore_ascii_case(&source.name) {
        source.own_index()
    } else {
        source.masters.iter().position(|m| m.eq_ignore_ascii_case(plugin))? as u32
    };
    Some(index << 24 | local)
}

pub(crate) fn render(world: &World, site: &Site) -> DumpSite {
    let (kind, value) = match &site.kind {
        SiteKind::FormRef(key) => ('f', world.names.render(*key)),
        SiteKind::LStr(LStr::Text(text)) => ('t', text.clone()),
        SiteKind::LStr(LStr::Id(id)) => ('i', id.to_string()),
    };
    DumpSite { kind, sub: site.sub, off: site.off, value }
}

pub fn show(sig: &[u8; 4]) -> String {
    String::from_utf8_lossy(sig).into_owned()
}

/// The delta a decoded subrecord carries on purpose: a bug of the baseline pipeline, fixed.
pub(crate) fn delta(kind: Kind, source: &[u8]) -> Option<&'static str> {
    match kind {
        Kind::Str if std::str::from_utf8(source.split(|&b| b == 0).next().unwrap_or_default()).is_err() => {
            Some("delta:zstring keeps its code-page bytes (baseline re-wrote them as UTF-8)")
        }
        Kind::Int(n) | Kind::Uint(n) if !source.is_empty() && source.len() < usize::from(n) => {
            Some("delta:short integer zero-extended (baseline dropped the subrecord)")
        }
        Kind::Hand(Hand::IdleCtda) => Some("delta:idle-ctda keeps its 32 source bytes (baseline wrote 0 bytes)"),
        Kind::Hand(Hand::LvlnLvlo) => Some("delta:lvlo zero-fills chance_none (baseline wrote 11 bytes)"),
        Kind::Hand(Hand::LvspLvlo) => Some("delta:lvsp-lvlo keeps the spell, 12 bytes (baseline wrote level+count, 4 bytes)"),
        Kind::Hand(Hand::SkyrimStruct) => Some("delta:skyrim-struct zero-fills target fields the source lacks (baseline shifted the later fields)"),
        _ => None,
    }
}

fn label(world: &World, step: &DecodeStep, j: usize) -> String {
    let slot = &step.slots[step.origin[j]];
    if step.kinds[j] == Kind::Relaid {
        return "relayout".into();
    }
    if let Some(rule) = slot.dec_rule.filter(|_| matches!(slot.dec, Dec::Hand(_) | Dec::Raw)).or(slot.enc_rule).or(slot.dec_rule) {
        return rule.to_string();
    }
    let rec = world.source_defs.rec(&step.trec.sig);
    let def = slot.dec_def.and_then(|i| rec.map(|r| r.def(i)));
    let codec = def.and_then(|d| d.codec.clone()).unwrap_or_else(|| "raw".into());
    let codec = codec.split(':').next().unwrap_or_default().to_string();
    format!("codec:{codec}")
}

fn compare(world: &World, source: &Rec, step: &DecodeStep, row: &StepRow) -> Vec<(String, String)> {
    let delta_of = |j: usize| delta(step.kinds[j], &source.subs[step.origin[j]].data);
    let mut found = Vec::new();
    let rec = show(&step.trec.sig);
    let mine = &step.trec.subs;
    if mine.len() != row.subs.len() || mine.iter().zip(&row.subs).any(|(a, b)| a.sig != b.sig) {
        found.push(("sub-list".into(), rec.clone()));
    } else {
        let mut sites: BTreeMap<u32, (Vec<DumpSite>, Vec<DumpSite>)> = BTreeMap::new();
        for s in &step.trec.sites {
            sites.entry(s.sub).or_default().0.push(render(world, s));
        }
        for s in &row.sites {
            sites.entry(s.sub).or_default().1.push(s.clone());
        }
        for (j, (a, b)) in mine.iter().zip(&row.subs).enumerate() {
            let key = format!("{rec}.{}", show(&a.sig));
            if a.data != b.data {
                let label = label(world, step, j);
                let cause = if let Some(d) = delta_of(j) {
                    d.to_string()
                } else if label == "codec:lstring" && a.data.len() == 4 && b.data.last() == Some(&0) {
                    // The source's lstring id was resolved and written inline by a non-lstring encode def;
                    // only `t` sites are recoverable from a dump, so the text is missing on this side.
                    let text = if b.data.starts_with(b"LOC_") { "a LOC_ placeholder" } else { "text" };
                    format!("bytes lstring: baseline wrote {text} inline (merged string tables not in the capture)")
                } else {
                    format!("bytes {label}")
                };
                found.push((cause, key.clone()));
            }
            if let Some((m, o)) = sites.get(&(j as u32))
                && m != o
            {
                let only_text = m.len() == o.len() && m.iter().zip(o).all(|(x, y)| (x.kind, x.sub, x.off) == (y.kind, y.sub, y.off) && (x.kind == 't' || x.value == y.value));
                let cause = if only_text { "sites lstring-text (source string tables)".to_string() } else { format!("sites {}", label(world, step, j)) };
                found.push((cause, key));
            }
        }
    }
    let warnings: Vec<String> = step.trec.warnings.iter().map(ToString::to_string).collect();
    if warnings != row.rwarn {
        let short_int = (0..step.kinds.len()).any(|j| delta_of(j).is_some_and(|d| d.starts_with("delta:short integer")));
        found.push((if short_int { "rwarn delta:short integer (no truncated warning)".into() } else { "rwarn".into() }, rec.clone()));
    }
    match step.trec.flags ^ row.flags {
        0 => {}
        FLAG_COMPRESSED => found.push(("flags: compressed bit (conv_core::Rec clears it)".into(), rec.clone())),
        _ => found.push(("flags".into(), rec.clone())),
    }
    if step.eid != row.eid {
        found.push(("eid".into(), rec.clone()));
    }
    if row.err.is_some() {
        found.push(("baseline encode error".into(), rec));
    }
    found
}
