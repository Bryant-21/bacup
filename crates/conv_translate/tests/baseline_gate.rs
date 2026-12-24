//! Gates against the dumps (not in the default run: they read ~20 GB).
//!
//! `TRANSLATE_BASELINE_DUMPS` (default `../translate-baseline-dumps`), `TRANSLATE_GATE_PAIRS` (default all
//! four), `TRANSLATE_GATE_THREADS` (default `1,16`), `TRANSLATE_EXTRACTED` (source string tables, default
//! `extracted`; merged sources recover theirs from the dump unless `TRANSLATE_STRINGS=extracted`),
//! `TRANSLATE_GATE_OUT` (directory for the reports), `TRANSLATE_SHOW` (comma-separated
//! enumeration indices: print both sides of those rows instead of gating).
//!
//! `cargo test -p conv_translate --release --test baseline_gate -- --ignored --nocapture`

use std::path::{Path, PathBuf};

use conv_translate::baseline::gate::{capture_world, decode_gate, explain_decode_row, load_source_strings, recover_source_strings};
use conv_translate::baseline::load::{Capture, STEPS};
use conv_translate::baseline::normalize_gate::normalize_gate;
use conv_translate::world::World;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn dumps() -> PathBuf {
    PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps")))
}

fn write_out(name: &str, text: &str) {
    if let Ok(dir) = std::env::var("TRANSLATE_GATE_OUT") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(Path::new(&dir).join(name), text).unwrap();
    }
}

fn pairs() -> String {
    env_or("TRANSLATE_GATE_PAIRS", "fo76-fo4,skyrimse-fo4,fnvfo3-fo4,starfield-fo4")
}

fn threads() -> Vec<usize> {
    env_or("TRANSLATE_GATE_THREADS", "1,16").split(',').map(|t| t.trim().parse().unwrap()).collect()
}

fn pair_world(pair: &str) -> (Capture, World) {
    let extracted = PathBuf::from(env_or("TRANSLATE_EXTRACTED", concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted")));
    let root = dumps().join(pair);
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let strings = if cap.run.source_localized {
        load_source_strings(&cap.run.source_plugin, &extracted.join(&cap.run.source_game).join("Strings"), "en")
    } else {
        Default::default()
    };
    let mut world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), strings).unwrap();
    // Merged sources (Skyrim, Starfield, FNV+FO3) were translated with the merge stage's string
    // tables, which the capture did not keep: recover them from the dump's own text sites.
    if cap.run.source_localized && std::env::var("TRANSLATE_STRINGS").as_deref() != Ok("extracted") && root.join("source/merge_report.json").is_file() {
        let (recovered, conflicts) = recover_source_strings(&cap, &world).unwrap();
        println!("{pair}: {} source strings recovered from the dump, {} ids with two texts", recovered.len(), conflicts.len());
        for c in conflicts.iter().take(5) {
            println!("  {c:?}");
        }
        world.source_strings = recovered;
    }
    (cap, world)
}

#[test]
#[ignore]
fn normalize_step_matches_the_baseline() {
    for pair in pairs().split(',') {
        let (cap, world) = pair_world(pair);
        for tail in [false, true] {
            if tail && !cap.dir.join("tail/normalize.jsonl.zst").is_file() {
                continue;
            }
            let mut texts: Vec<String> = Vec::new();
            for &n in &threads() {
                let started = std::time::Instant::now();
                let text = normalize_gate(&cap, &world, n, tail).unwrap().text();
                println!("{pair} ({:.0} s)\n{text}", started.elapsed().as_secs_f64());
                write_out(&format!("normalize{}-{pair}-w{n}.txt", if tail { "-tail" } else { "" }), &text);
                texts.push(text.lines().skip(1).collect::<Vec<_>>().join("\n"));
            }
            assert!(texts.windows(2).all(|w| w[0] == w[1]), "{pair}: reports differ between worker counts");
        }
    }
}

/// The order kernel on every normalise-input row (main and tail): output, drops and warnings equal the
/// `normalize` row, and a second (target-only and source-def) pass changes nothing.
#[test]
#[ignore]
fn kernel_step_matches_the_baseline() {
    for pair in pairs().split(',') {
        let (cap, world) = pair_world(pair);
        for tail in [false, true] {
            if tail && !cap.dir.join("tail/normalize.jsonl.zst").is_file() {
                continue;
            }
            let mut texts: Vec<String> = Vec::new();
            for &n in &threads() {
                let started = std::time::Instant::now();
                let text = conv_translate::baseline::kernel_gate::kernel_gate(&cap, &world, n, tail).unwrap().text();
                println!("{pair} ({:.0} s)
{text}", started.elapsed().as_secs_f64());
                write_out(&format!("kernel{}-{pair}-w{n}.txt", if tail { "-tail" } else { "" }), &text);
                texts.push(text.lines().skip(1).collect::<Vec<_>>().join("
"));
            }
            assert!(texts.windows(2).all(|w| w[0] == w[1]), "{pair}: reports differ between worker counts");
        }
    }
}

#[test]
#[ignore]
fn decode_step_matches_the_baseline() {
    let threads = threads();
    for pair in pairs().split(',') {
        let (cap, world) = pair_world(pair);
        if let Ok(rows) = std::env::var("TRANSLATE_SHOW") {
            for i in rows.split(',') {
                let (tail, i) = i.trim().strip_prefix('t').map_or((false, i.trim()), |i| (true, i));
                println!("{}", explain_decode_row(&cap, &world, i.parse().unwrap(), tail).unwrap());
            }
            continue;
        }
        for tail in [false, true] {
            let mut texts: Vec<String> = Vec::new();
            for &n in &threads {
                let started = std::time::Instant::now();
                let report = decode_gate(&cap, &world, n, tail).unwrap();
                if !tail {
                    assert_eq!(report.rows, cap.run.enumerated, "{pair}: every enumerated record has a decode row");
                }
                let text = report.text();
                println!("{pair} ({:.0} s)\n{text}", started.elapsed().as_secs_f64());
                write_out(&format!("decode{}-{pair}-w{n}.txt", if tail { "-tail" } else { "" }), &text);
                texts.push(text.lines().skip(1).collect::<Vec<_>>().join("\n"));
            }
            assert!(texts.windows(2).all(|w| w[0] == w[1]), "{pair}: reports differ between worker counts");
        }
    }
}

#[test]
#[ignore]
fn every_fixture_dump_loads() {
    let mut summary = String::new();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(dumps().join("fixtures")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.join("run.json").is_file()).collect();
    dirs.sort();
    for dir in dirs {
        let cap = Capture::open(&dir).unwrap();
        let mut counts = Vec::new();
        for step in STEPS {
            let main = cap.steps(step).unwrap().map(Result::unwrap).count();
            let tail = cap.tail(step).unwrap().map(Result::unwrap).count();
            counts.push(format!("{step}={main}+{tail}"));
        }
        let records = cap.records().unwrap().map(Result::unwrap).count();
        let side = cap.side_state().unwrap();
        let strings = cap.strings().unwrap();
        assert_eq!(records as u64, cap.run.enumerated, "{}", dir.display());
        assert!(side.get("mapper").is_some());
        summary.push_str(&format!(
            "{} {}->{} records={records} strings={} {}\n",
            dir.file_name().unwrap().to_string_lossy(),
            cap.run.source_game,
            cap.run.target_game,
            strings.by_language.values().map(Vec::len).sum::<usize>(),
            counts.join(" ")
        ));
    }
    println!("{summary}");
    write_out("fixtures.txt", &summary);
}

/// Pass E on every `encode` row (main, then tail): bytes and header equal the baseline's, string ids
/// allocated in the same order, final string tables equal. Inputs are the `paths` rows.
#[test]
#[ignore]
fn emit_step_matches_the_baseline() {
    for pair in pairs().split(',') {
        let root = dumps().join(pair);
        let cap = Capture::open(&root.join("baseline")).unwrap();
        let world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
        let mut texts: Vec<String> = Vec::new();
        for &n in &threads() {
            let started = std::time::Instant::now();
            let text = conv_translate::baseline::emit_gate::emit_gate(&cap, &world, n).unwrap().text();
            println!("{pair} ({:.0} s)\n{text}", started.elapsed().as_secs_f64());
            write_out(&format!("emit-{pair}-w{n}.txt"), &text);
            texts.push(text.lines().skip(1).collect::<Vec<_>>().join("\n"));
        }
        assert!(texts.windows(2).all(|w| w[0] == w[1]), "{pair}: reports differ between worker counts");
    }
}

/// Driver gates (`TRANSLATE_DRIVER_GATES`, default `p_a,alloc,class_a,paths,excluded,full,merge`), each at
/// every worker count of `TRANSLATE_GATE_THREADS`; target masters from `TRANSLATE_FO4_DATA`.
#[test]
#[ignore]
fn driver_passes_match_the_baseline() {
    use conv_translate::driver::class_a::ClassA;
    use conv_translate::baseline::driver_gate as g;
    let gates = env_or("TRANSLATE_DRIVER_GATES", "p_a,alloc,class_a,paths,excluded,full,merge");
    let data = PathBuf::from(env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"));
    for pair in pairs().split(',') {
        let (cap, mut world) = pair_world(pair);
        g::add_masters(&cap, &mut world, &data).unwrap();
        let side = g::side(&cap).unwrap();
        let has_tail = cap.dir.join("tail/map.jsonl.zst").is_file();
        let run = |name: &str, f: &mut dyn FnMut(usize) -> String| {
            let mut texts: Vec<String> = Vec::new();
            for &n in &threads() {
                let started = std::time::Instant::now();
                let text = f(n);
                println!("{pair} ({:.0} s)\n{text}", started.elapsed().as_secs_f64());
                write_out(&format!("driver-{name}-{pair}-w{n}.txt"), &text);
                texts.push(text.lines().skip(1).collect::<Vec<_>>().join("\n"));
            }
            assert!(texts.windows(2).all(|w| w[0] == w[1]), "{pair} {name}: reports differ between worker counts");
        };
        for gate in gates.split(',') {
            match gate {
                "p_a" => {
                    for tail in [false, true].into_iter().filter(|t| !t || has_tail) {
                        run(&format!("pass_a{}", if tail { "-tail" } else { "" }), &mut |n| g::pass_a_gate(&cap, &mut world, &side, n, tail).unwrap().text());
                    }
                }
                "alloc" => run("alloc", &mut |_| g::allocation_gate(&cap, &mut world, &side).unwrap().text()),
                "class_a" if cap.run.source_game == "fo76" => {
                    let class_a = ClassA::new(world.target_defs.clone(), world.source_defs.clone()).unwrap();
                    for tail in [false, true].into_iter().filter(|t| !t || has_tail) {
                        let f = |sig: &[u8; 4], rec: &mut conv_translate::rec::TRec, kinds: &mut Vec<conv_translate::default::Kind>| {
                            if tail {
                                conv_translate::tail::remap_dial_category(rec, kinds);
                            }
                            class_a.apply(sig, rec, kinds).decisions
                        };
                        run(&format!("class_a{}", if tail { "-tail" } else { "" }), &mut |n| {
                            g::transform_gate(&cap, &world, n, tail, ("target_hook", "class_a"), Some("class_a_normalize"), &[], &f).unwrap().text()
                        });
                    }
                }
                "paths" => {
                    let reloc = g::relocation_from_dump(&cap, &world).unwrap();
                    println!("{pair}: {} relocation members from the dump, namespace {:?}", reloc.members.len(), reloc.namespace);
                    let f = |_: &[u8; 4], rec: &mut conv_translate::rec::TRec, kinds: &mut Vec<conv_translate::default::Kind>| {
                        reloc.apply(rec, kinds);
                        Vec::new()
                    };
                    for tail in [false, true].into_iter().filter(|t| !t || has_tail) {
                        run(&format!("paths{}", if tail { "-tail" } else { "" }), &mut |n| g::transform_gate(&cap, &world, n, tail, ("normalize", "paths"), None, &[], &f).unwrap().text());
                    }
                }
                "excluded" => {
                    #[derive(serde::Deserialize)]
                    struct Map {
                        #[serde(default)]
                        skip_records: Vec<String>,
                    }
                    let name = format!("{}_to_{}.yaml", cap.run.source_game, cap.run.target_game);
                    let embedded = Path::new(env!("CARGO_MANIFEST_DIR")).join("../conversion/src/embedded/translation_maps").join(&name);
                    let path = if embedded.is_file() { embedded } else { Path::new(env!("CARGO_MANIFEST_DIR")).join("maps").join(&name) };
                    let map: Map = serde_saphyr::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
                    let skip = map.skip_records.into_iter().collect();
                    run("excluded", &mut |n| g::excluded_gate(&cap, &world, &skip, n).unwrap().text())
                }
                "full" => run("full", &mut |n| g::full_plugin_gate(&cap, &world, &side, n).unwrap().text()),
                "merge" => run("merge", &mut |_| g::merge_gate(&cap, &side).unwrap().text()),
                _ => {}
            }
        }
    }
}

/// The pair map (`pre` → `map`) and the FO4 target hook (`post` → `target_hook`) on every row,
/// main and FO76 tail, for every worker count of `TRANSLATE_GATE_THREADS`. `TRANSLATE_MAP_GATES` = `map,target`
/// (`layouts,txst` gate the fo4_layouts functions).
#[test]
#[ignore]
fn map_and_target_hook_match_the_baseline() {
    use conv_translate::baseline::map_gate::{map_gate, Step};
    let gates = env_or("TRANSLATE_MAP_GATES", "map,target");
    for pair in pairs().split(',') {
        let (cap, world) = pair_world(pair);
        let has_tail = cap.dir.join("tail/map.jsonl.zst").is_file();
        for (name, step) in [("map", Step::Map), ("target", Step::Target), ("layouts", Step::Layouts), ("txst", Step::TxstLayout)] {
            if !gates.split(',').any(|g| g == name) {
                continue;
            }
            for tail in [false, true].into_iter().filter(|t| !t || has_tail) {
                let mut texts: Vec<String> = Vec::new();
                for &n in &threads() {
                    let started = std::time::Instant::now();
                    let text = map_gate(&cap, &world, step, n, tail).unwrap().text();
                    println!("{pair} ({:.0} s)\n{text}", started.elapsed().as_secs_f64());
                    write_out(&format!("{name}{}-{pair}-w{n}.txt", if tail { "-tail" } else { "" }), &text);
                    texts.push(text.lines().skip(1).collect::<Vec<_>>().join("\n"));
                }
                assert!(texts.windows(2).all(|w| w[0] == w[1]), "{pair} {name}: reports differ between worker counts");
            }
        }
    }
}
