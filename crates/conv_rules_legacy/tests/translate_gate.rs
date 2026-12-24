//! Gates against the recorded FNV/FO3 dump (not in the default run: they read the baseline dumps).
//!
//! `TRANSLATE_BASELINE_DUMPS` (default `../translate-baseline-dumps`), `TRANSLATE_GATE_THREADS` (default
//! `1,16`), `TRANSLATE_GATE_OUT` (report directory), `TRANSLATE_LANES` (default `a`), `TRANSLATE_FO4_DATA` (target masters,
//! default a conventional FO4 `Data`), `TRANSLATE_DROP_HOOKS` (hook names to leave out: the attribution check),
//! `TRANSLATE_GATES` (default `pre,map,pass_a,post`; lane C adds `pass_a_c` and `seed`), `TRANSLATE_EXPLAIN` (an
//! enumeration index to trace).
//!
//! `cargo test -p conv_rules_legacy --release --test translate_gate -- --ignored --nocapture`

use std::path::{Path, PathBuf};

use conv_rules_legacy::translate::gate::{lanes_gate, Gate};
use conv_rules_legacy::translate::gate_a::{a_gate, serial_log};
use conv_rules_legacy::translate::gate_c::{pass_a_gate, seed_gate};
use conv_translate::baseline::driver_gate::side;
use conv_rules_legacy::translate::lane_a::intern_embedded_weapon_slots;
use conv_rules_legacy::translate::lane_c::{install, LegacyRun};
use conv_rules_legacy::translate::seed::SEEDS;
use conv_rules_legacy::translate::Lane;
use conv_translate::baseline::gate::GateReport;
use conv_translate::baseline::driver_gate::add_masters;
use conv_translate::baseline::gate::capture_world;
use conv_translate::baseline::load::Capture;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

#[test]
#[ignore]
fn translate_hooks_match_the_baseline() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("fnvfo3-fo4");
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let mut world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
    add_masters(&cap, &mut world, Path::new(&env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"))).unwrap();
    intern_embedded_weapon_slots(&mut world);
    // The capture's run: `--exclude-record CREA --exclude-record ACRE`, whole plugin, no quest slice.
    let mut run = LegacyRun::for_world(&world);
    run.skip.extend([*b"CREA", *b"ACRE"]);
    install(&mut world, run);
    let threads: Vec<usize> = env_or("TRANSLATE_GATE_THREADS", "1,16").split(',').map(|t| t.trim().parse().unwrap()).collect();
    let lanes: Vec<Lane> = env_or("TRANSLATE_LANES", "a")
        .split(',')
        .map(|l| match l.trim() {
            "a" => Lane::A,
            "b" => Lane::B,
            "c" => Lane::C,
            other => panic!("unknown lane {other}"),
        })
        .collect();
    let drop: Vec<String> = env_or("TRANSLATE_DROP_HOOKS", "").split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
    let tag: String = lanes.iter().map(|l| format!("{l:?}").to_lowercase()).collect();
    let gates: Vec<String> = env_or("TRANSLATE_GATES", "pre,map,pass_a,post").split(',').map(|g| g.trim().to_string()).collect();
    let pass_a = gates.iter().any(|g| g == "pass_a").then(|| (side(&cap).unwrap(), serial_log(&root.join("run.log")).unwrap()));
    for gate in gates.iter().map(String::as_str) {
        if gate == "seed" {
            let mut w = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
            add_masters(&cap, &mut w, Path::new(&env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"))).unwrap();
            let seeds: Vec<String> = drop.iter().filter(|d| SEEDS.contains(&d.as_str())).cloned().collect();
            let report = seed_gate(&cap, &mut w, &root.join("taps/0002-after-phase_translate_v2").join(&cap.run.source_plugin), &seeds).unwrap();
            report_out(&report, &format!("8{tag}{}-seed", if seeds.is_empty() { String::new() } else { format!("-without-{}", seeds.join("+")) }));
            continue;
        }
        let mut texts: Vec<String> = Vec::new();
        for &n in &threads {
            let started = std::time::Instant::now();
            let report: GateReport = match gate {
                "pass_a" => {
                    let (side, log) = pass_a.as_ref().unwrap();
                    a_gate(&cap, &mut world, side, log, &lanes, &drop, n).unwrap()
                }
                "pass_a_c" => {
                    // A fresh run state per worker count (the gates accumulate coverage).
                    let mut run = LegacyRun::for_world(&world);
                    run.skip.extend([*b"CREA", *b"ACRE"]);
                    install(&mut world, run);
                    pass_a_gate(&cap, &mut world, &lanes, &drop, n, &root.join("run.log")).unwrap()
                }
                "pre" => lanes_gate(&cap, &world, &lanes, &drop, Gate::Pre, n).unwrap(),
                "map" => lanes_gate(&cap, &world, &lanes, &drop, Gate::Map, n).unwrap(),
                "post" => lanes_gate(&cap, &world, &lanes, &drop, Gate::Post, n).unwrap(),
                other => panic!("unknown gate {other}"),
            };
            let text = report.text();
            println!("({:.0} s)\n{text}", started.elapsed().as_secs_f64());
            if let Ok(dir) = std::env::var("TRANSLATE_GATE_OUT") {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(Path::new(&dir).join(format!("8{tag}{}-{gate}-w{n}.txt", if drop.is_empty() { "" } else { "-mut" })), &text).unwrap();
            }
            texts.push(text.lines().skip(1).collect::<Vec<_>>().join("\n"));
        }
        assert!(texts.windows(2).all(|w| w[0] == w[1]), "worker counts disagree for {gate}");
    }
}

fn report_out(report: &GateReport, name: &str) {
    let text = report.text();
    println!("{text}");
    if let Ok(dir) = std::env::var("TRANSLATE_GATE_OUT") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(Path::new(&dir).join(format!("{name}.txt")), &text).unwrap();
    }
}

/// The PACK preflight against the baseline run's `legacy_pack_preflight:` events, with the merge report's `pack_origins` and
/// `pack_accounting` as the run options.
#[test]
#[ignore]
fn pack_preflight_matches_the_baseline() {
    use conv_rules_legacy::translate::preflight::{preflight, Config, Counts, OriginRow};
    use conv_rules_legacy::translate::Family;
    #[derive(serde::Deserialize)]
    struct Accounting {
        raw_source: Counts,
        final_survivors: Counts,
    }
    #[derive(serde::Deserialize)]
    struct Merge {
        pack_origins: Vec<OriginRow>,
        pack_accounting: Accounting,
    }
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("fnvfo3-fo4");
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
    let merge: Merge = serde_json::from_reader(std::io::BufReader::new(std::fs::File::open(root.join("source/merge_report.json")).unwrap())).unwrap();
    let config = Config { origins: merge.pack_origins, raw_source_counts: Some(merge.pack_accounting.raw_source), expected: Some(merge.pack_accounting.final_survivors), ..Config::default() };
    let report = preflight(&world, Family::Fnv, &config);
    let log = std::fs::read_to_string(root.join("run.log")).unwrap();
    let baseline: Vec<&str> = log.lines().filter_map(|l| l.find("legacy_pack_preflight:").map(|at| &l[at..])).collect();
    println!("{}\n{}", report.start_line(), report.line());
    assert_eq!(baseline.len(), 4, "the baseline run preflights twice");
    for pair in baseline.chunks(2) {
        assert_eq!(pair[0], report.start_line());
        assert_eq!(pair[1], report.line());
    }
    let mut short = config.clone();
    short.origins.pop();
    let blocked = preflight(&world, Family::Fnv, &short);
    assert!(blocked.is_blocked() && blocked.blocker_counts.get("missing_provenance") == Some(&1), "a dropped origin must block");
}
