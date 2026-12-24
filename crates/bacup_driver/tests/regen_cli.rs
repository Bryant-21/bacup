//! `bacup-regen` accepts every argument with its default and rejects bad arguments with exit 2.
//! No test starts a conversion: every run fails or exits before any path is resolved.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use bacup_driver::cli::{Args, build_command, resolve_pair_args, validate_output_mode};
use serde_json::Value;

fn parse(argv: &[&str]) -> Args {
    let matches = build_command().try_get_matches_from(std::iter::once("bacup-regen").chain(argv.iter().copied())).unwrap();
    Args::from_matches(&matches)
}

fn baseline_args() -> Option<Value> {
    let dir = parity::parity_dir()?;
    let path: PathBuf = dir.join("regen/g1/regen_args.json");
    Some(serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap())
}

fn run(argv: &[&str]) -> (Option<i32>, String, String) {
    let tmp = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_bacup-regen"))
        .args(argv)
        .current_dir(tmp.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// The goldens' partial-conversion flags and record caps; `bad_arguments_exit_two` checks they are rejected.
const RETIRED_PARTIAL_DESTS: [&str; 12] = [
    "mvp",
    "melee_only",
    "fnv_quest_slice",
    "base_game_only",
    "terrain_extent_cells",
    "include_interior",
    "translate_records",
    "convert_placed_records",
    "convert_terrain",
    "exclude_record",
    "records_limit",
    "memory_budget_probe",
];

#[test]
fn every_baseline_argument_exists_with_the_same_default() {
    let Some(baseline) = baseline_args() else {
        eprintln!("skipped: MK_PARITY_DIR is not set");
        return;
    };
    let cmd = build_command();
    let defaults = serde_json::to_value(parse(&[])).unwrap();
    let options = baseline["runtime_options"].as_array().unwrap();
    assert_eq!(baseline["ast_literal_flag_count"], 67);

    let mut dests = BTreeSet::new();
    for option in options {
        let dest = option["dest"].as_str().unwrap();
        if dest == "help" || RETIRED_PARTIAL_DESTS.contains(&dest) {
            continue;
        }
        dests.insert(dest.to_owned());
        for flag in option["flags"].as_array().unwrap() {
            let name = flag.as_str().unwrap().trim_start_matches("--");
            let found = cmd.get_arguments().find(|arg| {
                arg.get_long() == Some(name) || arg.get_all_aliases().is_some_and(|aliases| aliases.contains(&name))
            });
            let arg = found.unwrap_or_else(|| panic!("--{name} is missing"));
            let takes_value = arg.get_action().takes_values();
            let kind = option["kind"].as_str().unwrap();
            assert_eq!(takes_value, !(kind.contains("StoreTrue") || kind.contains("StoreFalse") || kind.contains("BooleanOptional")), "--{name} ({kind})");
        }
        let expected = match (&option["default"], dest) {
            (other, _) => other.clone(),
        };
        assert_eq!(defaults[dest], expected, "default of {dest}");
        if let Some(choices) = option["choices"].as_array() {
            let arg = cmd.get_arguments().find(|a| a.get_id() == dest).unwrap();
            let mut got: Vec<String> = arg.get_possible_values().iter().map(|v| v.get_name().to_owned()).collect();
            // The CLI rejects `--lod-mode convert`, which the goldens still list.
            let mut want: Vec<String> =
                choices.iter().map(|c| c.as_str().unwrap().to_owned()).filter(|c| !(dest == "lod_mode" && c == "convert")).collect();
            got.sort();
            want.sort();
            assert_eq!(got, want, "choices of {dest}");
        }
    }
    // Dests the goldens do not have: the opt-in land cache, the fingerprint cache switches, GPU previs occupancy.
    let added = ["write_land_cache", "cache", "verify_cache", "remove_stale_outputs", "previs_gpu", "records_and_land"];
    let ours: BTreeSet<String> =
        defaults.as_object().unwrap().keys().filter(|dest| !added.contains(&dest.as_str())).cloned().collect();
    assert_eq!(ours, dests, "the namespace has exactly the goldens' dests");
}

#[test]
fn argparse_toggles_keep_last_wins_semantics() {
    assert!(parse(&[]).build_precombines);
    assert!(!parse(&["--no-precombines"]).build_precombines);
    assert!(parse(&["--no-build-precombines", "--build-precombines"]).build_precombines);
    assert!(!parse(&["--previs", "--no-generate-previs"]).generate_previs);
    assert_eq!(parse(&["--emit-btd4"]).emit_btd4, Some(true));
    assert_eq!(parse(&["--emit-btd4", "--no-emit-btd4"]).emit_btd4, Some(false));
    assert!(!parse(&["--no-export-yaml"]).export_yaml);
    assert!(parse(&["--no-export-yaml", "--export-yaml"]).export_yaml);
    assert!(parse(&[]).serialize_tracks);
    assert!(!parse(&["--concurrent-tracks"]).serialize_tracks);
    assert!(parse(&["--concurrent-tracks", "--serialize-tracks"]).serialize_tracks);
    assert!(!parse(&["--no-nifs"]).convert_nifs);
    assert!(parse(&["--generate-anim-data"]).generate_anim_text_data);
    assert_eq!(parse(&["--drop-trace"]).drop_trace.as_deref(), Some("1"));
    assert_eq!(parse(&["--drop-trace", "FACT:VENC"]).drop_trace.as_deref(), Some("FACT:VENC"));
    assert_eq!(parse(&["--max-asset-failures", "-1"]).max_asset_failures, Some(-1));
    assert_eq!(parse(&["--lod-mo", "none"]).lod_mode.as_str(), "none");
    assert!(!parse(&[]).records_and_land);
    let args = parse(&["--records-and-land"]);
    assert!(args.records_and_land && !args.records_only);
    assert_eq!(validate_output_mode(&args), Ok(()));
}

#[test]
fn pair_rules_follow_the_baseline() {
    for (pair, mod_name) in [("fnv:fo4", "FNV"), ("fo3:fo4", "FO3")] {
        let mut args = parse(&["--pair", pair]);
        resolve_pair_args(&mut args).unwrap();
        assert_eq!(args.lod_mode.as_str(), "generate");
        assert_eq!(args.mod_name.as_deref(), Some(mod_name));
    }

    let mut args = parse(&["--pair", "fnv:fo4", "--lod-mode", "hybrid"]);
    assert!(resolve_pair_args(&mut args).unwrap_err().contains("supports only --lod-mode generate or none"));

    assert!(resolve_pair_args(&mut parse(&["--pair", "starfield:fo4"])).is_ok());

    let mut args = parse(&["--pair", "fo76:fo4"]);
    resolve_pair_args(&mut args).unwrap();
    assert_eq!(args.lod_mode.as_str(), "hybrid-atlas");
    assert_eq!(validate_output_mode(&args), Ok(()));
    assert!(validate_output_mode(&parse(&["--replace-fo4-materials"])).unwrap_err().contains("requires --native-assets"));
}

#[test]
fn bad_arguments_exit_two() {
    for argv in [
        &["--no-such-flag"][..],
        &["--pair", "nope:fo4"],
        &["--workers", "0"],
        &["--lod-mode", "bogus"],
        &["--deploy", "--undeploy"],
        &["--melee-only"],
        &["--mvp"],
        &["--fnv-quest-slice"],
        &["--base-game-only"],
        &["--no-include-interior"],
        &["--terrain-extent-cells", "4"],
        &["--exclude-record", "WEAP"],
        &["--no-translate-records"],
        &["--no-placed-records"],
        &["--no-terrain"],
        &["--records-limit", "5"],
        &["--memory-budget-probe"],
        &["--clear-assets"],
        &["--scripts-only", "--deploy"],
        &["--archive-max-size-gb", "0"],
        &["--stream-archives", "--pack-only"],
        &["--records-and-land", "--records-only"],
        &["--records-and-land", "--re-use-land"],
        &["--records-and-land", "--write-land-cache"],
        &["--records-and-land", "--deploy"],
        &["--records-and-land", "--previs-only"],
        // A --pair list must put a dependency first and takes no single-pair option.
        &["--pair", "fo3:fo4,fnv:fo4"],
        &["--pair", "legends", "--mod-name", "X"],
    ] {
        let (code, _, stderr) = run(argv);
        assert_eq!(code, Some(2), "{argv:?}: {stderr}");
        assert!(stderr.contains("error"), "{argv:?}: {stderr}");
    }
}

#[test]
fn env_paths_prefer_the_process_environment_then_dot_env() {
    use bacup_driver::cli::{read_env_path, source_data_dir};
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join(".env"),
        "# B9_T_COMMENT=ignored\n\n B9_T_PLAIN = x\nB9_T_PLAIN=  plain/dir  \nB9_T_DQ=\"C:/Games/Fallout 4\"\nB9_T_SQ='single'\nB9_T_EMPTY=\"\"\nB9_T_BOTH=from_file\nB9_T_PREFIXED=1\n",
    )
    .unwrap();
    // SAFETY: these names are private to this test.
    unsafe {
        std::env::set_var("B9_T_BOTH", "from_env");
        std::env::set_var("B9_T_BLANK", "   ");
    }
    let get = |name: &str| read_env_path(root.path(), name);
    assert_eq!(get("B9_T_BOTH"), Some(PathBuf::from("from_env")));
    assert_eq!(get("B9_T_PLAIN"), Some(PathBuf::from("plain/dir")));
    assert_eq!(get("B9_T_DQ"), Some(PathBuf::from("C:/Games/Fallout 4")));
    assert_eq!(get("B9_T_SQ"), Some(PathBuf::from("single")));
    assert_eq!(get("B9_T_EMPTY"), None);
    assert_eq!(get("B9_T_COMMENT"), None);
    assert_eq!(get("B9_T_MISSING"), None);
    assert_eq!(get("B9_T_PRE"), None, "a name is a whole key, not a prefix");
    assert_eq!(get("B9_T_BLANK"), None, "a blank variable falls through to a missing .env entry");
    assert_eq!(read_env_path(&root.path().join("nowhere"), "B9_T_PLAIN").map(|_| ()), None);

    let pair = bacup_driver::model::source_pairs::get_pair(bacup_driver::api::PairId::Fo76Fo4);
    let clean = tempfile::tempdir().unwrap();
    std::fs::write(clean.path().join(".env"), format!("{}=D:/Games/SeventySix\n", pair.source_dir_env)).unwrap();
    if std::env::var_os(pair.source_data_env).is_none() && std::env::var_os(pair.source_dir_env).is_none() {
        assert_eq!(source_data_dir(clean.path(), pair), Some(PathBuf::from("D:/Games/SeventySix").join("Data")));
        std::fs::write(clean.path().join(".env"), format!("{}=E:/Data\n", pair.source_data_env)).unwrap();
        assert_eq!(source_data_dir(clean.path(), pair), Some(PathBuf::from("E:/Data")));
        assert_eq!(source_data_dir(root.path(), pair), None);
    }
}

#[test]
fn run_logs_dir_is_unique_per_call() {
    use bacup_driver::cli::create_run_logs_dir;
    let root = tempfile::tempdir().unwrap();
    let pid = std::process::id();
    let stamp = || chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let base = root.path().join("mods").join("Mod").join("logs");

    let before = stamp();
    std::fs::create_dir_all(base.join(format!("{before}-pid{pid}")).join("logs")).unwrap();
    let dir = create_run_logs_dir(root.path(), "Mod").unwrap();
    assert!(dir.is_dir() && dir.file_name().unwrap() == "logs");
    let name = dir.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    if stamp() == before {
        assert_eq!(name, format!("{before}-pid{pid}-1"));
        let next = create_run_logs_dir(root.path(), "Mod").unwrap();
        if stamp() == before {
            assert_eq!(next.parent().unwrap().file_name().unwrap().to_string_lossy(), format!("{before}-pid{pid}-2"));
        }
    } else {
        assert!(name.contains(&format!("-pid{pid}")));
    }
    assert_eq!(dir.parent().unwrap().parent().unwrap(), base);
}
