//! Whole-plugin gate: the translate stage on each pair's capture against the baseline's output (not in the
//! default run: it reads the baseline dumps and the FO4 masters).
//!
//! `TRANSLATE_PAIRS` (default `fo76-fo4,skyrimse-fo4,starfield-fo4,fnvfo3-fo4`), `TRANSLATE_GATE_THREADS` (default
//! `1,16`), `TRANSLATE_BASELINE_DUMPS`, `TRANSLATE_FO4_DATA`, `TRANSLATE_EXTRACTED`, `TRANSLATE_GATE_OUT` (report directory),
//! `TRANSLATE_EXPLAIN_LISTS` / `TRANSLATE_EXPLAIN_MAPPER` (print samples), `TRANSLATE_NO_CREATURE_PLAN` (Skyrim: run without the
//! baseline's creature plan, the mutation check), `TRANSLATE_SKYRIM_ADMISSIONS` (Skyrim: a run's dependency registry
//! admissions in place of the baseline's).
//!
//! `cargo test -p conv_translate_stage --release --test whole_plugin_gate -- --ignored --nocapture`

use std::path::{Path, PathBuf};

use conv_translate_stage::gate::{whole_plugin_gate, Inputs};
use rustc_hash::FxHashSet;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn sigs(list: &[&str]) -> FxHashSet<[u8; 4]> {
    list.iter().map(|s| s.as_bytes().try_into().unwrap()).collect()
}

#[test]
#[ignore]
fn whole_plugin_matches_the_baseline() {
    let dumps = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps")));
    let threads: Vec<usize> = env_or("TRANSLATE_GATE_THREADS", "1,16").split(',').map(|t| t.trim().parse().unwrap()).collect();
    for pair in env_or("TRANSLATE_PAIRS", "fo76-fo4,skyrimse-fo4,starfield-fo4,fnvfo3-fo4").split(',') {
        let (mut exclude, widened) = match pair {
            // The capture ran `--exclude-record CREA --exclude-record ACRE` (the full corpus fails closed).
            "fnvfo3-fo4" => (vec![*b"CREA", *b"ACRE"], sigs(&[])),
            "skyrimse-fo4" => (Vec::new(), sigs(&["VTYP", "IMAD"])),
            // The baseline ran behind `--mvp`; these 43 signatures are the widening.
            "starfield-fo4" => (
                Vec::new(),
                sigs(&[
                    "AACT", "ADDN", "AMDL", "ANIO", "AORU", "AVIF", "BNDS", "CAMS", "CLFM", "CLMT", "COLL", "CPTH", "DFOB", "EQUP", "FSTP", "IDLE", "IDLM", "INNR", "IPCT", "LAYR", "LCRT", "LCTN", "LENS",
                    "LSCR", "MATT", "OVIS", "PHZD", "PKIN", "REGN", "RFGP", "SOUN", "SPGD", "STAG", "TRNS", "VTYP", "WATR", "WTHR", "ZOOM", "ENCH", "SPEL", "DEBR", "IMAD", "LGTM",
                ]),
            ),
            _ => (Vec::new(), sigs(&[])),
        };
        // `TRANSLATE_EXTRA_EXCLUDE=VTYP,IMAD` re-skips widened signatures, to separate a widening's id shift.
        exclude.extend(std::env::var("TRANSLATE_EXTRA_EXCLUDE").unwrap_or_default().split(',').filter(|s| s.len() == 4).map(|s| <[u8; 4]>::try_from(s.as_bytes()).unwrap()));
        let inputs = Inputs {
            root: dumps.join(pair),
            fo4_data: PathBuf::from(env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data")),
            extracted: PathBuf::from(env_or("TRANSLATE_EXTRACTED", concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted"))),
            exclude,
        };
        let mut texts = Vec::new();
        for &n in &threads {
            let started = std::time::Instant::now();
            let text = whole_plugin_gate(&inputs, n, &widened).unwrap().text();
            println!("({:.0} s)\n{text}", started.elapsed().as_secs_f64());
            if let Ok(dir) = std::env::var("TRANSLATE_GATE_OUT") {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(Path::new(&dir).join(format!("whole-{pair}-w{n}.txt")), &text).unwrap();
            }
            texts.push(text.lines().skip(1).filter(|l| !l.contains("timing:")).collect::<Vec<_>>().join("\n"));
        }
        assert!(texts.windows(2).all(|w| w[0] == w[1]), "{pair}: worker counts disagree");
    }
}
