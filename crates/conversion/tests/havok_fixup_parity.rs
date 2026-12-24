//! Replays recorded HKX-fixup test cases against the Rust fixups in `fixups/havok/*`. Fixtures and expected values live in
//! `$MK_PARITY_DIR/b4/havok`; skips unless `MK_PARITY_DIR` is set.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use conversion_native::hkx_post::collect_behavior_clip_names::collect_behavior_clip_names;
use conversion_native::hkx_post::filter_unreferenced_behaviors::filter_unreferenced_behaviors_in_mod_path;
use conversion_native::hkx_post::fix_character_rig_path::fix_character_rig_path_in_mod_path;
use conversion_native::hkx_post::inject_animation_names::inject_animation_names_in_mod_path;
use conversion_native::hkx_post::inject_hitframe_events::inject_hitframe_events_in_mod_path;
use conversion_native::hkx_post::strip_source_game_events::strip_source_game_events_in_mod_path;
use havok_native::hkx::descriptors::DescriptorRegistry;
use havok_native::hkx::types::HkxValue;
use havok_native::hkx::{HkxFile, HkxMember, HkxObject, read_packfile, write_hkx};
use serde_json::Value;

const CONTENTS: &str = "hk_2014.1.0-r1";

fn parity_dir() -> Option<PathBuf> {
    let Ok(dir) = std::env::var("MK_PARITY_DIR") else {
        eprintln!("MK_PARITY_DIR not set; skipping");
        return None;
    };
    Some(Path::new(&dir).join("b4").join("havok"))
}

fn cases(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join("cases.json")).unwrap()).unwrap()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect()
}

fn member(name: &str, value: HkxValue) -> HkxMember {
    HkxMember { name: name.to_string(), value }
}

fn string(value: &str) -> HkxValue {
    HkxValue::String { value: value.to_string(), is_null: false }
}

fn object(class_name: &str, members: Vec<HkxMember>) -> HkxObject {
    HkxObject { name: None, offset: 0, signature: 0, class_name: class_name.to_string(), members }
}

fn write_objects(path: &Path, objects: Vec<HkxObject>) {
    let hkx = HkxFile::from_tagxml(11, CONTENTS, objects);
    let mut registry = DescriptorRegistry::for_contents_version(CONTENTS);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, write_hkx(&hkx, &mut registry)).unwrap();
}

fn write_animation(path: &Path, events: &[(f32, String)]) {
    let annotations = events
        .iter()
        .map(|(time, text)| {
            HkxValue::Object(vec![member("time", HkxValue::F32(*time)), member("text", string(text))])
        })
        .collect();
    let track = HkxValue::Object(vec![member("annotations", HkxValue::Array(annotations))]);
    write_objects(
        path,
        vec![object(
            "hkaSplineCompressedAnimation",
            vec![member("annotationTracks", HkxValue::Array(vec![track]))],
        )],
    );
}

fn animation_texts(path: &Path) -> Vec<String> {
    let hkx = read_packfile(&fs::read(path).unwrap()).unwrap();
    let mut texts = Vec::new();
    for obj in hkx.objects() {
        for m in &obj.members {
            let HkxValue::Array(tracks) = &m.value else { continue };
            for track in tracks {
                let HkxValue::Object(tm) = track else { continue };
                for a in tm.iter().filter(|a| a.name == "annotations") {
                    let HkxValue::Array(anns) = &a.value else { continue };
                    for ann in anns {
                        if let Some(ms) = ann.as_object_members() {
                            for t in ms.iter().filter(|t| t.name == "text") {
                                if let HkxValue::String { value, .. } = &t.value {
                                    texts.push(value.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    texts
}

fn write_clip_behavior(path: &Path, clips: &[&str]) {
    let objects = clips
        .iter()
        .map(|c| object("hkbClipGenerator", vec![member("animationName", string(c))]))
        .collect();
    write_objects(path, objects);
}

fn rig_name(path: &Path) -> String {
    let hkx = read_packfile(&fs::read(path).unwrap()).unwrap();
    for obj in hkx.objects().iter().filter(|o| o.class_name == "hkbCharacterStringData") {
        for m in obj.members.iter().filter(|m| m.name == "rigName") {
            if let HkxValue::String { value, .. } = &m.value {
                return value.clone();
            }
        }
    }
    panic!("rigName not found")
}

fn asset_names(path: &Path) -> BTreeSet<String> {
    let hkx = read_packfile(&fs::read(path).unwrap()).unwrap();
    let mut names = BTreeSet::new();
    for obj in hkx.objects().iter().filter(|o| o.class_name == "hkbCharacterStringData") {
        for m in obj.members.iter().filter(|m| m.name == "animationBundleNameData") {
            let HkxValue::Array(bundles) = &m.value else { continue };
            let Some(HkxValue::Object(bundle)) = bundles.first() else { continue };
            for bm in bundle.iter().filter(|b| b.name == "assetNames") {
                if let HkxValue::Array(items) = &bm.value {
                    for item in items {
                        if let HkxValue::String { value, .. } = item {
                            names.insert(value.clone());
                        }
                    }
                }
            }
        }
    }
    names
}

#[test]
fn rig_path_fo76_sibling_is_rewritten_once() {
    let Some(dir) = parity_dir() else { return };
    let c = &cases(&dir)["rig_path"];
    let mod_dir = tempfile::tempdir().unwrap();
    let character = mod_dir.path().join("data/Meshes/UniqueBehaviors/FX/Characters/character.hkx");
    let mut hkx = read_packfile(&fs::read(dir.join("floatercharacter.hkx")).unwrap()).unwrap();
    for obj in hkx.objects_mut().iter_mut().filter(|o| o.class_name == "hkbCharacterStringData") {
        for m in obj.members.iter_mut().filter(|m| m.name == "rigName") {
            m.value = string(c["input_rig_name"].as_str().unwrap());
        }
    }
    fs::create_dir_all(character.parent().unwrap()).unwrap();
    fs::write(&character, hkx.save()).unwrap();

    let first = fix_character_rig_path_in_mod_path(mod_dir.path()).unwrap();
    assert_eq!(first.records_changed, 1);
    assert_eq!(rig_name(&character), c["expected_rig_name"].as_str().unwrap());
    let second = fix_character_rig_path_in_mod_path(mod_dir.path()).unwrap();
    assert_eq!(second.records_changed, 0);
}

#[test]
fn anim_injection_preserves_character_objects_and_sets_asset_names() {
    let Some(dir) = parity_dir() else { return };
    let c = &cases(&dir)["anim_injection"];
    let source = fs::read(dir.join("fo76_snallygastercharacter.hkx")).unwrap();
    let converted = havok_native::api::havok_convert_bytes(&source, "fo4").unwrap();

    let mod_dir = tempfile::tempdir().unwrap();
    let actor = mod_dir.path().join("data/Meshes/Actors/Snallygaster");
    let character = actor.join("Characters/snallygastercharacter.hkx");
    fs::create_dir_all(character.parent().unwrap()).unwrap();
    fs::write(&character, converted).unwrap();
    fs::create_dir_all(actor.join("Animations")).unwrap();
    let clips = strings(&c["clip_names"]);
    let clip_refs: Vec<&str> = clips.iter().map(String::as_str).collect();
    write_clip_behavior(&actor.join("Behaviors/snallygaster.hkx"), &clip_refs);

    let report = inject_animation_names_in_mod_path(mod_dir.path()).unwrap();
    assert_eq!(report.records_changed, 1);
    let hkx = read_packfile(&fs::read(&character).unwrap()).unwrap();
    assert!(!hkx.objects().is_empty());
    let expected: BTreeSet<String> = strings(&c["expected_asset_names"]).into_iter().collect();
    assert_eq!(expected.len() as u64, c["expected_injected"].as_u64().unwrap());
    assert_eq!(asset_names(&character), expected);
}

#[test]
fn hitframe_is_treated_case_insensitively() {
    let Some(dir) = parity_dir() else { return };
    let c = &cases(&dir)["hitframe"];
    let events: Vec<(f32, String)> = c["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e[0].as_f64().unwrap() as f32, e[1].as_str().unwrap().to_string()))
        .collect();
    let mod_dir = tempfile::tempdir().unwrap();
    let attack = mod_dir.path().join("data/Meshes/Actors/X/Animations/attack1.hkx");
    write_animation(&attack, &events);
    let before = fs::read(&attack).unwrap();

    let report = inject_hitframe_events_in_mod_path(mod_dir.path()).unwrap();
    assert_eq!(report.records_changed as u64, c["expected_injected"].as_u64().unwrap());
    assert_eq!(fs::read(&attack).unwrap(), before);
    assert_eq!(animation_texts(&attack), strings(&c["expected_texts"]));

    // Control: without any hitFrame the same fixture shape is patched, so the 0 above is not vacuous.
    let control = mod_dir.path().join("data/Meshes/Actors/X/Animations/attack2.hkx");
    write_animation(&control, &[(0.1, "preHitFrame".to_string())]);
    let report = inject_hitframe_events_in_mod_path(mod_dir.path()).unwrap();
    assert_eq!(report.records_changed, 1);
    assert_eq!(animation_texts(&control), ["preHitFrame", "HitFrame"]);
}

#[test]
fn strip_drops_fo76_events_and_keeps_others() {
    // Not a recorded case: exercises the same function on a real file.
    let Some(_dir) = parity_dir() else { return };
    let mod_dir = tempfile::tempdir().unwrap();
    let anim = mod_dir.path().join("data/Meshes/Actors/X/Animations/idle.hkx");
    write_animation(
        &anim,
        &[(0.1, "FO76_VaultStart".to_string()), (0.2, "HitFrame".to_string()), (0.3, "fo76_Custom".to_string())],
    );
    let report = strip_source_game_events_in_mod_path(mod_dir.path()).unwrap();
    assert_eq!(report.records_changed, 1);
    assert_eq!(animation_texts(&anim), ["HitFrame"]);
}

#[test]
fn filter_removes_exactly_the_fo76_only_names() {
    let Some(dir) = parity_dir() else { return };
    let c = &cases(&dir)["filter"];
    let mod_dir = tempfile::tempdir().unwrap();
    let behaviors = mod_dir.path().join("data/Meshes/Actors/Deathclaw/Behaviors");
    fs::create_dir_all(&behaviors).unwrap();
    let removed = strings(&c["removed_names"]);
    let kept = strings(&c["kept_names"]);
    for name in &removed {
        // The reference filename match is lowercase; vary case on disk.
        fs::write(behaviors.join(name.to_uppercase().replace(".HKX", ".hkx")), b"dummy").unwrap();
    }
    for name in &kept {
        fs::write(behaviors.join(name), b"dummy").unwrap();
    }
    let report = filter_unreferenced_behaviors_in_mod_path(mod_dir.path()).unwrap();
    assert_eq!(report.records_dropped as usize, removed.len());
    let remaining: BTreeSet<String> = fs::read_dir(&behaviors)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_lowercase())
        .collect();
    assert_eq!(remaining, kept.into_iter().collect());
}

#[test]
fn clip_names_union_skips_empty_and_unreadable() {
    let Some(dir) = parity_dir() else { return };
    let c = &cases(&dir)["clip_names"];
    let tmp = tempfile::tempdir().unwrap();
    for (file, clips) in c["clips_per_file"].as_object().unwrap() {
        let mut clips = strings(clips);
        clips.push(c["empty_name_clip"].as_str().unwrap().to_string());
        let refs: Vec<&str> = clips.iter().map(String::as_str).collect();
        write_clip_behavior(&tmp.path().join(file), &refs);
    }
    fs::write(tmp.path().join("broken.hkx"), b"garbage").unwrap();
    fs::write(tmp.path().join("notes.txt"), b"ignored").unwrap();
    let got: BTreeSet<String> = collect_behavior_clip_names(tmp.path()).into_iter().collect();
    assert_eq!(got, strings(&c["expected"]).into_iter().collect());
    assert!(collect_behavior_clip_names(&tmp.path().join("missing")).is_empty());
}
