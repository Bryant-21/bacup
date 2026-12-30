mod unified_common;

use conversion_native::game::Game;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use unified_common::RecordingSink;
use bacup_driver::model::models::PluginPortRequest;
use bacup_driver::model::models::ConversionContext;
use bacup_driver::unified::context::UnifiedCtx;
use bacup_driver::unified::record::scripts::*;
use conversion_native::{script_headers, script_patches};

const TRIGGER_SCRIPT: &str = "B21:StoryEventOnTriggerEnter";

fn ctx(mod_path: &Path) -> UnifiedCtx {
    let conversion = ConversionContext {
        source_game: "fo76".into(),
        target_game: "fo4".into(),
        mod_path: mod_path.to_path_buf(),
        output_plugin_name: "Output.esm".into(),
        ..Default::default()
    };
    UnifiedCtx::new(conversion, PathBuf::new())
}

fn manifest_names() -> Vec<String> {
    script_patches::additions("fo76", "fo4")
}

fn addition_dir() -> PathBuf {
    resources_root().join("script_additions")
}

fn psc_files(root: &Path) -> Vec<PathBuf> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "psc"))
        .map(|e| e.into_path())
        .collect()
}

#[test]
fn addition_discovery_is_pair_scoped_and_namespace_correct() {
    let names = manifest_names();
    assert!(!names.is_empty());
    let found = script_addition_sources(&addition_dir(), "FO76", "FO4");
    let keys: BTreeSet<_> = found.iter().map(|(key, _)| key.clone()).collect();
    assert_eq!(keys, names.iter().map(|n| script_key(n)).collect::<BTreeSet<_>>());
    for name in &names {
        let (_, (found_name, path)) = found.iter().find(|(key, _)| *key == script_key(name)).unwrap();
        assert_eq!(found_name, name);
        assert_eq!(
            path.strip_prefix(addition_dir().join("fo76_fo4")).unwrap(),
            script_relative_path(name, "psc")
        );
    }
    assert!(script_addition_sources(&addition_dir(), "skyrimse", "fo4").is_empty());
    assert!(script_addition_sources(&addition_dir(), "fnv", "fo4").is_empty());
    assert!(script_addition_sources(&addition_dir(), "fo3", "fo4").is_empty());
}

#[test]
fn required_additions_are_exact_and_pair_scoped() {
    for name in manifest_names() {
        assert!(requires_script_addition(&name, "FO76", "FO4"), "{name}");
    }
    assert!(!requires_script_addition("B21:Unrelated", "fo76", "fo4"));
    assert!(!requires_script_addition(TRIGGER_SCRIPT, "skyrimse", "fo4"));
}

#[test]
fn every_pair_scoped_addition_source_is_registered() {
    let pair_root = addition_dir().join("fo76_fo4");
    let registered: BTreeSet<_> = manifest_names().iter().map(|n| script_key(n)).collect();
    let on_disk: BTreeSet<_> = psc_files(&pair_root)
        .iter()
        .map(|path| {
            let relative = path.strip_prefix(&pair_root).unwrap().with_extension("");
            script_key(&relative.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join(":"))
        })
        .collect();
    assert_eq!(on_disk.difference(&registered).count(), 0, "unregistered: {:?}", on_disk.difference(&registered));
}

#[test]
fn addition_install_uses_namespace_path_and_validates_declaration() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source").join("B21").join("TargetOnly.psc");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, "Scriptname B21:TargetOnly extends ObjectReference\n").unwrap();
    let mod_path = tmp.path().join("mod");

    let installed = install_script_addition(&mod_path, "B21:TargetOnly", &source).unwrap();
    assert_eq!(installed, mod_path.join("Scripts").join("Source").join("User").join("B21").join("TargetOnly.psc"));
    // the conversion writes native newlines (CRLF on Windows)
    assert_eq!(
        std::fs::read_to_string(&installed).unwrap().replace("\r\n", "\n"),
        std::fs::read_to_string(&source).unwrap()
    );

    std::fs::write(&source, "Scriptname B21:Wrong\n").unwrap();
    let err = install_script_addition(&mod_path, "B21:TargetOnly", &source).unwrap_err();
    assert!(err.message().contains("declares B21:Wrong, expected B21:TargetOnly"), "{}", err.message());
}

#[test]
fn every_script_patch_merges_cleanly() {
    let root = resources_root().join("script_patches");
    let patches = psc_files(&root);
    assert!(patches.len() > 1000, "{} patches", patches.len());
    let mut problems = Vec::new();
    for path in &patches {
        let relative = path.strip_prefix(&root).unwrap().display().to_string();
        let patch = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        if patch.lines().any(|l| l.trim_start().to_lowercase().starts_with("scriptname")) {
            problems.push(format!("{relative}: declares Scriptname"));
            continue;
        }
        let members = match iter_top_level_papyrus_members(&patch) {
            Ok(members) => members,
            Err(err) => {
                problems.push(format!("{relative}: {}", err.message()));
                continue;
            }
        };
        if members.len() != members.iter().collect::<BTreeSet<_>>().len() {
            problems.push(format!("{relative}: duplicate top-level member"));
            continue;
        }
        let renames = state_rename_directives(&patch).unwrap();
        let rename_sources: BTreeSet<_> = renames.iter().map(|(old, _)| old.to_lowercase()).collect();
        let states: BTreeSet<_> = patch
            .lines()
            .filter_map(|line| {
                let words: Vec<_> = line.split_whitespace().collect();
                let rest = match words.as_slice() {
                    [auto, state, name, ..] if auto.eq_ignore_ascii_case("auto") && state.eq_ignore_ascii_case("state") => name,
                    [state, name, ..] if state.eq_ignore_ascii_case("state") => name,
                    _ => return None,
                };
                Some(rest.to_lowercase())
            })
            .filter(|name| !rename_sources.contains(name))
            .collect();
        let mut skeleton = String::from("Scriptname Synthetic extends ObjectReference\n");
        rename_sources.iter().for_each(|name| skeleton.push_str(&format!("Auto State {name}\nEndState\n")));
        states.iter().for_each(|name| skeleton.push_str(&format!("State {name}\nEndState\n")));
        match merge_script_method_patches(&skeleton, &patch) {
            Err(err) => problems.push(format!("{relative}: {}", err.message())),
            Ok(merged) => {
                if merge_script_method_patches(&merged, &patch).as_deref().ok() != Some(merged.as_str()) {
                    problems.push(format!("{relative}: merge is not idempotent"));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn top_level_members_exclude_state_members() {
    let patch = "Event OnInit()\nEndEvent\nState Busy\nEvent OnHit()\nEndEvent\nEndState\nInt Function Count()\nReturn 1\nEndFunction\n";
    let members = iter_top_level_papyrus_members(patch).unwrap();
    let names: Vec<_> = members.iter().map(|(_, name)| name.to_lowercase()).collect();
    assert_eq!(names, ["oninit", "count"]);
    assert!(state_rename_directives("; @state-rename Old New\nState Old\nEndState\n").unwrap() == [("Old".into(), "New".into())]);
}

#[test]
fn compile_repairs_reapply_state_renames_without_accepting_conflicting_states() {
    let skeleton = "Scriptname Demo extends ObjectReference\nAuto State Default\nEvent OnLoad()\nGoToState(\"Default\")\nEndEvent\nEndState\n";
    let patch = "; @state-rename Default Operational\n";
    let merged = merge_script_method_patches(skeleton, patch).unwrap();
    assert_eq!(merge_script_method_patches(&merged, patch).unwrap(), merged);
    assert!(merged.contains("Auto State Operational"));
    assert!(merged.contains("GoToState(\"Operational\")"));
    assert!(merge_script_method_patches("Scriptname Demo\n", patch).is_err());
    assert!(merge_script_method_patches(&format!("{skeleton}State Operational\nEndState\n"), patch).is_err());
    assert!(merge_script_method_patches("Scriptname Demo\nState Operational\nEndState\nState Operational\nEndState\n", patch).is_err());
}

#[test]
fn compile_repairs_restore_wayward_custom_event_declarations_once() {
    let script = "WL029_WaywardStateChangeManagerScript";
    let source = format!("Scriptname {script} extends ObjectReference\nCustomEvent SetWaywardState\nFunction Notify()\nSendCustomEvent(\"SetWaywardState\")\nEndFunction\n");
    let augmented = augment_fo76_to_fo4_script_skeleton(script, &source).unwrap();
    assert_eq!(augmented.matches("CustomEvent SetWaywardState\n").count(), 1);
    assert_eq!(augmented.matches("CustomEvent SetWaywardObjectGroupState\n").count(), 1);
    assert!(augmented.contains("SendCustomEvent(\"SetWaywardState\")"));
    assert_eq!(augment_fo76_to_fo4_script_skeleton(script, &augmented).unwrap(), augmented);
    assert_eq!(augment_fo76_to_fo4_script_skeleton("Other", &source).unwrap(), source);
}

#[test]
fn corpus_needs_every_anchor_type_and_first_viable_root_wins() {
    let tmp = tempfile::tempdir().unwrap();
    let corpus = |dir: &str, names: &[&str]| {
        let scripts = tmp.path().join(dir).join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        names.iter().for_each(|n| std::fs::write(scripts.join(format!("{n}.pex")), b"pex").unwrap());
        scripts
    };
    assert_eq!(script_headers::find_pex_corpus(&[corpus("empty", &[])]), None);
    assert_eq!(script_headers::find_pex_corpus(&[corpus("partial", &["ScriptObject", "Form"])]), None);
    // An install's loose F4SE scripts carry the base anchors but not the vanilla universe.
    let f4se = corpus("f4se", &["ScriptObject", "Form", "ObjectReference", "Actor", "Game"]);
    let good = corpus("ext", &["ScriptObject", "Form", "ObjectReference", "Debug"]);
    assert_eq!(script_headers::find_pex_corpus(&[tmp.path().join("missing"), f4se, good.clone()]), Some(good));
}

#[test]
fn generated_outputs_are_removed_from_both_trees() {
    let tmp = tempfile::tempdir().unwrap();
    let psc = tmp.path().join("Scripts/Source/User/B21/Thing.psc");
    let pex = tmp.path().join("data/Scripts/B21/Thing.pex");
    for path in [&psc, &pex] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }
    assert!(remove_generated_script_outputs(tmp.path(), "B21:Thing").is_empty());
    assert!(!psc.exists() && !pex.exists());
    assert!(remove_generated_script_outputs(tmp.path(), "B21:Thing").is_empty());
}

/// The scripts a BACUP copy at `root` brings for Fallout 76.
fn script_libraries(root: &Path) -> PathBuf {
    std::fs::create_dir_all(root.join("mods/B21_TalesFromAppalachia/data/Scripts")).unwrap();
    let library = root.join("mods/fusion-papyrus-fo4/Scripts/Source/User/Fusion/FO76.psc");
    std::fs::create_dir_all(library.parent().unwrap()).unwrap();
    std::fs::write(&library, "Scriptname Fusion:FO76 Native Hidden\n").unwrap();
    library
}

#[test]
fn an_incomplete_bacup_copy_is_named_before_the_scripts_convert() {
    const LIBRARY: &str = "mods/fusion-papyrus-fo4/Scripts/Source/User/Fusion/FO76.psc";
    let tmp = tempfile::tempdir().unwrap();
    let library = script_libraries(tmp.path());
    let exe = tmp.path().join("BACUP.exe");
    let missing = |source: &str, target: &str| missing_script_libraries(source, target, &[&exe]);
    assert!(missing("fo76", "fo4").is_empty());
    assert_eq!(missing("starfield", "fo4"), ["mods/B21_ToTheStars/data/Scripts"]);
    assert!(missing("fo4", "starfield").is_empty());

    for damaged in [&b""[..], &[0; 64], b"\xff\xfe"] {
        std::fs::write(&library, damaged).unwrap();
        assert_eq!(missing("fo76", "fo4"), [LIBRARY], "{damaged:?}");
    }
    std::fs::remove_dir_all(tmp.path().join("mods")).unwrap();
    assert_eq!(missing("fo76", "fo4"), ["mods/B21_TalesFromAppalachia/data/Scripts", LIBRARY]);
}

// Owned-run path on an empty output plugin: the native phase runs, finds no references and reports every functional patch as undelivered.
#[test]
fn convert_scripts_on_an_empty_plugin_reports_undelivered_patches() {
    let tmp = tempfile::tempdir().unwrap();
    script_libraries(tmp.path());
    let mut request = PluginPortRequest::new(Game::Fo76, Game::Fo4, Vec::new(), tmp.path().join("out"));
    request.diagnostics_root = Some(tmp.path().join("diag"));
    request.source_data_dir = Some(tmp.path().join("source"));
    let err = run_convert_scripts_phase(&ctx(&tmp.path().join("mod")), &RecordingSink::default(), &request).unwrap_err();
    assert!(err.message().contains("functional Papyrus patch delivery failed"), "{}", err.message());
}

// Regen fails on a single patch that does not compile. Needs a converted SeventySix script tree
// (B21_SEVENTYSIX_SCRIPTS = <mod>/Scripts/Source/User) and FO4_DIR for Data/Scripts/Source/Base.
#[test]
#[ignore = "needs a converted SeventySix script tree and FO4_DIR"]
fn every_script_patch_compiles_against_seventysix_sources() {
    let user = PathBuf::from(std::env::var("B21_SEVENTYSIX_SCRIPTS").expect("B21_SEVENTYSIX_SCRIPTS"));
    let base = PathBuf::from(std::env::var("FO4_DIR").expect("FO4_DIR")).join("Data/Scripts/Source/Base");
    let patch_root = resources_root().join("script_patches");
    let overlay = tempfile::tempdir().unwrap();
    let mut merged = Vec::new();
    let mut problems = Vec::new();
    for path in psc_files(&patch_root) {
        let relative = path.strip_prefix(&patch_root).unwrap().to_path_buf();
        let Ok(skeleton) = std::fs::read_to_string(user.join(&relative)) else { continue };
        let name = relative.with_extension("").to_string_lossy().replace(['/', '\\'], ":");
        let skeleton = augment_fo76_to_fo4_script_skeleton(&name, &skeleton).unwrap();
        let patch = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        match merge_script_method_patches(&skeleton.trim_start_matches('\u{feff}').replace("\r\n", "\n"), &patch) {
            Ok(source) => {
                let target = overlay.path().join(&relative);
                std::fs::create_dir_all(target.parent().unwrap()).unwrap();
                std::fs::write(&target, &source).unwrap();
                merged.push((relative, source));
            }
            Err(err) => problems.push(format!("{}: merge: {}", relative.display(), err.message())),
        }
    }
    let additions = addition_dir().join("fo76_fo4");
    for path in psc_files(&additions) {
        let relative = path.strip_prefix(&additions).unwrap().to_path_buf();
        let source = std::fs::read_to_string(&path).unwrap();
        let target = overlay.path().join(&relative);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, &source).unwrap();
        merged.push((relative, source));
    }
    let imports = [overlay.path(), user.as_path(), base.as_path()].map(|p| p.to_string_lossy().into_owned());
    for (relative, source) in &merged {
        let result = papyrus_core::compiler::compile_source_with_path(
            source,
            &imports,
            papyrus_core::profile::Game::Fo4,
            None,
            Some(&relative.to_string_lossy()),
        );
        if !result.ok {
            problems.push(format!("{}: {:?}", relative.display(), result.diagnostics.iter().take(3).collect::<Vec<_>>()));
        }
    }
    eprintln!("compiled {} scripts, {} problems", merged.len(), problems.len());
    assert!(problems.is_empty(), "{problems:#?}");
}
