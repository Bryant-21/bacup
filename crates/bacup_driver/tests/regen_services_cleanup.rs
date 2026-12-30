mod regen_common;

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use regen_common::{parity_dir, temp_root, write_file};
use bacup_driver::PairId;
use bacup_driver::model::upgrade_manifest::{ManifestError, bundled_upgrade_manifest};
use bacup_driver::services::CleanupTarget;
use bacup_driver::services_impl::cleanup::{
    CleanupRoots, delete_with, discover_targets, elevated_launch_command, measure_targets, restart_with,
};
use bacup_driver::services_impl::notes::{changelog_from, known_issues_from};
use serde_json::{Value, json};

fn golden_cases(function: &str) -> Option<Vec<Value>> {
    let path = parity_dir()?.join("b8/cases/services").join(format!("{function}.json"));
    let golden: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some(golden["cases"].as_array().expect("cases").clone())
}

/// Every output key of ours must equal the golden's (the golden also records the case inputs).
fn assert_case(function: &str, golden: &Value, actual: Value) {
    for (key, value) in actual.as_object().expect("actual object").iter().filter(|(k, _)| golden.get(k.as_str()).is_some()) {
        assert_eq!(&golden[key], value, "{function}/{}: {key}", golden["case"]);
    }
}

fn pair_of(case: &Value) -> PairId {
    case["pair"].as_str().expect("pair").parse().expect("pair id")
}

#[test]
fn changelog_matches_golden() {
    let Some(cases) = golden_cases("changelog") else { return };
    for case in &cases {
        let entries = match case.get("pair") {
            Some(_) => changelog_from(bundled_upgrade_manifest(), pair_of(case)),
            None => changelog_from(Err(ManifestError::Invalid("gone".into())), PairId::Fo76Fo4),
        };
        let entries: Vec<Value> = entries.iter().map(|e| json!({"id": e.id, "current": e.current, "notes": e.notes})).collect();
        assert_case("changelog", case, json!({"entries": entries}));
    }
    println!("changelog: {} cases", cases.len());
}

#[test]
fn known_issues_matches_golden() {
    let Some(cases) = golden_cases("known_issues") else { return };
    for case in &cases {
        let issues = match case.get("pair") {
            Some(_) => known_issues_from(bundled_upgrade_manifest(), pair_of(case)),
            None => known_issues_from(Err(ManifestError::Invalid("gone".into())), PairId::Fo76Fo4),
        };
        assert_case("known_issues", case, json!({"issues": issues}));
    }
    println!("known_issues: {} cases", cases.len());
}

fn put(path: &Path, bytes: usize) {
    write_file(path.parent().unwrap(), path.file_name().unwrap().to_str().unwrap(), &vec![b'x'; bytes]);
}

const DEFAULT_TEMP: [&str; 6] = ["bacup-run1", "bacup_old", "hkxunpack_x", "weapon_combo_9", "behavior_render_1", "other"];

#[derive(Clone, Copy)]
struct Seed {
    fo4: bool,
    geo: bool,
    vis: bool,
    legacy: bool,
}

const FULL: Seed = Seed { fo4: true, geo: true, vis: true, legacy: true };

fn seed(root: &Path, kind: Seed, temp: &[&str]) -> PathBuf {
    let base = root.join("w");
    if kind.fo4 {
        put(&base.join("fo4x/a.nif"), 100);
        put(&base.join("fo4x/sub/b.nif"), 200);
    }
    if kind.geo {
        put(&base.join("fo76x/GeoExporter/g.dat"), 300);
    }
    if kind.vis {
        put(&base.join("fo76x/VIS/v.dat"), 400);
    }
    put(&base.join("fo76x/Meshes/m.nif"), 50);
    for name in temp {
        put(&base.join("temp").join(name).join("f.bin"), 10 + name.len());
    }
    put(&base.join("temp/bacup-file-not-dir"), 5);
    if kind.legacy {
        put(&base.join("legacy/cache.sqlite"), 600);
    }
    base
}

fn roots(root: &Path, base: &Path) -> CleanupRoots {
    CleanupRoots {
        fo4_extracted_dir: Some(base.join("fo4x")),
        fo76_extracted_dir: Some(base.join("fo76x")),
        forbidden_roots: vec![root.join("app"), root.join("home")],
        game_roots: vec![root.join("game")],
        temp_root: base.join("temp"),
        legacy_local_data_root: base.join("legacy"),
        ..Default::default()
    }
}

fn token(root: &Path, path: &Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    text.replacen(&root.display().to_string().replace('\\', "/"), "<ROOT>", 1)
}

fn targets_json(root: &Path, targets: &[CleanupTarget]) -> Value {
    let rows: Vec<Value> = targets
        .iter()
        .map(|t| {
            let paths: Vec<String> = t.paths.iter().map(|p| token(root, p)).collect();
            json!({"key": t.key, "label": t.label, "detail": t.detail, "paths": paths, "bytes": t.bytes})
        })
        .collect();
    json!(rows)
}

fn keys(targets: &[CleanupTarget]) -> Value {
    json!(targets.iter().map(|t| t.key.as_str()).collect::<Vec<_>>())
}

fn canonical_root() -> (tempfile::TempDir, PathBuf) {
    let dir = temp_root();
    let path = std::fs::canonicalize(dir.path()).expect("canonical");
    let text = path.display().to_string();
    let path = PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text));
    (dir, path)
}

fn tree(base: &Path) -> Value {
    let mut rows: Vec<(String, u64)> = walkdir::WalkDir::new(base)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| (e.path().strip_prefix(base).unwrap().display().to_string().replace('\\', "/"), e.metadata().unwrap().len()))
        .collect();
    rows.sort_by_key(|(rel, _)| rel.to_lowercase());
    json!(rows)
}

#[test]
fn cleanup_offers_only_what_a_conversion_left_behind() {
    let (_guard, root) = canonical_root();
    let (mods, install) = (root.join("game/BACUP/mods"), root.join("game/Data"));
    for file in [
        "game/BACUP/mods/SeventySix/data/a.nif",
        "game/BACUP/mods/bacup-pack-preflight-x1/merge/m.esm",
        "game/BACUP/mods/SeventySix.bacup-removing-1/b.nif",
        "game/BACUP/mods/MyOwnMod/c.nif",
        "game/BACUP/logs/conversion/SeventySix/run/r.json",
        "game/Data/SeventySix - Main.ba2.spill",
        "game/Data/SeventySix - Textures.ba2.tmp",
        "game/Data/SeventySix - Main.ba2",
        "game/Data/Other - Main.ba2.tmp",
    ] {
        put(&root.join(file), 10);
    }
    let targets = discover_targets(&CleanupRoots {
        forbidden_roots: vec![root.join("game/BACUP")],
        game_roots: vec![root.join("game")],
        temp_root: root.join("none"),
        legacy_local_data_root: root.join("none2"),
        work_dirs: vec![mods.join("SeventySix")],
        install_dirs: vec![(install.clone(), "SeventySix".into())],
        run_logs_dir: Some(root.join("game/BACUP/logs/conversion")),
        ..Default::default()
    });
    assert_eq!(keys(&targets), json!(["work_SeventySix", "abandoned_files", "run_logs"]));
    assert_eq!(targets[0].paths, [mods.join("SeventySix")]);
    assert_eq!(
        targets[1].paths,
        [
            mods.join("SeventySix.bacup-removing-1"),
            mods.join("bacup-pack-preflight-x1"),
            install.join("SeventySix - Main.ba2.spill"),
            install.join("SeventySix - Textures.ba2.tmp"),
        ]
    );
}

#[test]
fn cleanup_discover_matches_golden() {
    let Some(cases) = golden_cases("cleanup_discover") else { return };
    let seeds: [(&str, Seed, &[&str]); 6] = [
        ("all_targets", FULL, &DEFAULT_TEMP),
        ("no_fo4_extracted", Seed { fo4: false, ..FULL }, &DEFAULT_TEMP),
        ("no_geo_no_vis", Seed { geo: false, vis: false, ..FULL }, &DEFAULT_TEMP),
        ("no_temp_dirs", FULL, &[]),
        ("no_legacy", Seed { legacy: false, ..FULL }, &DEFAULT_TEMP),
        ("empty", Seed { fo4: false, geo: false, vis: false, legacy: false }, &[]),
    ];
    let mut seen = 0;
    for (name, kind, temp) in seeds {
        let (_guard, root) = canonical_root();
        let base = seed(&root, kind, temp);
        let mut config = roots(&root, &base);
        if !kind.fo4 {
            config.fo4_extracted_dir = None;
        }
        let targets = measure_targets(discover_targets(&config));
        let golden = cases.iter().find(|c| c["case"] == name).expect("golden case");
        assert_case("cleanup_discover", golden, json!({"targets": targets_json(&root, &targets)}));
        seen += 1;
    }

    let (_guard, root) = canonical_root();
    let base = seed(&root, FULL, &DEFAULT_TEMP);
    put(&base.join("fo76x/geoexporter2/x"), 1);
    type Tweak = Box<dyn Fn(&mut CleanupRoots)>;
    let variants: [(&str, Tweak); 5] = [
        ("fo4_extracted_is_forbidden_root", Box::new(|c| c.forbidden_roots = vec![c.fo4_extracted_dir.clone().unwrap()])),
        ("everything_inside_a_game_root", Box::new(|c| (c.forbidden_roots, c.game_roots) = (vec![], vec![c.temp_root.parent().unwrap().to_path_buf()]))),
        ("game_root_inside_fo4_extracted", Box::new(|c| (c.forbidden_roots, c.game_roots) = (vec![], vec![c.fo4_extracted_dir.clone().unwrap().join("sub")]))),
        ("temp_root_protected_by_forbidden", Box::new(|c| (c.forbidden_roots, c.game_roots) = (vec![c.temp_root.clone()], vec![]))),
        ("paths_that_do_not_exist", Box::new(|c| {
            let (root, _) = (c.temp_root.parent().unwrap().to_path_buf(), ());
            *c = CleanupRoots {
                fo4_extracted_dir: Some(root.join("missing")),
                fo76_extracted_dir: Some(root.join("missing2")),
                temp_root: root.join("nothere"),
                legacy_local_data_root: root.join("nothere2"),
                ..Default::default()
            };
        })),
    ];
    for (name, tweak) in variants {
        let mut config = roots(&root, &base);
        if name != "fo4_extracted_is_forbidden_root" {
            config.forbidden_roots.clear();
            config.game_roots.clear();
        }
        tweak(&mut config);
        let golden = cases.iter().find(|c| c["case"] == name).expect("golden case");
        assert_case("cleanup_discover", golden, json!({"keys": keys(&discover_targets(&config))}));
        seen += 1;
    }
    assert_eq!(seen, cases.len());
    println!("cleanup_discover: {seen} cases");
}

#[test]
fn cleanup_delete_matches_golden() {
    let Some(cases) = golden_cases("cleanup_delete") else { return };
    let golden = |name: &str| cases.iter().find(|c| c["case"] == name).expect("golden case").clone();
    let (_guard, root) = canonical_root();
    let base = seed(&root, FULL, &DEFAULT_TEMP);
    put(&base.join("fo76x/geoexporter2/x"), 1);
    let base2 = seed(&root, FULL, &["bacup-a", "bacup-b"]);
    let config = roots(&root, &base2);
    let targets = measure_targets(discover_targets(&config));
    let native = |path: &Path| conversion_native::filesystem::remove_path(&std::path::absolute(path)?);
    let result_json = |r: &bacup_driver::services::CleanupResult, extra: Value| {
        let mut out = json!({
            "deleted_keys": r.deleted_keys,
            "removed_paths": r.removed.iter().map(|p| token(&root, Path::new(p))).collect::<Vec<_>>(),
            "freed_bytes": r.freed_bytes,
            "failures": r.failures.iter().map(|f| f.replace('\\', "/").replacen(&root.display().to_string().replace('\\', "/"), "<ROOT>", 1)).collect::<Vec<_>>(),
        });
        out.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        out
    };

    let before = tree(&base2);
    let result = delete_with(&targets[..2], &native);
    assert_case("cleanup_delete", &golden("delete_two"), result_json(&result, json!({"tree_before": before, "tree_after": tree(&base2)})));
    let result = delete_with(&targets, &native);
    assert_case("cleanup_delete", &golden("delete_all_again_missing_paths_first_two"), result_json(&result, json!({"tree_after": tree(&base2)})));
    assert_case("cleanup_delete", &golden("delete_nothing"), result_json(&delete_with(&[], &native), json!({})));

    let locked = base2.join("locked");
    put(&locked.join("f.bin"), 5);
    let fake = CleanupTarget {
        key: "fake".into(),
        label: "x".into(),
        detail: "d".into(),
        paths: vec![locked, base2.join("never_existed")],
        bytes: 77,
    };
    let refuse_locked = |path: &Path| {
        if path.file_name().is_some_and(|n| n == "locked") { Err(std::io::Error::other("denied")) } else { Ok(()) }
    };
    assert_case("cleanup_delete", &golden("delete_with_one_failure"), result_json(&delete_with(&[fake], &refuse_locked), json!({})));
    let ghost = CleanupTarget { key: "ghost".into(), label: "g".into(), detail: "d".into(), paths: vec![base2.join("ghost")], bytes: 9 };
    assert_case("cleanup_delete", &golden("delete_path_that_does_not_exist"), result_json(&delete_with(&[ghost], &native), json!({})));
    println!("cleanup_delete: {} cases", cases.len());
}

#[test]
fn restart_elevated_matches_golden() {
    let Some(cases) = golden_cases("restart_elevated") else { return };
    for case in &cases {
        let calls = RefCell::new(Vec::new());
        let outcome = if case.get("argv").is_some() {
            let argv: Vec<String> = case["argv"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_owned()).collect();
            let command = elevated_launch_command(case["frozen"].as_bool().unwrap(), case["executable"].as_str().unwrap(), &argv, r"C:\Work");
            let result = case["error"].as_str().and_then(|e| e.rsplit_once('(')).map_or(42, |(_, n)| n.trim_end_matches(')').parse().unwrap());
            let record = |verb: &str, file: &str, params: &str, dir: &str, show: i32| {
                calls.borrow_mut().push(json!([null, verb, file, params, dir, show]));
                result
            };
            restart_with(command, Some(&record))
        } else {
            restart_with((String::new(), String::new(), String::new()), None)
        };
        let mut actual = json!({"error": outcome.err().map(|e| e.to_string())});
        if case.get("shell_execute_args").is_some() {
            actual["shell_execute_args"] = json!(calls.borrow().clone());
        }
        assert_case("restart_elevated", case, actual);
    }
    println!("restart_elevated: {} cases", cases.len());
}
