//! Widening survey (not in the default run: it reads the recorded FNV dump and runs the whole driver). The baseline ran
//! FNV→FO4 with `--exclude-record CREA --exclude-record ACRE`, so its CREA/ACRE rows are `skip_records` and placed refs to
//! excluded bases are `excluded_base`. This runs every enumerated record through the driver with the legacy hooks, the pair
//! map without those exclusions and the widened [`LegacyRun`] (`fail_closed = false`: a creature the race policy can't carry
//! and an ACRE whose base did not convert are dropped with a named kind instead of stopping the run), and prints per
//! signature what the baseline held back and what the driver does with it. With `TRANSLATE_WIDEN_SAMPLE=<dir>` it
//! writes `<dir>/WidenSample.esm`: up to `TRANSLATE_WIDEN_PER_SIG` (default 200) emitted records of every held-back
//! signature, for `modkit esp check-errors`.
//!
//! `cargo test -p conv_rules_legacy --release --test widen -- --ignored --nocapture`

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use conv_core::plugin::{Plugin, Rec, Sig};
use conv_rules_legacy::translate::gate_c::preflight_from_masters;
use conv_rules_legacy::translate::hooks;
use conv_rules_legacy::translate::lane_c::{self, finish, install, LegacyRun};
use conv_rules_legacy::translate::seed::seed_mapper;
use conv_translate::driver::mapper::{EidIndex, MapperState};
use conv_translate::driver::{self, DriverConfig};
use conv_translate::emit::Emitter;
use conv_translate::maps::{map_step, target::target_step, PairMap};
use conv_translate::baseline::driver_gate::add_masters;
use conv_translate::baseline::gate::{capture_world, source_raw_id};
use conv_translate::baseline::load::{parse_row, Capture, Lines, RecordRow};

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn sig4(text: &str) -> Sig {
    let mut s = [b' '; 4];
    s.iter_mut().zip(text.bytes()).for_each(|(d, b)| *d = b);
    s
}

#[derive(Default, Debug)]
struct Before {
    held: u32,
    translated: u32,
    why: BTreeMap<&'static str, u32>,
}

#[test]
#[ignore]
fn widened_legacy_signatures() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("fnvfo3-fo4");
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let mut world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
    add_masters(&cap, &mut world, Path::new(&env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"))).unwrap();
    let map = PairMap::for_pair("fnv", "fo4").unwrap();

    let mut enumeration: Vec<(Sig, u32)> = Vec::new();
    let mut before: BTreeMap<Sig, Before> = BTreeMap::new();
    let mut lines = Lines::open(&cap.dir.join("records.jsonl.zst")).unwrap();
    loop {
        let chunk = lines.chunk(16384).unwrap();
        if chunk.is_empty() {
            break;
        }
        for line in chunk {
            let r: RecordRow = parse_row(&line).unwrap();
            let sig = sig4(&r.src_sig);
            enumeration.push((sig, source_raw_id(&world, &r.src).unwrap()));
            let b = before.entry(sig).or_default();
            let why = r.decisions.iter().find_map(|(k, _)| match k.as_str() {
                "skip_records" if !map.skip.contains(&sig) => Some("run exclusion"),
                "excluded_base" => Some("excluded base"),
                _ => None,
            });
            if let Some(why) = why {
                b.held += 1;
                *b.why.entry(why).or_default() += 1;
            }
            if r.disposition == "translated" {
                b.translated += 1;
            }
        }
    }

    let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
    let masters = world.masters.clone();
    let eids = Arc::new(EidIndex::from_masters(&masters, &sigs, &mut world.names));
    let mut state = MapperState::new(driver::mapper_options(&world), eids.clone());
    seed_mapper(&mut world, &mut state, &preflight_from_masters(&eids)).unwrap();
    let mut legacy = LegacyRun::for_world(&world);
    legacy.skip = map.skip.clone();
    assert!(!legacy.fail_closed, "the default run is the widened one");
    install(&mut world, legacy);
    let mut config = DriverConfig::for_pair(&world);
    let run = lane_c::run_of(&world);
    config.excluded_bases = driver::excluded_bases(&world, &enumeration, |sig, key| run.excludes(sig, key));
    let mut hooks = hooks(&world);
    hooks.map = Some(map_step(map));
    hooks.target = vec![target_step()];
    let target = Plugin::from_records(&world.config.output_plugin.clone(), &cap.run.target_masters.iter().map(String::as_str).collect::<Vec<_>>(), &[]).unwrap();
    let mut out = conv_core::world::World::new(target, masters, Some(world.source.clone()));
    let mut emitter = Emitter::new("fo4", &cap.run.target_masters, None);
    let started = std::time::Instant::now();
    let report = driver::run(&mut world, &mut state, &hooks, &config, &enumeration, &mut out, &mut emitter).unwrap();
    println!("driver run: {} records in {:.0} s", enumeration.len(), started.elapsed().as_secs_f64());
    println!("{}", finish(&world).unwrap());

    let mut kinds: BTreeMap<&str, u32> = BTreeMap::new();
    for d in &report.decisions {
        *kinds.entry(d.kind).or_default() += 1;
    }
    let mut warnings: BTreeMap<String, u32> = BTreeMap::new();
    for w in &report.warnings {
        *warnings.entry(w.split(':').next().unwrap_or("").to_string()).or_default() += 1;
    }
    println!("signature | baseline held (why) | baseline translated | seen/translated/dropped/failed/vanilla");
    for (sig, b) in before.iter().filter(|(_, b)| b.held > 0) {
        let s = report.by_sig.get(sig).copied().unwrap_or_default();
        println!("{} | {} {:?} | {} | {}/{}/{}/{}/{}", String::from_utf8_lossy(sig), b.held, b.why, b.translated, s.seen, s.translated, s.dropped, s.failed, s.vanilla_remapped);
    }
    for kind in [lane_c::WIDEN_RACE, lane_c::WIDEN_ACRE, "excluded_base"] {
        println!("decisions {kind}: {}", kinds.get(kind).copied().unwrap_or(0));
    }
    println!("decisions by kind: {kinds:?}");
    println!("run warnings by kind: {warnings:?}");
    println!("totals: {:?}", report.totals);

    if let Ok(dir) = std::env::var("TRANSLATE_WIDEN_SAMPLE") {
        let per: usize = env_or("TRANSLATE_WIDEN_PER_SIG", "200").parse().unwrap();
        let widened: std::collections::HashSet<u32> = enumeration.iter().filter(|(sig, _)| before.get(sig).is_some_and(|b| b.held > 0)).map(|(_, raw)| raw & 0x00FF_FFFF).collect();
        let mut taken: BTreeMap<Sig, usize> = BTreeMap::new();
        let mut recs: Vec<Rec> = out.edits().values().filter(|r| widened.contains(&(r.form_id & 0x00FF_FFFF)) && r.subs.iter().all(|s| s.data.len() <= 0xFFFF)).cloned().collect();
        recs.sort_by_key(|r| (r.sig, r.form_id));
        recs.retain(|r| {
            let n = taken.entry(r.sig).or_default();
            *n += 1;
            *n <= per
        });
        let plugin = Plugin::from_records("WidenSample.esm", &cap.run.target_masters.iter().map(String::as_str).collect::<Vec<_>>(), &recs).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(Path::new(&dir).join("WidenSample.esm"), plugin.bytes()).unwrap();
        println!("sample: {} records, {:?}", recs.len(), taken.iter().map(|(s, n)| (String::from_utf8_lossy(s).into_owned(), (*n).min(per))).collect::<Vec<_>>());
    }
}
