//! The whole-plugin gate: [`crate::run`] on a capture's source, compared with the capture's baseline: the
//! `after-phase_translate_v2` tap (records, bytes, group, order), the final string tables, the mapper,
//! per-signature stats, the run's warnings and decisions and the whole-plugin state. Every difference is counted
//! under a cause; causes starting `delta:` are listed behaviour changes, `harness:` are inputs the gate takes from
//! the baseline, the rest are unexplained.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use conv_core::plugin::{Plugin, Rec};
use conv_core::world::GroupKey;
use conv_translate::driver::{RunReport, SigStats};
use conv_translate::emit::Emitter;
use conv_translate::baseline::driver_gate::{add_masters, compare_full, pool, relocation_from_dump, side, Side, SideSig};
use conv_translate::baseline::emit_gate::{compare_strings, initial_strings};
use conv_translate::baseline::gate::{capture_world, load_source_strings, recover_source_strings, show, GateReport};
use conv_translate::baseline::load::Capture;
use conv_translate::world::World;
use regen_taps::read::TapFile;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Deserialize;

use crate::{fo76_generated_floor, preflight, Options};

pub struct Inputs {
    /// `<dumps>/<pair>` (holds `baseline/`, `source/`, `taps/`).
    pub root: PathBuf,
    pub fo4_data: PathBuf,
    pub extracted: PathBuf,
    /// The capture run's `--exclude-record` signatures.
    pub exclude: Vec<[u8; 4]>,
}

struct Written {
    sig: [u8; 4],
    flags: u32,
    form_version: u16,
    version_control: u32,
    version2: u16,
    subs: Vec<([u8; 4], Vec<u8>)>,
    group: Vec<GroupKey>,
}

const COMPRESSED: u32 = 0x0004_0000;

pub fn world(inputs: &Inputs, cap: &Capture) -> Result<World, ConversionError> {
    let source = inputs.root.join("source").join(&cap.run.source_plugin);
    let strings = if cap.run.source_localized && !source_vfs::is_file(&inputs.root.join("source/merge_report.json")) {
        load_source_strings(&cap.run.source_plugin, &inputs.extracted.join(&cap.run.source_game).join("Strings"), "en")
    } else {
        Default::default()
    };
    let mut world = capture_world(cap, &source, strings)?;
    // A merged source was translated with the merge stage's tables, which the capture did not keep.
    if cap.run.source_localized && source_vfs::is_file(&inputs.root.join("source/merge_report.json")) {
        world.source_strings = recover_source_strings(cap, &world)?.0;
    }
    add_masters(cap, &mut world, &inputs.fo4_data)?;
    Ok(world)
}

fn mine(out: conv_core::world::World) -> Vec<(u32, Written)> {
    let output = out.into_output();
    output
        .added
        .into_iter()
        .map(|r: Rec| {
            let group = output.placement.get(&r.form_id).cloned().unwrap_or_else(|| vec![GroupKey { label: r.sig, kind: 0 }]);
            (r.form_id, Written { sig: r.sig, flags: r.flags, form_version: r.form_version, version_control: r.version_control, version2: r.version2, subs: r.subs.into_iter().map(|s| (s.sig, s.data)).collect(), group })
        })
        .collect()
}

fn theirs(path: &Path) -> Result<Vec<(u32, Written)>, ConversionError> {
    let tap = TapFile::open(path).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
    let view = tap.view().map_err(ConversionError::external)?;
    view.entries
        .iter()
        .map(|e| {
            let bytes = e.payload.bytes().map_err(ConversionError::external)?;
            let subs = regen_taps::read::split_subrecords(&bytes).into_iter().map(|(s, d)| (s, d.to_vec())).collect();
            let h = e.head;
            Ok((h.form_id, Written { sig: h.sig, flags: h.flags, form_version: h.form_version, version_control: h.version_control, version2: h.version2, subs, group: view.groups[e.group as usize].clone() }))
        })
        .collect()
}

/// `mine` is the code-page form of `theirs` (the baseline read invalid UTF-8 as Latin-1, wrote UTF-8).
fn code_page(mine: &[u8], theirs: &[u8]) -> bool {
    mine != theirs && mine.iter().map(|&b| b as char).collect::<String>().into_bytes() == theirs
}

/// The cause of a subrecord difference: a listed delta, a known tail cause or `unexplained`.
fn label(pair: &str, rec: &[u8; 4], sub: &[u8; 4], mine: Option<&[u8]>, theirs: Option<&[u8]>) -> String {
    let (r, s) = (show(rec), show(sub));
    let zero = |d: Option<&[u8]>| d.is_some_and(|d| d.iter().all(|b| *b == 0));
    match (mine, theirs) {
        (Some(a), Some(b)) if code_page(a, b) => "delta: code-page zstring kept as source bytes".into(),
        (Some(a), Some(b)) if rec == b"INFO" && matches!(sub, b"DNAM" | b"GNAM") && a.len() == 4 && b.len() == 4 => "delta: tail INFO forward ref resolved".into(),
        (Some(_), None) if rec == b"CELL" && sub == b"LTMP" && zero(mine) => "delta: CELL null LTMP kept like the CK".into(),
        (Some(_), None) if matches!(rec, b"REFR" | b"ACHR") && sub == b"INAM" && zero(mine) => "delta: patrol null INAM kept".into(),
        (Some(_), None) if rec == b"ARMA" && matches!(sub, b"BSMB" | b"BSMS") => "delta: ARMA sculpt rows (every BSMB/BSMS)".into(),
        _ if rec == b"REGN" && sub == b"RDOT" => "delta: REGN RDOT kept (Fitted)".into(),
        (Some(_), None) if pair == "skyrimse-fo4" && rec == b"CELL" && sub == b"DATA" => "delta: Skyrim CELL DATA (1-byte u16)".into(),
        (Some(a), Some(b)) if matches!(rec, b"LVLN" | b"LVSP") && sub == b"LVLO" && a.len() != b.len() => "delta: Skyrim LVLO zero-fill".into(),
        (Some(a), Some(b)) if pair == "skyrimse-fo4" && rec == b"MGEF" && sub == b"DATA" && a.len() != b.len() => "delta: Skyrim MGEF DATA zero-filled in place".into(),
        (Some(a), Some(b)) if pair == "skyrimse-fo4" && rec == b"IDLE" && sub == b"CTDA" && a.len() != b.len() => "delta: Skyrim IDLE CTDA kept (source bytes + site)".into(),
        _ if pair == "skyrimse-fo4" && rec == b"NAVM" && sub == b"NVNM" => "tail: rebuild_projected_navi rewrites NVNM links (old code, after write-back)".into(),
        (Some(a), Some(b)) if sub == b"CTDA" && a.len() == b.len() && a.iter().zip(b).enumerate().all(|(i, (x, y))| x == y || (12..20).contains(&i)) => {
            "delta: CTDA parameter FormID mapped in pass A".into()
        }
        _ => format!("unexplained: {r}.{s} {}", match (mine, theirs) {
            (Some(a), Some(b)) if a.len() != b.len() => "length",
            (Some(a), Some(b)) if a.len() == 4 && b.len() == 4 => "4-byte value",
            (Some(_), Some(_)) => "bytes",
            (Some(_), None) => "only mine",
            _ => "only baseline",
        }),
    }
}

/// `Some(true)`: `a` is `b` plus one `OBTE`..`STOP` run (a listed delta: the catalog exists).
fn object_template_delta(a: &Written, b: &Written) -> Option<bool> {
    if a.sig != *b"NPC_" || b.subs.iter().any(|(s, _)| s == b"OBTE") {
        return None;
    }
    let start = a.subs.iter().position(|(s, _)| s == b"OBTE")?;
    let end = start + a.subs[start..].iter().position(|(s, _)| s == b"STOP")?;
    let rest: Vec<&([u8; 4], Vec<u8>)> = a.subs[..start].iter().chain(&a.subs[end + 1..]).collect();
    Some(rest.len() == b.subs.len() && rest.iter().zip(&b.subs).all(|(x, y)| *x == y))
}

fn subs_diff(pair: &str, a: &Written, b: &Written) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let occ = |w: &Written| -> BTreeMap<[u8; 4], Vec<Vec<u8>>> {
        let mut m: BTreeMap<[u8; 4], Vec<Vec<u8>>> = BTreeMap::new();
        for (s, d) in &w.subs {
            m.entry(*s).or_default().push(d.clone());
        }
        m
    };
    let (ma, mb) = (occ(a), occ(b));
    for sig in ma.keys().chain(mb.keys()).collect::<BTreeSet<_>>() {
        let (xa, xb) = (ma.get(sig).map_or(&[][..], Vec::as_slice), mb.get(sig).map_or(&[][..], Vec::as_slice));
        for k in 0..xa.len().max(xb.len()) {
            let (x, y) = (xa.get(k).map(Vec::as_slice), xb.get(k).map(Vec::as_slice));
            if x != y {
                found.push((label(pair, &a.sig, sig, x, y), format!("{}.{}", show(&a.sig), show(sig))));
            }
        }
    }
    let order = |w: &Written| w.subs.iter().map(|(s, _)| *s).collect::<Vec<_>>();
    if found.is_empty() && order(a) != order(b) {
        found.push(("unexplained: subrecord order".into(), show(&a.sig)));
    }
    found
}

/// Records that keep their relative order in both: longest increasing subsequence of `theirs` positions.
fn out_of_order(mine: &[u32], pos: &FxHashMap<u32, usize>) -> u64 {
    let seq: Vec<usize> = mine.iter().filter_map(|id| pos.get(id).copied()).collect();
    let mut tails: Vec<usize> = Vec::new();
    for x in &seq {
        let at = tails.partition_point(|t| t < x);
        if at == tails.len() {
            tails.push(*x);
        } else {
            tails[at] = *x;
        }
    }
    (seq.len() - tails.len()) as u64
}

fn records(report: &mut GateReport, pair: &str, mine: &[(u32, Written)], theirs: &[(u32, Written)], widened: &FxHashSet<[u8; 4]>) {
    let tmap: FxHashMap<u32, &Written> = theirs.iter().map(|(id, w)| (*id, w)).collect();
    let mmap: FxHashMap<u32, &Written> = mine.iter().map(|(id, w)| (*id, w)).collect();
    report.info.insert("records: mine".into(), mine.len() as u64);
    report.info.insert("records: baseline".into(), theirs.len() as u64);
    for (id, a) in mine {
        let src = format!("{:08X}", id);
        let found = match tmap.get(id) {
            None if widened.contains(&a.sig) => vec![(format!("delta: widened signature {} now written", show(&a.sig)), show(&a.sig))],
            None => vec![("unexplained: record only mine".into(), show(&a.sig))],
            Some(b) => {
                let mut f = Vec::new();
                if a.sig != b.sig {
                    f.push((format!("unexplained: signature {} vs {}", show(&a.sig), show(&b.sig)), show(&a.sig)));
                } else {
                    if (a.flags & !COMPRESSED) != (b.flags & !COMPRESSED) {
                        f.push(("unexplained: header flags".into(), show(&a.sig)));
                    }
                    if (a.flags & COMPRESSED) != (b.flags & COMPRESSED) {
                        let what = format!("records: compressed bit differs (storage) {} mine {}", show(&a.sig), u8::from(a.flags & COMPRESSED != 0));
                        *report.info.entry(what).or_insert(0) += 1;
                    }
                    if (a.form_version, a.version_control, a.version2) != (b.form_version, b.version_control, b.version2) {
                        f.push(("unexplained: header versions".into(), show(&a.sig)));
                    }
                    if a.group != b.group {
                        let nested = b.group.len() > a.group.len();
                        f.push((if nested { "tail: worldspace/cell group rebuild not ported (baseline nested it)".into() } else { "unexplained: group path".into() }, show(&a.sig)));
                    }
                    match object_template_delta(a, b) {
                        Some(true) => f.push(("delta: inherited object template materialized (NPC_ OBTE..STOP run)".into(), show(&a.sig))),
                        _ => f.extend(subs_diff(pair, a, b)),
                    }
                }
                f
            }
        };
        report.add(u64::from(*id), &src, found);
    }
    for (id, b) in theirs.iter().filter(|(id, _)| !mmap.contains_key(id)) {
        let cause = if b.sig == *b"NAVI" && *id == 0x0000_0FF1 {
            "tail: rebuild_projected_navi writes FO4's canonical NAVI 00000FF1 (old code, after write-back)"
        } else {
            "unexplained: record only baseline"
        };
        report.add(u64::from(*id), &format!("{id:08X}"), vec![(cause.into(), show(&b.sig))]);
    }
    let mut by_group: BTreeMap<String, (Vec<u32>, FxHashMap<u32, usize>)> = BTreeMap::new();
    // Only top groups have a signature label; the others are FormIDs or grid cells, which a lossy UTF-8
    // rendering would merge.
    let key = |g: &[GroupKey]| g.iter().map(|k| if k.kind == 0 { format!("{}:0", show(&k.label)) } else { format!("{:08X}:{}", u32::from_le_bytes(k.label), k.kind) }).collect::<Vec<_>>().join("/");
    for (i, (id, b)) in theirs.iter().enumerate() {
        by_group.entry(key(&b.group)).or_default().1.insert(*id, i);
    }
    for (id, a) in mine {
        if tmap.get(id).is_some_and(|b| b.group == a.group) {
            by_group.entry(key(&a.group)).or_default().0.push(*id);
        }
    }
    let mut samples = if std::env::var("TRANSLATE_EXPLAIN_ORDER").is_ok() { 3 } else { 0 };
    for (group, (m, pos)) in &by_group {
        let moved = out_of_order(m, pos);
        if moved > 0 && samples > 0 {
            samples -= 1;
            let mut theirs_order: Vec<u32> = m.clone();
            theirs_order.sort_by_key(|id| pos.get(id).copied());
            let hex = |v: &[u32]| v.iter().take(16).map(|id| format!("{id:08X}")).collect::<Vec<_>>().join(" ");
            println!("  order {group}: mine   {}\n  order {group}: baseline {}", hex(m), hex(&theirs_order));
        }
        if moved > 0 {
            let top = group.split('/').next().unwrap_or("");
            let depth = group.split('/').count();
            *report.info.entry(format!("records: out of order within groups {top} depth {depth}")).or_insert(0) += moved;
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Lists {
    warnings: Vec<String>,
    decisions: Vec<(String, String)>,
    /// The creature plan the baseline ran with; absent in older captures.
    creature_plan: Option<CreaturePlanRows>,
}

/// `[key, sig, owners]` and `[source, target, kind, [[race, family, project path]]]`.
#[derive(Default, Deserialize)]
#[serde(default)]
struct CreaturePlanRows {
    admissions: Vec<(String, String, Vec<String>)>,
    skyrim_reservations: Vec<(String, String, String, Vec<(String, String, String)>)>,
}

fn read_lists(cap: &Capture) -> Result<Lists, ConversionError> {
    let path = cap.dir.join("side_state.json.zst");
    let file = source_vfs::open(&path).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
    serde_json::from_reader(std::io::BufReader::new(zstd::stream::read::Decoder::new(file).map_err(ConversionError::external)?)).map_err(|e| ConversionError::external(e))
}

/// `TRANSLATE_SKYRIM_ADMISSIONS`: a run's `debug/creature_corpus/dependency_registry.json` admissions replace the
/// baseline's (another planner's plan). The reservations stay the baseline's.
fn registry_admissions(world: &World, path: &Path) -> Result<Vec<(String, String, Vec<String>)>, ConversionError> {
    #[derive(Deserialize)]
    struct Row {
        source_key: String,
        signature: String,
        owner_family_ids: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Registry {
        admissions: Vec<Row>,
    }
    let registry: Registry = serde_json::from_slice(&source_vfs::read(path).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?).map_err(ConversionError::external)?;
    // The registry spells plugins in lower case.
    let plugin = |p: &str| if p.eq_ignore_ascii_case(&world.source.name) { world.source.name.clone() } else { p.to_string() };
    Ok(registry
        .admissions
        .into_iter()
        .map(|r| {
            let (local, p) = r.source_key.split_once('@').unwrap_or((&r.source_key, ""));
            (format!("{}@{}", local.to_ascii_uppercase(), plugin(p)), r.signature, r.owner_family_ids)
        })
        .collect())
}

fn skyrim_plan(world: &mut World, rows: &CreaturePlanRows) -> Result<(conv_rules_skyrim::translate::creatures::Plan, FxHashMap<conv_translate::site::FormKey, conv_translate::site::FormKey>), ConversionError> {
    use conv_rules_skyrim::translate::creatures::{Admission, Owner, Plan, ReservationSource, ReservedKind};
    let mut key = |t: &str| world.names.parse(t).ok_or_else(|| ConversionError::InvalidData(format!("creature plan: bad FormKey {t}")));
    let admissions = rows
        .admissions
        .iter()
        .map(|(k, sig, owners)| Ok(Admission { key: key(k)?, sig: sig.as_bytes().try_into().map_err(|_| ConversionError::InvalidData(format!("creature plan: bad signature {sig}")))?, owner_family_ids: owners.clone() }))
        .collect::<Result<Vec<_>, ConversionError>>()?;
    let mut targets = FxHashMap::default();
    let mut reservations = Vec::new();
    for (source, target, kind, owners) in &rows.skyrim_reservations {
        targets.insert(key(source)?, key(target)?);
        let owners = owners
            .iter()
            .map(|(race, family, path)| Ok(Owner { source_race: key(race)?, motion_family_id: family.clone(), normalized_project_path: path.clone() }))
            .collect::<Result<Vec<_>, ConversionError>>()?;
        reservations.push(ReservationSource { source: key(source)?, kind: ReservedKind::parse(kind).ok_or_else(|| ConversionError::InvalidData(format!("creature plan: bad kind {kind}")))?, owners });
    }
    let expected_candidates = reservations.iter().filter(|r| r.kind == ReservedKind::Race).count();
    Ok((Plan { admissions, reservations, expected_candidates, ..Plan::default() }, targets))
}

fn kind(s: &str) -> String {
    s.split(':').next().unwrap_or("").to_string()
}

/// A run list against the side state's: counts per kind (order is checked only when the counts agree).
fn lists(report: &mut GateReport, what: &str, mine: &[String], theirs: &[String], dup: u64) {
    let count = |l: &[String]| -> BTreeMap<String, u64> {
        let mut m = BTreeMap::new();
        for s in l {
            *m.entry(kind(s)).or_insert(0) += 1;
        }
        m
    };
    let (a, b) = (count(mine), count(theirs));
    for k in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        let (x, y) = (a.get(k).copied().unwrap_or(0), b.get(k).copied().unwrap_or(0));
        let found = match (x != y, k.as_str()) {
            (false, _) => Vec::new(),
            (true, "rebuild_projected_navi" | "rebuild_worldspace_groups") if x == 0 => vec![(format!("tail: {what} of the old NAVI/worldspace rebuild (after write-back)"), k.clone())],
            (true, "unsupported_target_record") if x + dup == y => vec![(format!("source: {what} of the {dup} duplicate FormID copies"), k.clone())],
            (true, _) => vec![(format!("{what}: count of kind differs (mine {x}, baseline {y})"), k.clone())],
        };
        report.add(0, &format!("{what}:{k}"), found);
    }
    let (sa, sb): (BTreeSet<&String>, BTreeSet<&String>) = (mine.iter().collect(), theirs.iter().collect());
    report.info.insert(format!("{what}: entries only mine"), sa.difference(&sb).count() as u64);
    report.info.insert(format!("{what}: entries only baseline"), sb.difference(&sa).count() as u64);
    if std::env::var("TRANSLATE_EXPLAIN_LISTS").is_ok() {
        for s in sa.difference(&sb).take(20) {
            println!("{what} only mine: {s}");
        }
        for s in sb.difference(&sa).take(20) {
            println!("{what} only baseline: {s}");
        }
    }
}

fn stats(report: &mut GateReport, run: &RunReport, side: &Side, shadowed: &BTreeMap<String, u32>) {
    let theirs: BTreeMap<String, SideSig> = side.stats.by_signature.iter().cloned().collect();
    let conv = |v: &SigStats| SideSig { seen: v.seen, translated: v.translated, vanilla_remapped: v.vanilla_remapped, dropped: v.dropped, deferred: v.deferred, failed: v.failed };
    let mine: BTreeMap<String, SideSig> = run.by_sig.iter().map(|(s, v)| (show(s), conv(v))).collect();
    for sig in mine.keys().chain(theirs.keys()).collect::<BTreeSet<_>>() {
        let (a, b) = (mine.get(sig).copied().unwrap_or_default(), theirs.get(sig).copied().unwrap_or_default());
        let dup = shadowed.get(sig).copied().unwrap_or(0);
        let found = if a == b {
            Vec::new()
        } else if dup > 0 && a.seen + dup == b.seen {
            vec![(format!("source: {dup} duplicate FormID copies enumerated once (conv_core lists the last copy; old enumerated both)"), sig.clone())]
        } else {
            vec![(format!("stats: mine {a:?} baseline {b:?}"), sig.clone())]
        };
        report.add(0, sig, found);
    }
}

fn mapper(report: &mut GateReport, world: &mut World, ran: &crate::Ran, side: &Side) {
    let mut theirs: FxHashMap<conv_translate::site::FormKey, conv_translate::site::FormKey> = FxHashMap::default();
    for (s, t) in &side.mapper.source_to_target {
        if let (Some(s), Some(t)) = (world.names.parse(s), world.names.parse(t)) {
            theirs.insert(s, t);
        }
    }
    let mut kinds: BTreeMap<String, u64> = BTreeMap::new();
    let mut note = |what: &str| *kinds.entry(what.to_string()).or_insert(0) += 1;
    for (k, t) in &theirs {
        match world.mapper.get(k) {
            None => note("mapper: pair only baseline"),
            Some(m) if m != t => note("mapper: target differs"),
            _ => {}
        }
    }
    for k in world.mapper.keys().filter(|k| !theirs.contains_key(k)) {
        let _ = k;
        note("mapper: pair only mine");
    }
    let used: FxHashSet<u32> = side.mapper.used_object_ids.iter().copied().collect();
    if ran.state.used != used {
        kinds.insert("mapper: used ids (symmetric difference)".into(), ran.state.used.symmetric_difference(&used).count() as u64);
    }
    if ran.state.next_object_id != side.mapper.next_object_id {
        kinds.insert(format!("mapper: next_object_id mine {:06X} baseline {:06X}", ran.state.next_object_id, side.mapper.next_object_id), 1);
    }
    report.info.insert("mapper: pairs baseline".into(), theirs.len() as u64);
    report.info.insert("mapper: pairs mine".into(), world.mapper.len() as u64);
    for (what, n) in kinds {
        report.add(0, "mapper", vec![(what, format!("{n}"))]);
    }
    if std::env::var("TRANSLATE_EXPLAIN_MAPPER").is_ok() {
        let mut shown = 0;
        for (k, t) in &theirs {
            if world.mapper.get(k) != Some(t) && shown < 30 {
                println!("mapper {}: mine {:?} baseline {}", world.names.render(*k), world.mapper.get(k).map(|m| world.names.render(*m)), world.names.render(*t));
                shown += 1;
            }
        }
    }
}

/// `widened`: signatures the stage writes that the baseline did not (a listed delta).
pub fn whole_plugin_gate(inputs: &Inputs, threads: usize, widened: &FxHashSet<[u8; 4]>) -> Result<GateReport, ConversionError> {
    let cap = Capture::open(&inputs.root.join("baseline"))?;
    let pair = format!("{}-{}", cap.run.source_game, cap.run.target_game);
    let pool = pool(threads)?;
    pool.install(|| {
        let started = std::time::Instant::now();
        let mut world = world(inputs, &cap)?;
        let dumped = cap.strings()?;
        world.config.target_localized = dumped.target_localized;
        let (tables, expected) = initial_strings(&dumped);
        let mut emitter = Emitter::new(&cap.run.target_game, &cap.run.target_masters, dumped.target_localized.then_some(tables));
        let masters: Vec<&str> = cap.run.target_masters.iter().map(String::as_str).collect();
        let target = Plugin::from_records(&cap.run.output_plugin, &masters, &[]).map_err(ConversionError::external)?;
        let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(world.source.clone()));
        let mut l = read_lists(&cap)?;
        let creature_plan = match l.creature_plan.take().filter(|_| pair == "skyrimse-fo4" && std::env::var("TRANSLATE_NO_CREATURE_PLAN").is_err()) {
            Some(mut rows) => {
                if let Ok(path) = std::env::var("TRANSLATE_SKYRIM_ADMISSIONS") {
                    rows.admissions = registry_admissions(&world, Path::new(&path))?;
                }
                Some(skyrim_plan(&mut world, &rows)?)
            }
            None => None,
        };
        let opts = Options {
            exclude: inputs.exclude.clone(),
            preflight: preflight::rows(&mut world),
            reservations: Vec::new(),
            generated_floor: fo76_generated_floor(&world)?,
            relocation: Some(relocation_from_dump(&cap, &world)?),
            whole_plugin: true, // every capture is a whole-plugin run (run.json)
            use_base_game_assets: true,
            skyrim_creatures: creature_plan.as_ref().map(|(plan, _)| plan.clone()),
            legacy_creatures: None,
            skip_quest_dialogue: false,
            converted_masters: Vec::new(),
            base_overrides: Vec::new(),
        };
        let mut report = GateReport { name: format!("whole plugin {pair} ({threads} workers)"), ..GateReport::default() };
        report.info.insert("harness: preflight rows built from the masters".into(), opts.preflight.len() as u64);
        report.info.insert("harness: relocation members from the dump".into(), opts.relocation.as_ref().map_or(0, |r| r.members.len()) as u64);
        report.info.insert("harness: string tables start from the dump minus pass E's ids".into(), expected.len() as u64);
        let prepared = started.elapsed().as_secs_f64();
        let mut tap = |_: &str, _: &[conv_translate::driver::Cand], _: &[conv_translate::tail::Extra]| {};
        let ran = crate::run(&mut world, &opts, &mut out, &mut emitter, &mut tap)?;
        let translated = started.elapsed().as_secs_f64() - prepared;
        for line in &ran.log {
            println!("  {line}");
        }
        report.info.insert(format!("timing: setup {prepared:.0} s, stage {translated:.0} s"), 0);
        if let Some(strings) = &emitter.strings {
            compare_strings(strings, &dumped, &expected, &mut report);
        }
        let side = side(&cap)?;
        let mut shadowed: BTreeMap<String, u32> = BTreeMap::new();
        for (_, sig) in world.source.shadowed() {
            *shadowed.entry(show(sig)).or_insert(0) += 1;
        }
        stats(&mut report, &ran.report, &side, &shadowed);
        compare_full(&world, &ran.report.full_plugin, &side, &mut report, &|cause, _| {
            (pair == "fo76-fo4" && matches!(cause, "target_master_ref_owners: ref only mine" | "unresolved_source_ref_owners: ref only baseline"))
                .then(|| format!("delta: tail forward ref resolved (72 + 72 listed): {cause}"))
        });
        if let Some((plan, targets)) = &creature_plan {
            report.info.insert("harness: creature plan from the baseline side state (admissions)".into(), plan.admissions.len() as u64);
            let mine = conv_rules_skyrim::translate::creatures::run_of(&world).map(|r| r.reservations.clone()).unwrap_or_default();
            let differ = mine.iter().filter(|r| targets.get(&r.source) != Some(&r.target)).count() + targets.len().saturating_sub(mine.len());
            report.info.insert("skyrim creature reservations: mine".into(), mine.len() as u64);
            report.add(0, "skyrim creature reservations", if differ > 0 { vec![(format!("unexplained: reservation targets differ ({differ})"), "reservations".into())] } else { Vec::new() });
        }
        if pair == "fnv-fo4" {
            l.warnings = l.warnings.iter().map(|w| conv_rules_legacy::translate::gate_a::canon(w)).collect();
        }
        let dup = world.source.shadowed().len() as u64;
        lists(&mut report, "warnings", &ran.report.warnings, &l.warnings, dup);
        let mine_d: Vec<String> = ran.report.decisions.iter().map(|d| format!("{}: {}", d.kind, d.message)).collect();
        let mut theirs_d: Vec<String> = l.decisions.iter().map(|(k, m)| format!("{k}: {m}")).collect();
        if pair == "skyrimse-fo4" {
            // The baseline refused the widened VTYP (runtime-component plan) and IMAD (unverified DNAM shape).
            let refused = |d: &String| widened.iter().any(|s| d.starts_with(&format!("skyrim_runtime_component_unsupported: {} ", show(s))) || d.starts_with(&format!("required_field_lowering_blocked: sig {} ", show(s))));
            let mut by_kind: BTreeMap<String, u64> = BTreeMap::new();
            for d in theirs_d.iter().filter(|d| refused(d)) {
                *by_kind.entry(kind(d)).or_insert(0) += 1;
            }
            for (k, n) in by_kind {
                report.add(0, &format!("decisions:{k}"), vec![(format!("delta: widened signature no longer refused ({n} baseline decisions)"), k)]);
            }
            theirs_d.retain(|d| !refused(d));
        }
        lists(&mut report, "decisions", &mine_d, &theirs_d, dup);
        mapper(&mut report, &mut world, &ran, &side);
        let after = inputs.root.join("taps/0002-after-phase_translate_v2").join(&cap.run.output_plugin);
        let theirs = theirs(&after)?;
        let mine = mine(out);
        report.info.insert(format!("digest: output records {:016X}", digest(&mine)), mine.len() as u64);
        let mut pairs: Vec<String> = world.mapper.iter().map(|(s, t)| format!("{}>{}", world.names.render(*s), world.names.render(*t))).collect();
        pairs.sort_unstable();
        report.info.insert(format!("digest: mapper {:016X} next {:06X}", digest(&pairs), ran.state.next_object_id), pairs.len() as u64);
        records(&mut report, &pair, &mine, &theirs, widened);
        Ok(report)
    })
}

/// A stable hash (SipHash with fixed keys) of what a run wrote, in order: for the 1-vs-N determinism check.
fn digest<T: DigestItem>(items: &[T]) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for item in items {
        item.feed(&mut h);
    }
    h.finish()
}

trait DigestItem {
    fn feed(&self, h: &mut std::collections::hash_map::DefaultHasher);
}

impl DigestItem for String {
    fn feed(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        std::hash::Hash::hash(self, h);
    }
}

impl DigestItem for (u32, Written) {
    fn feed(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        use std::hash::Hash;
        let (id, w) = self;
        (id, w.sig, w.flags, w.form_version, w.version_control, w.version2, &w.subs, &w.group).hash(h);
    }
}
