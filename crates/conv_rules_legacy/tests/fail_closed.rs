//! Lane C through the real driver on the recorded FNV dump (not in the default run: it reads the dumps). The full FNV/FO3
//! run fails closed: without exclusions the creature race gate stops on `VStreetCrBrahmin2`; excluding `CREA` alone stops at
//! `legacy_acre`. With the capture's `--exclude-record CREA --exclude-record ACRE` the run finishes, its FNV `SCRI` links
//! equal the baseline's run-level list (order included) and [`finish`] logs the baseline's coverage line. Only the legacy
//! lanes (A, B, C) run, so record outcomes are not compared here.
//!
//! `cargo test -p conv_rules_legacy --release --test fail_closed -- --ignored --nocapture`
//! (`TRANSLATE_FAIL_CLOSED=none,crea,both` picks the runs.)

use std::path::{Path, PathBuf};
use std::sync::Arc;

use conv_core::plugin::{Plugin, Sig};
use conv_rules_legacy::translate::lane_c::{self, finish, install, FnvScriLink, LegacyRun};
use conv_rules_legacy::translate::seed::seed_mapper;
use conv_rules_legacy::translate::{gate_c::preflight_from_masters, hooks};
use conv_translate::driver::mapper::{EidIndex, MapperState};
use conv_translate::driver::{self, DriverConfig, RunReport};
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

fn run(root: &Path, cap: &Capture, exclude: &[Sig]) -> (Result<RunReport, conv_core::error::ConversionError>, String) {
    let mut world = capture_world(cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
    add_masters(cap, &mut world, Path::new(&env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"))).unwrap();
    let mut enumeration: Vec<(Sig, u32)> = Vec::new();
    let mut lines = Lines::open(&cap.dir.join("records.jsonl.zst")).unwrap();
    loop {
        let chunk = lines.chunk(16384).unwrap();
        if chunk.is_empty() {
            break;
        }
        for line in chunk {
            let r: RecordRow = parse_row(&line).unwrap();
            enumeration.push((sig4(&r.src_sig), source_raw_id(&world, &r.src).unwrap()));
        }
    }
    let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
    let masters = world.masters.clone();
    let eids = Arc::new(EidIndex::from_masters(&masters, &sigs, &mut world.names));
    let mut state = MapperState::new(driver::mapper_options(&world), eids.clone());
    let generated = seed_mapper(&mut world, &mut state, &preflight_from_masters(&eids)).unwrap();
    let mut map = PairMap::for_pair("fnv", "fo4").unwrap();
    map.skip.extend(exclude.iter().copied());
    let mut legacy = LegacyRun::for_world(&world);
    legacy.skip = map.skip.clone();
    // The fail-closed fences (the default is the widened run).
    legacy.fail_closed = true;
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
    println!("seeded {} mappings, {} EQUP", world.mapper.len(), generated.len());
    let started = std::time::Instant::now();
    let report = driver::run(&mut world, &mut state, &hooks, &config, &enumeration, &mut out, &mut emitter);
    println!("driver run {:.0} s", started.elapsed().as_secs_f64());
    let coverage = match &report {
        Ok(_) => finish(&world).unwrap_or_else(|e| format!("finish error: {e}")),
        Err(_) => String::new(),
    };
    (report, coverage)
}

#[test]
#[ignore]
fn legacy_run_gates_fail_closed_like_the_old_run() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("fnvfo3-fo4");
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let runs = env_or("TRANSLATE_FAIL_CLOSED", "none,crea,both");
    if runs.contains("none") {
        let (report, _) = run(&root, &cap, &[]);
        let error = report.err().expect("the race gate stops the run").to_string();
        println!("no exclusions: {}", &error[..error.len().min(400)]);
        assert!(error.starts_with("legacy_creature_race_gate:") && error.contains("\"editor_id\":\"VStreetCrBrahmin2\""), "{error}");
    }
    if runs.contains("crea") {
        let (report, _) = run(&root, &cap, &[*b"CREA"]);
        let error = report.err().expect("the ACRE gate stops the run").to_string();
        println!("CREA excluded: {error}");
        assert!(error.starts_with("legacy_acre:"), "{error}");
    }
    if runs.contains("both") {
        let (report, coverage) = run(&root, &cap, &[*b"CREA", *b"ACRE"]);
        let report = report.unwrap();
        let mine: Vec<(String, String)> = report.reports.iter().filter_map(|r| r.downcast_ref::<FnvScriLink>()).map(|l| (l.target_form_key.clone(), l.source_scpt_form_key.clone())).collect();
        let side = cap.side_state().unwrap();
        let theirs: Vec<(String, String)> = side["fnv_scri_links"].as_array().unwrap().iter().map(|l| (l[0].as_str().unwrap().to_string(), l[1].as_str().unwrap().to_string())).collect();
        println!("SCRI links: mine {} baseline {}", mine.len(), theirs.len());
        let first = mine.iter().zip(&theirs).position(|(a, b)| a != b);
        assert!(first.is_none() && mine.len() == theirs.len(), "first difference at {first:?}");
        let log = std::fs::read_to_string(root.join("run.log")).unwrap();
        println!("{coverage}");
        assert!(log.contains(&coverage), "coverage line differs from the run log");
    }
}
