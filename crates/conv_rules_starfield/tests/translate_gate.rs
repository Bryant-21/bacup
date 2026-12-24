//! Gates against the Starfield→FO4 dump (not in the default run: they read the baseline dumps).
//! FO4→Starfield has no dump; its rules are covered by unit tests.
//!
//! `TRANSLATE_BASELINE_DUMPS` (default `../translate-baseline-dumps`), `TRANSLATE_GATE_THREADS` (default
//! `1,16`), `TRANSLATE_FO4_DATA` (target masters, default the Steam FO4 `Data`), `TRANSLATE_GATE_OUT` (report
//! directory), `TRANSLATE_DROP_HOOKS` (hook names to leave out: the mutation check; `serial_normalize` for pass
//! A), `TRANSLATE_GATES` (default `pre,a,post`), `TRANSLATE_EXPLAIN` (enumeration indices to print).
//!
//! `cargo test -p conv_rules_starfield --release --test translate_gate -- --ignored --nocapture`

use std::path::{Path, PathBuf};

use conv_rules_starfield::translate::gate::{a_gate, step_gate, Gate};
use conv_translate::baseline::driver_gate::{add_masters, side};
use conv_translate::baseline::gate::{capture_world, recover_source_strings};
use conv_translate::baseline::load::Capture;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

#[test]
#[ignore]
fn starfield_hooks_match_the_baseline() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("starfield-fo4");
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let mut world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
    // The merged source's strings, as the baseline read them.
    world.source_strings = recover_source_strings(&cap, &world).unwrap().0;
    add_masters(&cap, &mut world, Path::new(&env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"))).unwrap();
    let threads: Vec<usize> = env_or("TRANSLATE_GATE_THREADS", "1,16").split(',').map(|t| t.trim().parse().unwrap()).collect();
    let drop: Vec<String> = env_or("TRANSLATE_DROP_HOOKS", "").split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
    let side = env_or("TRANSLATE_GATES", "pre,a,post").contains('a').then(|| side(&cap).unwrap());
    for gate in env_or("TRANSLATE_GATES", "pre,a,post").split(',') {
        let gate = match gate.trim() {
            "pre" => Gate::Pre,
            "a" => Gate::A,
            "post" => Gate::Post,
            other => panic!("unknown gate {other}"),
        };
        let mut texts: Vec<String> = Vec::new();
        for &n in &threads {
            let started = std::time::Instant::now();
            let report = match gate {
                Gate::A => a_gate(&cap, &mut world, side.as_ref().unwrap(), &drop, n),
                _ => step_gate(&cap, &world, gate, &drop, n),
            }
            .unwrap();
            let text = report.text();
            println!("({:.0} s)\n{text}", started.elapsed().as_secs_f64());
            if let Ok(dir) = std::env::var("TRANSLATE_GATE_OUT") {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(Path::new(&dir).join(format!("10-{gate:?}{}-w{n}.txt", if drop.is_empty() { "" } else { "-mut" })), &text).unwrap();
            }
            texts.push(text.split_once('\n').map_or(String::new(), |(_, body)| body.to_string()));
        }
        assert!(texts.windows(2).all(|w| w[0] == w[1]), "{gate:?}: worker counts disagree");
    }
}
