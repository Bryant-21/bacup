//! Lane gates against the recorded FNV/FO3 dump (the merged `FalloutNV.esm`, source game `fnv`, so `FnvFo4Hook` ran on every
//! record). `pre`: the decoded source record through the lanes' `pre` steps, dumped in the source schema. `map`: the same
//! `pre` steps, then the pair map, dumped in the target schema; it checks the values a hook wrote at the target layout that
//! the `pre` row cannot carry. `post`: the `pass_a` row rebuilt, through the lanes' `post` steps. Records the gated lanes do
//! not own are information, not mismatches, when a lane outside the run writes them. A run can leave named hooks out (the
//! mutation check: their records must then mismatch).

use conv_core::error::ConversionError;
use rayon::prelude::*;

use conv_translate::default::Decoder;
use conv_translate::driver::{excluded_bases, placed_with_excluded_base, Cand, Disposition};
use conv_translate::site::FormKey;
use rustc_hash::FxHashSet;
use conv_translate::maps::PairMap;
use conv_translate::baseline::driver_gate::{compare, explain, explain_rows, pool, Follow};
use conv_translate::baseline::gate::{show, source_raw_id, GateReport};
use conv_translate::baseline::kernel_gate::{kernel_input, line_index, render_with};
use conv_core::plugin::Sub;
use conv_translate::baseline::load::{parse_row, Capture, DumpSite, StepRow};
use conv_translate::slots::SchemaFlags;
use conv_translate::world::World;

use super::{post_steps, pre_steps, Family, Lane, Named};

const CHUNK: usize = 4096;

const RT_SUBS: &[&str] = &["LVLN.LVLO", "IMAD.DNAM", "AMMO.DNAM", "LGTM.DALC"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gate {
    Pre,
    Map,
    Post,
}

struct Ctx<'w> {
    world: &'w World,
    lanes: &'w [Lane],
    decoder: Decoder,
    steps: Named,
    map: Option<PairMap>,
    excluded: FxHashSet<FormKey>,
    sflags: SchemaFlags,
    tflags: SchemaFlags,
}

/// The lane whose hooks own every subrecord of a source record in `pre` (lane B: PACK).
fn owner(source: &[u8; 4]) -> Lane {
    match source {
        b"PACK" => Lane::B,
        _ => Lane::A,
    }
}

fn check(cx: &Ctx<'_>, gate: Gate, row: &StepRow, out: Option<&StepRow>, enc: Option<&StepRow>) -> Vec<(String, String)> {
    let world = cx.world;
    let rec_name = row.sig.trim_end().to_string();
    let raw = source_raw_id(world, &row.src);
    let Some(rec) = raw.and_then(|raw| world.source.read(raw)) else {
        return vec![("lookup: source record".into(), rec_name)];
    };
    let owner = owner(&rec.sig);
    if !cx.lanes.contains(&owner) {
        return vec![(format!("other lanes: {} record (lane {owner:?})", show(&rec.sig)), rec_name)];
    }
    let d = cx.decoder.decode(world, &rec);
    if gate == Gate::Map && placed_with_excluded_base(&d.trec, &cx.excluded) {
        return if out.is_some() { vec![("map: excluded base, the baseline kept it".into(), rec_name)] } else { Vec::new() };
    }
    let mut names = world.names.clone();
    let (trec, kinds) = match gate {
        Gate::Pre | Gate::Map => (d.trec.clone(), d.kinds.clone()),
        Gate::Post => {
            let mut origins = Vec::new();
            let (mut trec, kinds) = kernel_input(world, &mut names, &cx.tflags, &d, row, &mut origins);
            trec.flags = row.flags;
            if let Some(fk) = row.fk.as_deref().and_then(|t| names.parse(t)) {
                trec.key = fk;
            }
            (trec, kinds)
        }
    };
    let mut c = Cand::new(d.trec.key, trec.clone(), kinds.clone());
    c.source_sig = rec.sig;
    c.seen = true;
    let warnings_before = c.rec.warnings.len();
    for (name, step) in &cx.steps {
        let before = explain(row.i).then(|| (c.rec.subs.clone(), c.kinds.clone(), c.rec.sites.clone()));
        let outcome = step(world, &mut c);
        let live = c.apply(outcome);
        if let Some(b) = before
            && b != (c.rec.subs.clone(), c.kinds.clone(), c.rec.sites.clone())
        {
            println!("i{} changed by {name}", row.i);
        }
        // The driver stops a record's hooks at its first drop, deferral or failure.
        if !live {
            break;
        }
    }
    let touched = c.rec.subs != trec.subs || c.kinds != kinds || c.rec.sites != trec.sites || c.rec.sig != trec.sig || c.rec.warnings.len() != warnings_before;
    if gate == Gate::Map {
        let map = cx.map.as_ref().expect("map gate has the pair map");
        let outcome = map.apply(world, &mut c);
        if c.apply(outcome) && world.target_defs.rec(&c.rec.sig).is_none() {
            c.disposition = Disposition::Dropped;
        }
        match (c.live(), out) {
            (true, Some(_)) => {}
            (false, None) => return Vec::new(),
            (true, None) => return vec![("map: kept, the baseline has no map row".into(), rec_name)],
            (false, Some(_)) => return vec![(format!("map: {:?}, the baseline kept it", c.disposition), rec_name)],
        }
    }
    let out = match gate {
        Gate::Pre => row,
        _ => match out {
            Some(o) => o,
            None => return vec![("no baseline output row".into(), rec_name)],
        },
    };
    let (defs, flags) = match gate {
        Gate::Pre => (&world.source_defs, &cx.sflags),
        _ => (&world.target_defs, &cx.tflags),
    };
    let (subs, sites) = conv_translate::emit::encode_with(defs, &world.source_defs, flags, &rec.sig, &c.rec, &c.kinds, true);
    let sites: Vec<DumpSite> = sites.iter().map(|s| render_with(&names, s)).collect();
    if explain(row.i) {
        explain_rows(row.i, (&subs, &sites), out, &format!("touched {touched} rwarn mine {:?} baseline {:?}", c.rec.warnings.iter().map(ToString::to_string).collect::<Vec<_>>(), out.rwarn));
    }
    // A value a hook wrote at the target layout is re-rendered field by field in the source schema, so only the map gate
    // (target schema) can check it.
    let relaid: Vec<String> = match gate {
        Gate::Pre => subs.iter().zip(&out.subs).filter(|(a, b)| a.sig == b.sig && a.data.len() != b.data.len()).map(|(a, _)| format!("{rec_name}.{}", show(&a.sig))).collect(),
        _ => Vec::new(),
    };
    // *rt*: the row holds a Struct value in its dump form; the baseline's final `encode` row (normalised order: the n-th
    // subrecord of each signature) holds what the pipeline wrote for it.
    let rt: Vec<String> = match (gate, enc) {
        (Gate::Map | Gate::Post, Some(enc)) => {
            let nth = |v: &[Sub], j: usize| v[..j].iter().filter(|s| s.sig == v[j].sig).count();
            let find = |sig: [u8; 4], n: usize| enc.subs.iter().enumerate().filter(|(_, s)| s.sig == sig).nth(n).map(|(k, _)| k);
            let at = |v: &[DumpSite], j: usize| v.iter().filter(|s| s.sub as usize == j && !(s.kind == 'f' && s.value.is_empty())).map(|s| (s.kind, s.off)).collect::<Vec<_>>();
            // FormRef bytes: a placeholder here, the remapped id in `encode`; the sites carry them.
            let masked = |data: &[u8], refs: &[(char, u32)]| {
                let mut d = data.to_vec();
                for &(_, off) in refs.iter().filter(|(k, _)| *k == 'f') {
                    if let Some(b) = d.get_mut(off as usize..off as usize + 4) {
                        b.fill(0);
                    }
                }
                d
            };
            let equal = |j: usize| {
                find(subs[j].sig, nth(&subs, j)).is_some_and(|k| {
                    let refs = at(&sites, j);
                    refs == at(&enc.sites, k) && masked(&subs[j].data, &refs) == masked(&enc.subs[k].data, &refs)
                })
            };
            let mut sigs: Vec<[u8; 4]> = subs.iter().map(|s| s.sig).collect();
            sigs.dedup();
            sigs.into_iter().filter(|sig| (0..subs.len()).filter(|&j| subs[j].sig == *sig).all(equal)).map(|sig| format!("{rec_name}.{}", show(&sig))).collect()
        }
        // The record left the run in pass A: no `encode` row.
        (Gate::Map, None) => subs.iter().map(|s| format!("{rec_name}.{}", show(&s.sig))).filter(|n| RT_SUBS.contains(&n.as_str())).collect(),
        _ => Vec::new(),
    };
    let mut found = compare("", &names, (&c.rec, subs, sites), out, &|_| false);
    for f in &mut found {
        if f.0 == "bytes" && relaid.contains(&f.1) {
            f.0 = "map checks: target-layout value in the source-schema pre dump".into();
        }
        if matches!(f.0.as_str(), "bytes" | "site positions") && rt.contains(&f.1) {
            f.0 = match enc {
                Some(_) => format!("rt: {} equal to the baseline's encode row", f.0),
                None => format!("rt: {} of a record pass A dropped (no encode row)", f.0),
            };
        }
    }
    let mine: Vec<String> = c.rec.warnings.iter().map(ToString::to_string).collect();
    let theirs = match gate {
        Gate::Post => out.rwarn.iter().filter(|w| !row.rwarn.contains(w)).cloned().collect::<Vec<_>>(),
        _ => out.rwarn.clone(),
    };
    let mine_new: Vec<String> = match gate {
        Gate::Post => mine.iter().filter(|w| !row.rwarn.contains(w)).cloned().collect(),
        _ => mine,
    };
    if mine_new != theirs {
        found.push(("record warnings".into(), rec_name.clone()));
    }
    if touched {
        found.push(("checked: touched by the gated lanes".into(), rec_name));
    }
    found
}

pub fn lanes_gate(cap: &Capture, world: &World, lanes: &[Lane], drop: &[String], gate: Gate, threads: usize) -> Result<GateReport, ConversionError> {
    let pool = pool(threads)?;
    let family = Family::of(world).ok_or(ConversionError::InvalidData("not a legacy source".into()))?;
    let steps = match gate {
        Gate::Pre | Gate::Map => super::gate_c::admit_steps(world, family, lanes, drop).into_iter().chain(pre_steps(world, family, lanes, drop)).collect(),
        Gate::Post => post_steps(world, family, lanes, drop),
    };
    let map = (gate == Gate::Map)
        .then(|| {
            let mut map = PairMap::for_pair(&world.config.source_game, &world.config.target_game)?;
            map.skip.extend([*b"CREA", *b"ACRE"]);
            Ok::<_, ConversionError>(map)
        })
        .transpose()?;
    let excluded = map.as_ref().map_or_else(FxHashSet::default, |m| {
        let enumeration: Vec<([u8; 4], u32)> = m.skip.iter().flat_map(|sig| world.source.form_ids(sig).iter().map(move |&id| (*sig, id))).collect();
        excluded_bases(world, &enumeration, |_, _| true)
    });
    let cx = Ctx { world, lanes, decoder: Decoder::new(world), steps, map, excluded, sflags: SchemaFlags::of(&world.source_defs), tflags: SchemaFlags::of(&world.target_defs) };
    let (input, output) = match gate {
        Gate::Pre => ("pre", None),
        Gate::Map => ("decode", Some("map")),
        Gate::Post => ("pass_a", Some("post")),
    };
    let label: String = lanes.iter().map(|l| format!("{l:?}").to_lowercase()).collect();
    let dropped = if drop.is_empty() { String::new() } else { format!(" without {}", drop.join(",")) };
    let mut report = GateReport { name: format!("8{label}{dropped} {gate:?} {}->{} ({threads} workers)", cap.run.source_game, cap.run.target_game), ..GateReport::default() };
    let mut rows = cap.lines(input, false)?;
    let mut outs = Follow::new(output.map(|o| cap.lines(o, false)).transpose()?, line_index);
    let mut encs = Follow::new(output.map(|_| cap.lines("encode", false)).transpose()?, line_index);
    loop {
        let chunk = rows.chunk(CHUNK)?;
        let Some(last) = chunk.last() else { break };
        let out_rows = outs.upto(line_index(last)?)?;
        let enc_rows = encs.upto(line_index(last)?)?;
        let results: Vec<Result<(u64, String, Vec<(String, String)>), ConversionError>> = pool.install(|| {
            chunk
                .par_iter()
                .map(|line| {
                    let row: StepRow = parse_row(line)?;
                    let out: Option<StepRow> = out_rows.get(&row.i).map(|l| parse_row(l)).transpose()?;
                    let enc: Option<StepRow> = enc_rows.get(&row.i).map(|l| parse_row(l)).transpose()?;
                    Ok((row.i, row.src.clone(), check(&cx, gate, &row, out.as_ref(), enc.as_ref())))
                })
                .collect()
        });
        for r in results {
            let (i, src, found) = r?;
            let (info, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|(c, _)| c.starts_with("other lanes:") || c.starts_with("checked:") || c.starts_with("map checks:") || c.starts_with("rt:"));
            for (what, _) in info {
                *report.info.entry(what).or_default() += 1;
            }
            report.add(i, &src, found);
        }
    }
    Ok(report)
}
