//! Gates against the baseline dumps (main loop and the FO76 tail), over a set of lanes. `pre`: the decoded
//! source record runs through the lanes' `pre` hooks and is written in the source schema's dump form; it must
//! equal the baseline's `pre` row. `post`: the `pass_a` row, rebuilt into a `TRec` plus kinds, runs through
//! the lanes' `post` hooks and is written in the target dump form; it must equal the `post` row. The lanes
//! not gated also write these rows.

use conv_core::error::ConversionError;
use rayon::prelude::*;

use conv_translate::default::{Decoder, Kind};
use conv_translate::driver::Cand;
use conv_translate::baseline::driver_gate::{compare, explain, explain_rows, pool, Follow};
use conv_translate::baseline::gate::{show, source_raw_id, GateReport};
use conv_translate::baseline::kernel_gate::{kernel_input, line_index, render_with};
use conv_translate::baseline::load::{parse_row, Capture, DumpSite, StepRow};
use conv_translate::rec::TRec;
use conv_translate::slots::SchemaFlags;
use conv_translate::world::World;

use super::lane_c::{lane_c_post, lane_c_pre};
use super::{lane_a_post, lane_a_pre, lane_b_post, lane_b_pre, Lane, Named, POST_ORDER, PRE_ORDER};

const CHUNK: usize = 4096;
const LANE_C_GLOBAL_DROPS: &[&str] = &["VCTX", "FVER", "FL76", "FLWR", "MIID", "MAGF", "CODV", "OPDS"];
/// Whether a hook of a lane outside `lanes` can drop `sub` (after the gated lanes wrote it): lane B any
/// subrecord it writes; lane C the global drops, TERM/RACE conditions (`pre`) and PACK `CITC` (`post`, its
/// procedure tree).
fn later_drop(lanes: &[Lane], gate: Gate, source: &[u8; 4], rec: &[u8; 4], sub: &str) -> bool {
    let sig: [u8; 4] = sub.as_bytes().try_into().unwrap_or(*b"    ");
    let lane_b = !lanes.contains(&Lane::B) && lane_owns(Lane::B, gate, source, rec, &sig);
    let lane_c = !lanes.contains(&Lane::C)
        && match gate {
        Gate::Pre => LANE_C_GLOBAL_DROPS.contains(&sub) || (matches!(rec, b"TERM" | b"RACE") && matches!(sub, "CTDA" | "CIS1" | "CIS2")),
            Gate::Post => rec == b"PACK" && sub == "CITC",
        };
    lane_b || lane_c
}

const LANE_A_WARNINGS: &[&str] = &["placed_default_ref:", "qust_start_game_disabled:"];
const LANE_C_WARNINGS: &[&str] = &["emote IDLE source route changed; no FO4 playback rewrite", "nuclear boss SNDR source paths changed; XWM repair skipped"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gate {
    Pre,
    Post,
}

struct Ctx<'w> {
    world: &'w World,
    lanes: &'w [Lane],
    decoder: Decoder,
    steps: Named,
    sflags: SchemaFlags,
    tflags: SchemaFlags,
}

fn own_warnings(lanes: &[Lane], warnings: impl IntoIterator<Item = String>) -> Vec<String> {
    let a: &[&str] = if lanes.contains(&Lane::A) { LANE_A_WARNINGS } else { &[] };
    let c: &[&str] = if lanes.contains(&Lane::C) { LANE_C_WARNINGS } else { &[] };
    warnings.into_iter().filter(|w| a.iter().chain(c).any(|k| w.starts_with(k))).collect()
}

/// Records whose every subrecord a lane can write.
fn owns_record(lane: Lane, gate: Gate, source: &[u8; 4], rec: &[u8; 4]) -> bool {
    match lane {
        Lane::A => matches!(rec, b"QUST" | b"INFO" | b"SCEN"),
        Lane::B => gate == Gate::Pre && (matches!(rec, b"LVLI" | b"LVLN" | b"LVSP") || source == b"UTIL"),
        Lane::C => match gate {
            Gate::Pre => matches!(source, b"NPC_" | b"SCOL" | b"WATR"),
            Gate::Post => matches!(rec, b"ANIO" | b"ACTI" | b"NPC_" | b"REGN" | b"PACK" | b"FURN" | b"TERM" | b"MOVT" | b"IDLM" | b"LIGH" | b"WTHR" | b"FACT" | b"SNDR"),
        },
    }
}

/// Subrecords a lane's hooks can write.
fn lane_owns(lane: Lane, gate: Gate, source: &[u8; 4], rec: &[u8; 4], sub: &[u8; 4]) -> bool {
    if owns_record(lane, gate, source, rec) {
        return true;
    }
    match (lane, gate) {
        (Lane::A, _) => matches!(sub, b"CTDA" | b"CITC" | b"CIS1" | b"CIS2") || (gate == Gate::Pre && sub == b"VMAD"),
        (Lane::B, Gate::Pre) => match rec {
            b"PROJ" => sub == b"DNAM",
            b"MGEF" => sub == b"DATA",
            b"ALCH" => matches!(sub, b"EFID" | b"EFIT" | b"CTDA" | b"CIS1" | b"CIS2" | b"MAGF" | b"DURG" | b"MAGG" | b"CODV"),
            b"OMOD" => matches!(sub, b"MNAM" | b"MODL" | b"MODB" | b"MODT" | b"MODS" | b"MODF" | b"MODD" | b"XFLG" | b"ENLT" | b"ENLS" | b"AUUV" | b"INDX"),
            b"INNR" => matches!(sub, b"INRF" | b"UNAM"),
            _ => false,
        },
        (Lane::B, Gate::Post) => match rec {
            b"OMOD" => matches!(sub, b"MNAM" | b"DATA"),
            b"ARMO" => matches!(sub, b"KWDA" | b"KSIZ" | b"APPR" | b"OBTS"),
            b"WEAP" | b"NPC_" => sub == b"OBTS",
            b"COBJ" => matches!(sub, b"BNAM" | b"FNAM"),
            b"MGEF" => sub == b"DATA",
            b"PERK" => matches!(sub, b"PRKE" | b"DATA"),
            b"RACE" => sub == b"APPR",
            b"FLOR" => sub == b"PFPC",
            _ => false,
        },
        // Pre: the global drops, then by record. Post: the records it owns whole, plus the strings its
        // font-alias and model-path rewrites reach elsewhere (only fully checked with every lane gated).
        (Lane::C, Gate::Pre) => {
            LANE_C_GLOBAL_DROPS.iter().any(|d| d.as_bytes() == sub)
                || match rec {
                    b"KYWD" => sub == b"EDID",
                    b"MISC" => sub == b"MODL",
                    b"BPTD" => sub == b"NAM1",
                    b"ARMO" | b"ARMA" => sub == b"BOD2",
                    b"FURN" => matches!(sub, b"VMAD" | b"FNMU" | b"ZNAM" | b"SNAM" | b"CNTO"),
                    b"RACE" => matches!(sub, b"TINL" | b"TTGP" | b"TETI" | b"TTEF" | b"TTET" | b"TTEB" | b"TTEC" | b"TTED" | b"TTGE"),
                    b"WRLD" => matches!(sub, b"RNAM" | b"MHDT" | b"OFST" | b"CLSZ"),
                    b"CONT" => sub == b"CNTO" || matches!(sub, b"DEST" | b"DAMC" | b"DSTD" | b"DSTA" | b"DMDL" | b"DMDT" | b"DMDC" | b"DMDS" | b"DSTF" | b"HGLB" | b"ENLT" | b"ENLS" | b"AUUV"),
                    b"REFR" => sub == b"TNAM",
                    b"CELL" => matches!(sub, b"XCLL" | b"XCRI"),
                    b"MSTT" => sub == b"DSTD",
                    b"NOTE" => sub == b"SNAM",
                    b"TXST" => sub == b"DODT",
                    b"IDLE" => matches!(sub, b"ENAM" | b"GNAM"),
                    b"WTHR" => matches!(sub, b"HNAM" | b"WGDR"),
                    _ => false,
                }
        }
        (Lane::C, Gate::Post) => matches!(sub, b"FULL" | b"DESC" | b"MODL" | b"MOD2" | b"MOD3" | b"MOD4" | b"MOD5" | b"TNAM" | b"RNAM" | b"ITXT" | b"BTXT" | b"NNAM"),
    }
}

fn minus(a: &[(String, Vec<u8>)], b: &[(String, Vec<u8>)]) -> Vec<(String, Vec<u8>)> {
    let mut left = b.to_vec();
    a.iter()
        .filter(|x| match left.iter().position(|y| y == *x) {
            Some(p) => {
                left.remove(p);
                false
            }
            None => true,
        })
        .cloned()
        .collect()
}

fn spliced_object_template(input: &TRec, subs: &[conv_core::plugin::Sub], sites: &[DumpSite], row: &StepRow) -> bool {
    if input.sig != *b"NPC_" || input.subs.iter().any(|s| s.sig == *b"OBTE") {
        return false;
    }
    let Some(start) = subs.iter().position(|s| s.sig == *b"OBTE") else { return false };
    let Some(stop) = subs[start..].iter().position(|s| s.sig == *b"STOP").map(|o| start + o) else { return false };
    let n = stop + 1 - start;
    if subs.get(stop + 1).map(|s| s.sig) != Some(*b"CNAM") || subs.len() != row.subs.len() + n {
        return false;
    }
    let same_sub = |j: usize, k: usize| {
        let at = |list: &[DumpSite], i: usize| -> Vec<(char, u32, String)> { let mut v: Vec<_> = list.iter().filter(|s| s.sub as usize == i && !(s.kind == 'f' && s.value.is_empty())).map(|s| (s.kind, s.off, s.value.clone())).collect(); v.sort(); v };
        subs[j] == row.subs[k] && at(sites, j) == at(&row.sites, k)
    };
    (0..start).all(|j| same_sub(j, j)) && (stop + 1..subs.len()).all(|j| same_sub(j, j - n))
}

fn start_scene_alias_condition(sub: &(String, Vec<u8>)) -> bool {
    sub.0 == "CTDA" && sub.1.len() == 32 && u16::from_le_bytes([sub.1[8], sub.1[9]]) == 566 && sub.1[20..24] == [0; 4]
}

fn same(a: &TRec, ak: &[Kind], b: &TRec, bk: &[Kind]) -> bool {
    a.subs == b.subs && ak == bk && a.sites == b.sites
}

fn check(cx: &Ctx<'_>, gate: Gate, row: &StepRow, out: Option<&StepRow>) -> Vec<(String, String)> {
    let world = cx.world;
    let owns = |source: &[u8; 4], rec: &[u8; 4], sub: &[u8; 4]| cx.lanes.iter().any(|&l| lane_owns(l, gate, source, rec, sub));
    let owns_rec = |source: &[u8; 4], rec: &[u8; 4]| cx.lanes.iter().any(|&l| owns_record(l, gate, source, rec));
    let rec_name = row.sig.trim_end().to_string();
    let raw = source_raw_id(world, &row.src);
    let Some(rec) = raw.and_then(|raw| world.source.read(raw)) else {
        return vec![("lookup: source record".into(), rec_name)];
    };
    // SeventySix.esm holds 36 FormIDs twice (an ATXO, then a byte-identical DFOB): `read` returns the
    // later copy, the baseline enumerated both.
    if show(&rec.sig) != rec_name && raw.is_some_and(|raw| world.source.shadowed().iter().any(|(id, sig)| *id == raw && show(sig) == rec_name)) {
        return vec![(format!("source: duplicate FormID, the index reads the later {} copy (not compared)", show(&rec.sig)), rec_name)];
    }
    let d = cx.decoder.decode(world, &rec);
    let mut names = world.names.clone();
    let (trec, kinds, out, defs, flags) = match gate {
        Gate::Pre => (d.trec.clone(), d.kinds.clone(), row, &world.source_defs, &cx.sflags),
        Gate::Post => {
            let Some(out) = out else { return vec![("no baseline post row".into(), rec_name)] };
            let mut origins = Vec::new();
            let (mut trec, kinds) = kernel_input(world, &mut names, &cx.tflags, &d, row, &mut origins);
            trec.flags = row.flags;
            if let Some(fk) = row.fk.as_deref().and_then(|t| names.parse(t)) {
                trec.key = fk;
            }
            (trec, kinds, out, &world.target_defs, &cx.tflags)
        }
    };
    let mut c = Cand::new(d.trec.key, trec.clone(), kinds.clone());
    c.source_sig = rec.sig;
    c.seen = true;
    for (name, step) in &cx.steps {
        let before = explain(row.i).then(|| (c.rec.subs.clone(), c.kinds.clone(), c.rec.sites.clone()));
        let outcome = step(world, &mut c);
        c.apply(outcome);
        if let Some(b) = before
            && b != (c.rec.subs.clone(), c.kinds.clone(), c.rec.sites.clone())
        {
            println!("i{} changed by {name}", row.i);
        }
    }
    let touched = !same(&trec, &kinds, &c.rec, &c.kinds);
    let (subs, sites) = conv_translate::emit::encode_with(defs, &world.source_defs, flags, &rec.sig, &c.rec, &c.kinds, true);
    let sites: Vec<DumpSite> = sites.iter().map(|s| render_with(&names, s)).collect();
    if explain(row.i) {
        explain_rows(row.i, (&subs, &sites), out, &format!("touched {touched} rwarn mine {:?} baseline {:?}", c.rec.warnings.iter().map(ToString::to_string).collect::<Vec<_>>(), out.rwarn));
    }
    let unchanged = |j: usize| (0..trec.subs.len()).any(|k| trec.subs[k] == c.rec.subs[j] && kinds[k] == c.kinds[j]);
    let owned = |list: &[conv_core::plugin::Sub]| -> Vec<(String, Vec<u8>)> {
        let mut v: Vec<(String, Vec<u8>)> = list.iter().filter(|s| owns(&rec.sig, &c.rec.sig, &s.sig)).map(|s| (show(&s.sig), s.data.clone())).collect();
        v.sort();
        v
    };
    let mut found = Vec::new();
    for (cause, name) in compare("", &names, (&c.rec, subs.clone(), sites.clone()), out, &|_| false) {
        let sig = name.rsplit('.').next().unwrap_or("");
        let label = if cause == "subrecord sequence" && cx.lanes.contains(&Lane::C) && spliced_object_template(&trec, &subs, &sites, out) {
            Some("delta: inherited NPC object template spliced (the old translate_all_v2 never installed the catalog)".into())
        } else if cause == "subrecord sequence" {
            // Another lane reshaped the record: the gated lanes' subrecords must still match as a
            // multiset, or the row's must all be ours (a later hook dropped the rest; not for records the
            // gated lanes own whole).
            let (mine, theirs) = (owned(&subs), owned(&out.subs));
            let (extra, missing) = (minus(&theirs, &mine), minus(&mine, &theirs));
            let state = if touched { "touched" } else { "untouched" };
            if extra.is_empty() && missing.is_empty() {
                Some(format!("other lanes: subrecord sequence ({state}, gated lanes' subrecords equal)"))
            } else if extra.is_empty() && !owns_rec(&rec.sig, &c.rec.sig) && missing.iter().all(|m| later_drop(cx.lanes, gate, &rec.sig, &c.rec.sig, &m.0)) {
                Some(format!("other lanes: subrecord sequence ({state}, {} {} dropped by a later hook of another lane)", rec_name, missing.iter().map(|m| m.0.as_str()).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>().join("/")))
            } else if !cx.lanes.contains(&Lane::C) && extra.iter().chain(&missing).all(|x| x.0 == "VMAD") && trec.subs.iter().any(|s| s.sig == *b"FNMU") {
                Some(format!("other lanes: subrecord sequence ({state}, {rec_name} VMAD written by lane C's lower_music_instrument_to_vmad)"))
            } else if !cx.lanes.contains(&Lane::C) && gate == Gate::Pre && extra.is_empty() && missing.iter().all(|m| LANE_C_GLOBAL_DROPS.contains(&m.0.as_str())) {
                Some(format!("other lanes: subrecord sequence ({state}, {rec_name} {} dropped by lane C's drop_global_fields)", missing.iter().map(|m| m.0.as_str()).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>().join("/")))
            } else if missing.is_empty() && extra.iter().all(start_scene_alias_condition) {
                Some("tail rule: start-scene actor alias condition the tail adds before pre_translate".into())
            } else {
                None
            }
        } else if !touched {
            let sub: [u8; 4] = sig.as_bytes().try_into().unwrap_or(*b"    ");
            (!owns(&rec.sig, &c.rec.sig, &sub)).then(|| format!("other lanes: {cause} (gated lanes left it)"))
        } else {
            let same_shape = c.rec.subs.len() == out.subs.len();
            let all_left = (0..c.rec.subs.len()).filter(|&j| show(&c.rec.subs[j].sig) == sig).all(unchanged);
            let sub: [u8; 4] = sig.as_bytes().try_into().unwrap_or(*b"    ");
            (same_shape && all_left && !owns(&rec.sig, &c.rec.sig, &sub) && (cause == "bytes" || cause.starts_with("site"))).then(|| format!("other lanes: {cause} (gated lanes left it)"))
        };
        found.push((label.unwrap_or(cause), name));
    }
    let mine = own_warnings(cx.lanes, c.rec.warnings.iter().map(ToString::to_string));
    let theirs = own_warnings(cx.lanes, out.rwarn.iter().cloned());
    let before = own_warnings(cx.lanes, match gate {
        Gate::Pre => d.trec.warnings.iter().map(ToString::to_string).collect::<Vec<_>>(),
        Gate::Post => row.rwarn.clone(),
    });
    let mut mine_all = before;
    for w in mine {
        if !mine_all.contains(&w) {
            mine_all.push(w);
        }
    }
    if mine_all != theirs {
        found.push(("record warnings (gated lanes' kinds)".into(), rec_name.clone()));
    }
    if touched {
        found.push(("checked: touched by the gated lanes".into(), rec_name));
    }
    found
}

pub fn lanes_gate(cap: &Capture, world: &World, lanes: &[Lane], drop: &[String], gate: Gate, threads: usize, tail: bool) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let order = match gate {
        Gate::Pre => PRE_ORDER,
        Gate::Post => POST_ORDER,
    };
    let mut steps: Named = Vec::new();
    for lane in lanes {
        steps.extend(match (lane, gate) {
            (Lane::A, Gate::Pre) => lane_a_pre(world),
            (Lane::A, Gate::Post) => lane_a_post(world),
            (Lane::B, Gate::Pre) => lane_b_pre(world),
            (Lane::B, Gate::Post) => lane_b_post(world),
            (Lane::C, Gate::Pre) => lane_c_pre(world),
            (Lane::C, Gate::Post) => lane_c_post(world),
        });
    }
    steps.retain(|(name, _)| !drop.iter().any(|d| d == name));
    steps.sort_by_key(|(name, _)| order.iter().position(|(n, _)| n == name));
    let cx = Ctx { world, lanes, decoder: Decoder::new(world), steps, sflags: SchemaFlags::of(&world.source_defs), tflags: SchemaFlags::of(&world.target_defs) };
    let (input, output) = match gate {
        Gate::Pre => ("pre", None),
        Gate::Post => ("pass_a", Some("post")),
    };
    let label: String = lanes.iter().map(|l| format!("{l:?}").to_lowercase()).collect();
    let dropped = if drop.is_empty() { String::new() } else { format!(" without {}", drop.join(",")) };
    let mut report = GateReport { name: format!("7{label}{dropped} {}{} {}->{} ({threads} workers)", if gate == Gate::Pre { "pre" } else { "post" }, if tail { " tail" } else { "" }, cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let mut rows = cap.lines(input, tail)?;
    let mut outs = Follow::new(output.map(|o| cap.lines(o, tail)).transpose()?, line_index);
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
                    Ok((row.i, row.src.clone(), check(&cx, gate, &row, out.as_ref())))
                })
                .collect()
        });
        for r in results {
            let (i, src, found) = r?;
            let (info, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|(c, _)| c.starts_with("other lanes:") || c.starts_with("source:") || c.starts_with("tail rule:") || c.starts_with("checked:") || c.starts_with("delta:"));
            for (what, _) in info {
                *report.info.entry(what).or_default() += 1;
            }
            report.add(i, &src, found);
        }
    }
    Ok(report)
}
