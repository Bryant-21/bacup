use std::collections::BTreeSet;

use bacup_driver::PairId;
use bacup_driver::model::{
    family_map::resolve_upgrade_plan, source_pairs as sp, tales_config as tc, translations as tr,
    upgrade_manifest as um,
};

fn families(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn upgrade_plan_closure_labels_modt_and_unknown_family() {
    let plan = resolve_upgrade_plan(&families(&["Meshes", "Materials"])).unwrap();
    assert!(!plan.full_build && !plan.regen_terrain);
    assert!(plan.phases.convert_nifs && plan.phases.convert_npc_faces && plan.phases.convert_materials);
    assert!(plan.phases.generate_anim_text_data);
    assert!(!plan.phases.convert_textures && !plan.phases.convert_havok);
    assert!(plan.phases.convert_terrain);
    assert_eq!(plan.swap_labels, ["Materials", "Meshes", "MeshesExtra"]);

    for set in [&["Textures"][..], &[], &["ALL"]] {
        assert!(resolve_upgrade_plan(&families(set)).unwrap().phases.regenerate_modt);
    }
    assert!(resolve_upgrade_plan(&families(&["Bogus"])).is_err());
}

#[test]
fn starfield_fence_blocks_planet_records_but_not_world_records_actors_weapons_or_armor() {
    let fence = sp::required_exclude_signatures(PairId::StarfieldFo4);
    for sig in ["BIOM", "PNDT"] {
        assert!(fence.contains(sig), "{sig}");
    }
    for sig in ["FURN", "MSTT", "STAT", "CELL", "AVIF", "ENCH", "SPEL", "LSCR", "CLFM", "NPC_", "RACE", "HDPT", "BPTD", "LVLN", "CSTY", "ACHR", "WEAP", "AMMO", "PROJ", "OMOD", "COBJ", "ARMO", "ARMA"] {
        assert!(!fence.contains(sig), "{sig}");
    }
}

fn manifest_error(text: &str) -> String {
    um::parse_upgrade_manifest(text).unwrap_err().to_string()
}

#[test]
fn invalid_manifests_are_rejected() {
    let head = "current: alpha3\nversions:\n";
    assert!(manifest_error(&format!("{head}  - id: alpha3\n    families: [Meshes]\n")).contains("legacy global field"));
    let none_plus = "  - id: alpha3\n    families_by_conversion:\n      'skyrimse:fo4': [NONE, Meshes]\n";
    assert!(manifest_error(&format!("{head}{none_plus}")).contains("NONE cannot be combined"));
    let tail = "versions:\n  - id: alpha3\n    families_by_conversion:\n      'fo76:fo4': [NONE]\n";
    for (issues, wanted) in [
        ("known_issues_by_conversion:\n  'nope:fo4':\n    - x\n", "unknown conversion"),
        ("known_issues_by_conversion:\n  'fo76:fo4': x\n", "must be a list"),
        ("known_issues_by_conversion: [x]\n", "must be a mapping"),
    ] {
        assert!(manifest_error(&format!("current: alpha3\n{issues}{tail}")).contains(wanted), "{issues}");
    }
    let numeric = "current: 1.10\nversions:\n  - id: 1.10\n    families_by_conversion:\n      'fo76:fo4': [NONE]\n";
    assert!(manifest_error(numeric).contains("must be quoted"));
}

#[test]
fn plain_release_versions_stay_text() {
    for (current, label) in [("1.0.0", "1.0.0"), ("'1.10'", "1.10"), ("beta1.0.0", "Beta 1.0.0")] {
        let text = format!("current: {current}\nversions:\n  - id: {current}\n    families_by_conversion:\n      'fo76:fo4': [NONE]\n");
        let manifest = um::parse_upgrade_manifest(&text).unwrap();
        assert_eq!(manifest.index_of(&manifest.current), Some(0));
        assert_eq!(bacup_driver::services::format_release_label(&manifest.current), label);
    }
}

#[test]
fn per_conversion_fields_default_unlisted_conversions_to_none() {
    let manifest = um::parse_upgrade_manifest(
        "current: alpha3\nversions:\n  - id: alpha3\n    families_by_conversion:\n      'fo76:fo4': [Textures]\n      'skyrimse:fo4': [NONE]\n    force_regen_by_conversion:\n      'fo76:fo4': true\n      'skyrimse:fo4': false\n    notes_by_conversion:\n      'skyrimse:fo4':\n        - skyrim note\nknown_issues_by_conversion:\n  'fo76:fo4':\n    - first issue\n",
    )
    .unwrap();
    let version = &manifest.versions[0];
    assert_eq!(version.families_for_conversion("fo76:fo4").unwrap(), ["Textures"]);
    for pair in PairId::ALL.into_iter().filter(|p| *p != PairId::Fo76Fo4) {
        assert!(version.families_for_conversion(pair.as_str()).unwrap().is_empty());
    }
    assert!(version.force_regen_for_conversion("fo76:fo4"));
    assert!(!version.force_regen_for_conversion("fnv:fo4"));
    assert_eq!(version.notes_for_conversion("skyrimse:fo4"), ["skyrim note"]);
    assert!(version.notes_for_conversion("fo76:fo4").is_empty());
    assert_eq!(manifest.known_issues_for_conversion("fo76:fo4"), ["first issue"]);
}

#[test]
fn bundled_manifest_covers_every_conversion() {
    let manifest = um::bundled_upgrade_manifest().unwrap();
    assert!(manifest.index_of(&manifest.current).is_some());
    for version in &manifest.versions {
        for pair in PairId::ALL {
            version.families_for_conversion(pair.as_str()).unwrap();
        }
    }
}

#[test]
fn a_downgrade_is_rejected() {
    let version = |id: &str| format!("  - id: {id}\n    families_by_conversion:\n      'fo76:fo4': [ALL]\n");
    let manifest = um::parse_upgrade_manifest(&format!("current: beta2\nversions:\n{}{}", version("beta1"), version("beta2"))).unwrap();
    assert!(um::resolve_family_union(&manifest, Some("beta2"), "beta1", "fo76:fo4").is_err());
    assert!(um::resolve_family_union(&manifest, Some("beta1"), "beta2", "fo76:fo4").is_ok());
}

#[test]
fn ui_table_migrates_out_of_archive_data_and_keeps_other_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("B21_Output").join("data");
    let lines = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let legacy = data.join(tr::LEGACY_TRANSLATIONS);
    tr::write_table(&legacy, &lines(&["$OtherUI\tKeep", "$Owned\tOld"]), "\r\n").unwrap();
    let target = tr::translation_path(&data, "en");
    tr::write_table(&target, &lines(&["$AlreadyMoved\tKeep", "$Owned\tNewer"]), "\r\n").unwrap();

    tr::merge_ui_translations(&data, &lines(&["$ITEM STATS\tITEM STATS"])).unwrap();

    assert_eq!(target, data.parent().unwrap().join("F4SE/Plugins/B21_TalesFromAppalachia_en.txt"));
    assert!(!legacy.exists());
    assert_eq!(
        tr::read_table(&target).unwrap(),
        ["$OtherUI\tKeep", "$AlreadyMoved\tKeep", "$Owned\tNewer", "$ITEM STATS\tITEM STATS"]
    );
    let before = std::fs::read(&target).unwrap();
    tr::merge_ui_translations(&data, &lines(&["$ITEM STATS\tITEM STATS"])).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), before);
}

#[test]
fn packaged_overlays_exclude_english_and_merge_beside_it() {
    assert!(!tr::packaged_overlay_languages().contains(&"en"));
    let tmp = tempfile::tempdir().unwrap();
    let accumulator = tr::translation_path(&tmp.path().join("data"), "en");
    let german = tr::translation_path(&tmp.path().join("data"), "de");
    tr::write_table(&german, &["$FromFO76\tBehalten".to_owned()], "\r\n").unwrap();
    tr::merge_packaged(&accumulator).unwrap();
    assert_eq!(german, accumulator.with_file_name("B21_TalesFromAppalachia_de.txt"));
    assert_eq!(tr::read_table(&german).unwrap()[0], "$FromFO76\tBehalten");
}

#[test]
fn template_matches_schema_defaults() {
    let schema = tc::load_schema();
    let config = tc::parse_config(tc::template_text());
    for setting in schema.settings().filter(|s| s.kind != "action") {
        assert!(tc::is_default(&config, setting), "{}", setting.id());
    }
}

#[test]
fn install_config_keeps_deployed_values_and_ignores_unknown_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let config_path = tmp.path().join(tc::CONFIG_RELATIVE_PATH);
    std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
    std::fs::write(&config_path, "[HUD]
bCompanionHUD = false
").unwrap();
    let edits = vec![("HUD/bQuestBanner".to_owned(), "1".to_owned()), ("Nope/bMissing".to_owned(), "1".to_owned())];

    let path = tc::write_install_config(tmp.path(), tc::read_deployed(Some(tmp.path())).as_deref(), &edits).unwrap();

    let config = tc::parse_config(&std::fs::read_to_string(path).unwrap());
    assert_eq!(config["HUD"]["bCompanionHUD"].as_bool(), Some(false));
    assert_eq!(config["HUD"]["bQuestBanner"].as_bool(), Some(true));
    assert!(!config.contains_key("Nope"));
}
