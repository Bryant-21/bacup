use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use conv_core::plugin::{Plugin, Rec, Sub};
use conv_translate::world::{RunConfig, World};

use super::catalog::{LegacyCreatureGame, RigFamilyKey, StableFormKey};
use super::plan::{plan, source_records};
use super::templates::{resolve_template_plan, LegacyTemplatePlan};
use super::dependencies::{CreatureDependencyBlocker, DependencyReferenceResolution, PairRecordLoweringDisposition};

fn rec(sig: &[u8; 4], id: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Rec {
    Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 15, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect() }
}

fn z(text: &str) -> Vec<u8> {
    [text.as_bytes(), &[0]].concat()
}

fn acbs(flags: u32, template_flags: u16) -> Vec<u8> {
    let mut b = vec![0u8; 24];
    b[..4].copy_from_slice(&flags.to_le_bytes());
    b[22..].copy_from_slice(&template_flags.to_le_bytes());
    b
}

fn crea(id: u32, eid: &str, extra: &[(&[u8; 4], Vec<u8>)]) -> Rec {
    let mut subs: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"EDID", z(eid)), (b"MODL", z("Creatures\\Dog\\skeleton.nif"))];
    subs.extend(extra.iter().cloned());
    rec(b"CREA", id, &subs)
}

fn world(records: &[Rec]) -> World {
    world_for("fo3", records)
}

fn world_for(game: &str, records: &[Rec]) -> World {
    world_named(game, "Legacy.esm", records)
}

fn world_named(game: &str, plugin: &str, records: &[Rec]) -> World {
    let source = Plugin::from_records(plugin, &[], records).unwrap();
    let config = RunConfig { source_game: game.into(), target_game: "fo4".into(), output_plugin: plugin.into(), target_localized: true };
    World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap()
}

fn fixture() -> World {
    world(&[
        crea(0x800, "Dog", &[(b"SPLO", 0x900u32.to_le_bytes().to_vec()), (b"ACBS", acbs(0x10, 0))]),
        crea(0x801, "Broken", &[(b"SPLO", 0x999u32.to_le_bytes().to_vec()), (b"ACBS", acbs(0, 0))]),
        crea(0x802, "DogChild", &[(b"TPLT", 0x800u32.to_le_bytes().to_vec()), (b"ACBS", acbs(0x2, 1 << 1))]),
        rec(b"SPEL", 0x900, &[(b"EDID", z("DogBite"))]),
    ])
}

fn key(local: u32) -> StableFormKey {
    StableFormKey { local, plugin: "Legacy.esm".into() }
}

#[test]
fn a_reference_retargeted_onto_the_master_is_not_a_missing_source_record() {
    let mut w = fixture();
    let missing = key(0x999).key(&w).unwrap();
    let fnv = conv_translate::site::FormKey { plugin: w.names.intern("FNV.esm"), local: 0x2_0772 };
    w.mapper.insert(missing, fnv);
    let p = plan(&w, &source_records(&w).unwrap(), &BTreeSet::new(), None).unwrap();
    let broken = p.registry.candidates.iter().find(|c| c.source == key(0x801)).unwrap();
    assert!(broken.blockers.is_empty(), "{:?}", broken.blockers);

    // A user mod's seed onto null: the converted base has no counterpart, so the record is still missing.
    w.mapper.insert(missing, conv_translate::site::FormKey { plugin: w.names.intern("__null__"), local: 0 });
    let p = plan(&w, &source_records(&w).unwrap(), &BTreeSet::new(), None).unwrap();
    let broken = p.registry.candidates.iter().find(|c| c.source == key(0x801)).unwrap();
    assert_eq!(broken.blockers, vec![CreatureDependencyBlocker::MissingSourceRecord { source: key(0x999) }]);
}

// A user mod's creature on a base template or script its converted base never wrote converts with receipts instead of
// blocking.
#[test]
fn an_unconverted_base_audio_template_or_script_is_a_receipt_not_a_blocker() {
    let w = world_for("fnv", &[
        crea(0x800, "Hound", &[(b"CSCR", 0x998u32.to_le_bytes().to_vec()), (b"SCRI", 0x997u32.to_le_bytes().to_vec()), (b"ACBS", acbs(0, 0))]),
        crea(0x801, "Broken", &[(b"CSCR", 0x998u32.to_le_bytes().to_vec()), (b"SPLO", 0x999u32.to_le_bytes().to_vec()), (b"ACBS", acbs(0, 0))]),
    ]);
    let p = plan(&w, &source_records(&w).unwrap(), &BTreeSet::new(), None).unwrap();
    let hound = p.registry.candidates.iter().find(|c| c.source == key(0x800)).unwrap();
    assert!(hound.blockers.is_empty(), "{:?}", hound.blockers);
    assert!(hound.dependency_seed_form_keys.is_empty(), "{:?}", hound.dependency_seed_form_keys);
    let receipt = p.registry.records.iter().find(|r| r.source == key(0x800)).unwrap();
    let codes: Vec<_> = receipt.degradations.iter().map(|d| d.code.as_str()).collect();
    assert!(codes.contains(&"legacy_creature_sound_template_unconverted") && codes.contains(&"legacy_creature_script_unconverted"), "{codes:?}");
    let broken = p.registry.candidates.iter().find(|c| c.source == key(0x801)).unwrap();
    assert_eq!(broken.blockers, vec![CreatureDependencyBlocker::MissingSourceRecord { source: key(0x999) }]);
}

#[test]
fn registry_closes_ready_creatures_and_blocks_missing_references() {
    let w = fixture();
    let records = source_records(&w).unwrap();
    let p = plan(&w, &records, &BTreeSet::new(), None).unwrap();
    p.registry.validate().unwrap();
    assert_eq!(p.registry.winning_creatures, 3);
    let broken = p.registry.candidates.iter().find(|c| c.source == key(0x801)).unwrap();
    assert_eq!(broken.blockers, vec![CreatureDependencyBlocker::MissingSourceRecord { source: key(0x999) }]);
    let dog = p.registry.candidates.iter().find(|c| c.source == key(0x800)).unwrap();
    assert!(dog.blockers.is_empty() && dog.closure_form_keys.contains(&key(0x900)));
    let spel = p.registry.records.iter().find(|r| r.source == key(0x900)).unwrap();
    assert_eq!(spel.lowering, PairRecordLoweringDisposition::Ready { mechanism: "legacy_effect_serial_normalization".into() });
    assert_eq!(p.blocker_counts.get("missing_source_record"), Some(&1));

    // The child reaches the SPEL through its template. CREA records themselves go through the race gate, not lane C's admissions.
    let admitted: Vec<_> = p.admissions.iter().map(|a| (a.key.local, a.sig, a.owner_family_ids.clone())).collect();
    assert_eq!(admitted, vec![(0x900, *b"SPEL", vec!["candidate:000800@Legacy.esm".to_string(), "candidate:000802@Legacy.esm".to_string()])]);
    assert_eq!(p.primary.iter().map(|k| k.local).collect::<Vec<_>>(), vec![0x800, 0x801, 0x802]);
    assert!(p.ancillary.is_empty());

    let again = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap().install(|| plan(&w, &records, &BTreeSet::new(), None).unwrap());
    assert_eq!(again.registry, p.registry);
}

#[test]
fn template_inherits_flagged_categories_from_its_parent() {
    let w = fixture();
    let records = source_records(&w).unwrap();
    let by_key: BTreeMap<_, _> = records.iter().map(|c| (StableFormKey::of(&w, c.source), c)).collect();
    let LegacyTemplatePlan::Creature(profile) = resolve_template_plan(&w, &key(0x802), LegacyCreatureGame::Fo3, &by_key).unwrap() else {
        panic!("a CREA template resolves to a creature profile");
    };
    assert_eq!(profile.root, key(0x802));
    assert_eq!(profile.owners[1], key(0x800));
    assert_eq!(profile.owners[0], key(0x802));
    // Category 1 inherits 0x80 from the parent (0x10 has it clear); the rest stays local.
    assert_eq!(profile.actor_flags, 0x2);
    assert!(resolve_template_plan(&w, &key(0x900), LegacyCreatureGame::Fo3, &by_key).unwrap_err().to_string().contains("unsupported type SPEL"));
}

#[test]
fn template_from_an_uncarried_master_falls_back_to_the_creature_itself() {
    let source = Plugin::from_records("Mod.esp", &["FalloutNV.esm"], &[
        crea(0x0100_0800, "ModBrahmin", &[(b"TPLT", 0x0A_4E5Du32.to_le_bytes().to_vec()), (b"ACBS", acbs(0x2, 0x3DF))]),
        crea(0x0100_0801, "ModChild", &[(b"TPLT", 0x0100_0802u32.to_le_bytes().to_vec()), (b"ACBS", acbs(0, 0x3DF))]),
    ]).unwrap();
    let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Mod.esp".into(), target_localized: true };
    let w = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
    let records = source_records(&w).unwrap();
    let by_key: BTreeMap<_, _> = records.iter().map(|c| (StableFormKey::of(&w, c.source), c)).collect();
    let own = |local| StableFormKey { plugin: "Mod.esp".into(), local };
    let LegacyTemplatePlan::Creature(profile) = resolve_template_plan(&w, &own(0x800), LegacyCreatureGame::Fnv, &by_key).unwrap() else {
        panic!("a CREA with an uncarried template resolves to its own profile");
    };
    assert!(profile.owners.iter().all(|owner| *owner == own(0x800)));
    assert_eq!(profile.actor_flags, 0x2);
    // A template missing from the creature's own plugin is still a defect.
    assert!(resolve_template_plan(&w, &own(0x801), LegacyCreatureGame::Fnv, &by_key).unwrap_err().to_string().contains("missing creature template record"));
}

// Mods draw the base game's void creature as a list's no-spawn chance: the list references the converted base's record.
#[test]
fn template_list_entries_on_an_uncarried_master_reference_the_converted_base() {
    let lvlo = |target: u32| [1u16.to_le_bytes().to_vec(), vec![0; 2], target.to_le_bytes().to_vec(), 1u16.to_le_bytes().to_vec(), vec![0; 2]].concat();
    let source = Plugin::from_records("Mod.esp", &["FalloutNV.esm"], &[
        crea(0x0100_0800, "ModGecko", &[(b"ACBS", acbs(0, 0))]),
        rec(b"LVLC", 0x0100_0900, &[(b"EDID", z("ModEncGecko")), (b"LVLO", lvlo(0x15_7B25)), (b"LVLO", lvlo(0x0100_0800))]),
        rec(b"LVLC", 0x0100_0901, &[(b"EDID", z("ModEncVoid")), (b"LVLO", lvlo(0x15_7B25))]),
        rec(b"CREA", 0x0100_0801, &[(b"EDID", z("ModLvlGecko")), (b"TPLT", 0x0100_0900u32.to_le_bytes().to_vec()), (b"ACBS", acbs(0, 0x3FF))]),
        crea(0x0100_0802, "ModLvlGeckoOwnStats", &[(b"TPLT", 0x0100_0900u32.to_le_bytes().to_vec()), (b"ACBS", acbs(0, 0x3FD))]),
        crea(0x0100_0803, "ModLvlVoid", &[(b"TPLT", 0x0100_0901u32.to_le_bytes().to_vec()), (b"ACBS", acbs(0, 0x3FF))]),
    ]).unwrap();
    let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Mod.esp".into(), target_localized: true };
    let w = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
    let records = source_records(&w).unwrap();
    let by_key: BTreeMap<_, _> = records.iter().map(|c| (StableFormKey::of(&w, c.source), c)).collect();
    let own = |local| StableFormKey { plugin: "Mod.esp".into(), local };
    let plan = resolve_template_plan(&w, &own(0x801), LegacyCreatureGame::Fnv, &by_key).unwrap();
    let LegacyTemplatePlan::Leveled { entries, .. } = &plan else { panic!("{plan:?}") };
    assert_eq!(entries[0], LegacyTemplatePlan::Base(StableFormKey { plugin: "FalloutNV.esm".into(), local: 0x15_7B25 }));
    assert_eq!(plan.branch_paths(), [vec![1]]);
    assert_eq!(plan.profile_at(&[1]).unwrap().owners[6], own(0x800));
    // The base record cannot take the creature's own categories, and a list of base records alone leaves no wrapper.
    assert!(resolve_template_plan(&w, &own(0x802), LegacyCreatureGame::Fnv, &by_key).unwrap_err().to_string().contains("keeps its own data"));
    assert!(resolve_template_plan(&w, &own(0x803), LegacyCreatureGame::Fnv, &by_key).unwrap_err().to_string().contains("only base-game creatures"));

    // The catalog's proxy reaches the mod's own creature only; the base entry is no missing target.
    use super::catalog::{build_creature_corpus_plan, CreatureCatalogOptions, CreatureDisposition, CreatureProvenance, LegacyRecordSource, ProxyReadiness};
    let provenance = CreatureProvenance { game: LegacyCreatureGame::Fnv, source_plugin: "Mod.esp".into(), precedence: 0 };
    let sources: Vec<_> = records.iter().map(|record| LegacyRecordSource { record, provenance: provenance.clone() }).collect();
    let corpus = build_creature_corpus_plan(&w, &sources, CreatureCatalogOptions::default()).unwrap();
    let canonical = |local| StableFormKey { plugin: "mod.esp".into(), local };
    assert_eq!(corpus.record(&canonical(0x801)).unwrap().disposition,
        CreatureDisposition::Proxy { terminal_visual_owners: vec![canonical(0x800)], readiness: ProxyReadiness::Ready });
}

#[test]
fn corpus_plan_owns_skeleton_rigs_and_proxies_templated_creatures() {
    use super::catalog::{build_creature_corpus_plan, CreatureCatalogOptions, CreatureDisposition, CreatureProvenance, LegacyRecordSource, ProxyReadiness};
    let w = world(&[
        crea(0x800, "Dog", &[]),
        rec(b"CREA", 0x803, &[(b"EDID", z("DogProxy")), (b"TPLT", 0x800u32.to_le_bytes().to_vec())]),
        rec(b"CREA", 0x804, &[(b"EDID", z("Marker")), (b"MODL", z("Markers/marker.nif"))]),
    ]);
    let records = source_records(&w).unwrap();
    let provenance = CreatureProvenance { game: LegacyCreatureGame::Fo3, source_plugin: "Legacy.esm".into(), precedence: 0 };
    let sources: Vec<_> = records.iter().map(|record| LegacyRecordSource { record, provenance: provenance.clone() }).collect();
    let corpus = build_creature_corpus_plan(&w, &sources, CreatureCatalogOptions::default()).unwrap();
    let dog = StableFormKey { local: 0x800, plugin: "legacy.esm".into() };
    assert!(matches!(&corpus.record(&dog).unwrap().disposition, CreatureDisposition::VisualOwner { rig, .. } if rig.skeleton_path == "creatures/dog/skeleton.nif"));
    // No NIFZ: the engine draws the skeleton's own geometry (The Frontier's howitzer fire actor).
    assert!(matches!(&corpus.record(&dog).unwrap().disposition, CreatureDisposition::VisualOwner { body, .. } if body.body_paths == ["creatures/dog/skeleton.nif"]));
    let proxy = &corpus.record(&StableFormKey { local: 0x803, plugin: "legacy.esm".into() }).unwrap().disposition;
    assert_eq!(proxy, &CreatureDisposition::Proxy { terminal_visual_owners: vec![dog], readiness: ProxyReadiness::Ready });
    assert_eq!((corpus.accounting.visual_owners, corpus.accounting.proxies, corpus.accounting.specials), (1, 1, 1));
    assert_eq!(corpus.rig_families.len(), corpus.attack_sets.len());
}

// Oblivion loads NIFZ parts from the skeleton's folder. SEBlackrootLairPatrol01TEMPLATE (0469B8) names goblin parts under the
// grummite skeleton, so the engine draws only the skeleton.
#[test]
fn oblivion_creature_whose_parts_are_absent_from_the_skeleton_folder_is_the_bare_skeleton() {
    use super::catalog::{build_creature_corpus_plan, CreatureCatalogOptions, CreatureDisposition, CreatureProvenance, LegacyRecordSource};
    let root = tempfile::tempdir().unwrap();
    let grummite = root.path().join("meshes/creatures/grummite");
    std::fs::create_dir_all(&grummite).unwrap();
    for name in ["skeleton.nif", "grummited.nif"] {
        std::fs::write(grummite.join(name), b"").unwrap();
    }
    let skeleton = z("Creatures\\Grummite\\Skeleton.nif");
    let w = world_for("oblivion", &[
        rec(b"CREA", 0x800, &[(b"EDID", z("Patrol")), (b"MODL", skeleton.clone()), (b"NIFZ", b"GobLegs01.NIF\0GoblinHead.NIF\0\0".to_vec())]),
        rec(b"CREA", 0x801, &[(b"EDID", z("Grummite")), (b"MODL", skeleton), (b"NIFZ", b"GobLegs01.NIF\0GrummiteD.NIF\0\0".to_vec())]),
    ]);
    let records = source_records(&w).unwrap();
    let provenance = CreatureProvenance { game: LegacyCreatureGame::Oblivion, source_plugin: "Legacy.esm".into(), precedence: 0 };
    let sources: Vec<_> = records.iter().map(|record| LegacyRecordSource { record, provenance: provenance.clone() }).collect();
    let body_paths = |mesh_root: Option<&std::path::Path>, local: u32| {
        let corpus = build_creature_corpus_plan(&w, &sources, CreatureCatalogOptions { mesh_root, mod_data_roots: &[] }).unwrap();
        match &corpus.record(&StableFormKey { local, plugin: "legacy.esm".into() }).unwrap().disposition {
            CreatureDisposition::VisualOwner { body, .. } => body.body_paths.clone(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(body_paths(Some(root.path()), 0x800), ["creatures/grummite/skeleton.nif"]);
    assert_eq!(body_paths(Some(root.path()), 0x801), ["creatures/grummite/goblegs01.nif", "creatures/grummite/grummited.nif"]);
    assert_eq!(body_paths(None, 0x800), ["creatures/grummite/goblegs01.nif", "creatures/grummite/goblinhead.nif"]);
}

#[test]
fn user_mod_creature_assets_resolve_from_its_folders_before_the_base_extract() {
    use super::catalog::{build_creature_corpus_plan, find_mesh, source_mesh_roots, AssetReadiness, BodyReadiness, CreatureCatalogOptions, CreatureProvenance, LegacyRecordSource};
    let temp = tempfile::tempdir().unwrap();
    let write = |path: std::path::PathBuf| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    };
    let base = temp.path().join("extracted");
    let (loose, archive) = (temp.path().join("mod"), temp.path().join("mod_archives"));
    write(base.join("Meshes/creatures/dog/skeleton.nif"));
    write(base.join("Meshes/creatures/dog/idle.kf"));
    write(base.join("Meshes/creatures/dog/dog.nif"));
    write(loose.join("Meshes/creatures/dog/idle.kf"));
    write(loose.join("Meshes/creatures/dog/specialidles/howl.kf"));
    write(archive.join("meshes/mymod/cat/skeleton.nif"));
    write(archive.join("meshes/mymod/cat/locomotion/walk.kf"));
    write(loose.join("Meshes/mymod/cat/cat.nif"));
    let w = world(&[
        crea(0x800, "ModDog", &[(b"NIFZ", b"Dog.NIF\0\0".to_vec())]),
        rec(b"CREA", 0x801, &[(b"EDID", z("ModCat")), (b"MODL", z("MyMod\\Cat\\Skeleton.nif")), (b"NIFZ", b"Cat.NIF\0\0".to_vec())]),
    ]);
    let records = source_records(&w).unwrap();
    let provenance = CreatureProvenance { game: LegacyCreatureGame::Fo3, source_plugin: "Legacy.esm".into(), precedence: 0 };
    let sources: Vec<_> = records.iter().map(|record| LegacyRecordSource { record, provenance: provenance.clone() }).collect();
    let catalog = |mods: &[std::path::PathBuf]| build_creature_corpus_plan(&w, &sources, CreatureCatalogOptions { mesh_root: Some(&base), mod_data_roots: mods }).unwrap();

    let mods = [loose.clone(), archive.clone()];
    let corpus = catalog(&mods);
    let family = |skeleton: &str| corpus.rig_families.iter().find(|family| family.key.skeleton_path == skeleton).unwrap();
    let dog = family("creatures/dog/skeleton.nif");
    assert!(matches!(dog.readiness, AssetReadiness::Ready));
    assert_eq!(dog.recursive_kf_paths, ["creatures/dog/idle.kf", "creatures/dog/specialidles/howl.kf"]);
    let cat = family("mymod/cat/skeleton.nif");
    assert!(matches!(cat.readiness, AssetReadiness::Ready), "{:?}", cat.readiness);
    assert_eq!(cat.recursive_kf_paths, ["mymod/cat/locomotion/walk.kf"]);
    assert!(corpus.body_variants.iter().all(|body| matches!(body.readiness, BodyReadiness::Ready)));

    let roots = source_mesh_roots(&base, &mods, LegacyCreatureGame::Fo3);
    assert_eq!(find_mesh(&roots, "creatures/dog/idle.kf"), loose.join("Meshes/creatures/dog/idle.kf"), "the mod's copy wins");
    assert_eq!(find_mesh(&roots, "creatures/dog/skeleton.nif"), base.join("Meshes/creatures/dog/skeleton.nif"));
    assert_eq!(find_mesh(&roots, "creatures/absent.nif"), base.join("Meshes/creatures/absent.nif"), "a miss reads under the base");

    let corpus = catalog(&[]);
    let cat = corpus.rig_families.iter().find(|family| family.key.skeleton_path == "mymod/cat/skeleton.nif").unwrap();
    assert!(matches!(&cat.readiness, AssetReadiness::MissingSkeleton(path) if path == "mymod/cat/skeleton.nif"));
}

fn idle(id: u32, model: &str, parent: u32, condition: Option<u16>) -> Rec {
    let mut subs: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"EDID", z(&format!("Idle{id:X}"))), (b"MODL", z(model))];
    if let Some(function) = condition {
        let mut ctda = vec![0u8; 28];
        ctda[8..10].copy_from_slice(&function.to_le_bytes());
        subs.push((b"CTDA", ctda));
    }
    subs.push((b"ANAM", [parent.to_le_bytes(), [0; 4]].concat()));
    subs.push((b"DATA", vec![0u8; 8]));
    rec(b"IDLE", id, &subs)
}

#[test]
fn bound_idles_with_unlowerable_conditions_are_pruned_with_their_children() {
    let w = world(&[
        idle(0xA00, "Creatures/Dog/IdleAnims", 0, Some(53)),
        idle(0xA01, "Creatures/Dog/a.kf", 0xA00, None),
        idle(0xA02, "Creatures/Dog/Other", 0, None),
        idle(0xA03, "Creatures/Dog/b.kf", 0xA02, None),
    ]);
    let records = source_records(&w).unwrap();
    let rig = RigFamilyKey { game: LegacyCreatureGame::Fo3, skeleton_path: "creatures/dog/skeleton.nif".into() };
    let routes = vec![(rig.clone(), key(0xA01), "Creatures/Dog/a.kf".to_string()), (rig, key(0xA03), "Creatures/Dog/b.kf".to_string())];
    let p = plan(&w, &records, &BTreeSet::new(), Some(&routes)).unwrap();
    let idles: Vec<u32> = p.admissions.iter().filter(|a| &a.sig == b"IDLE").map(|a| a.key.local).collect();
    assert_eq!(idles, vec![0xA02, 0xA03]);
    assert_eq!(p.blocker_counts.get("source_idle_unlowerable_condition:53"), Some(&1));
    assert_eq!(p.blocker_counts.get("source_idle_parent_pruned"), Some(&1));
}

// MrHouseCloseUnplugged (13A23C) hangs under a branch the engine opens by a script variable; Lucky 38's script also plays it by name.
#[test]
fn an_idle_a_script_plays_by_name_outlives_its_branch() {
    use crate::translate::fields::view;
    use crate::translate::idles::lower_source_idle;
    use crate::translate::Family;
    let played = idle(0xA01, "Creatures/Dog/a.kf", 0xA00, Some(53));
    let name = "IdleA01";
    let script = [&[0x90u8, 0x11][..], &(4 + name.len() as u16).to_le_bytes(), &[1, 0], &(name.len() as u16).to_le_bytes(), name.as_bytes()].concat();
    let w = world(&[idle(0xA00, "Creatures/Dog/IdleAnims", 0, Some(53)), played, rec(b"QUST", 0x900, &[(b"SCDA", script)])]);
    let mut records = source_records(&w).unwrap();
    let rig = RigFamilyKey { game: LegacyCreatureGame::Fo3, skeleton_path: "creatures/dog/skeleton.nif".into() };
    let p = plan(&w, &records, &BTreeSet::new(), Some(&[(rig, key(0xA01), "Creatures/Dog/a.kf".to_string())])).unwrap();
    let idles: Vec<_> = p.admissions.iter().filter(|a| &a.sig == b"IDLE").collect();
    assert_eq!(idles.iter().map(|a| a.key.local).collect::<Vec<_>>(), [0xA01]);
    let c = records.iter_mut().find(|c| c.source.local == 0xA01).unwrap();
    lower_source_idle(&w, c, idles[0].legacy_idle.as_ref().unwrap(), Family::Fo3).unwrap();
    let out = view(c);
    assert!(out.iter().all(|e| !e.is(b"CTDA")));
    assert!(out.iter().find(|e| e.is(b"ANAM")).unwrap().sites.is_empty());
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

// Real TES4 IDLEs from the Oblivion Remastered Oblivion.esm (ANAM = section byte, DATA = parent + previous, CTDA 24).
fn tes4_idle(id: u32, eid: &str, model: &str, ctdas: &[&str], anam: u8, data: &str) -> Rec {
    let mut subs: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"EDID", z(eid)), (b"MODL", z(model)), (b"MODB", vec![0; 4])];
    subs.extend(ctdas.iter().map(|c| (b"CTDA", hex(c))));
    subs.extend([(b"ANAM", vec![anam]), (b"DATA", hex(data))]);
    rec(b"IDLE", id, &subs)
}

// A dependency is named by its source signature: following a BOOK that converts to an ALCH would stop the run.
#[test]
fn oblivion_creature_inventory_omits_the_scrolls_that_become_consumables() {
    let cnto = |item: u32| [item.to_le_bytes(), 1u32.to_le_bytes()].concat();
    let w = world_for("oblivion", &[
        crea(0x800, "CGGoblinThiefShaman", &[(b"CNTO", cnto(0x900)), (b"CNTO", cnto(0x901))]),
        rec(b"BOOK", 0x900, &[(b"EDID", z("ScrollStandardFrostShield2Apprentice")), (b"FULL", z("Frost Shell")), (b"ENAM", hex("02090000")), (b"DESC", z("")), (b"DATA", hex("01FF00000000CDCCCC3D"))]),
        rec(b"ENCH", 0x902, &[(b"EDID", z("EnFrostShield")), (b"ENIT", vec![0; 16]), (b"EFID", b"FRSH".to_vec()), (b"EFIT", [b"FRSH".to_vec(), vec![0; 20]].concat())]),
        rec(b"BOOK", 0x901, &[(b"EDID", z("XPCannLetter01")), (b"FULL", z("Scented Parchment")), (b"DESC", z("<font face=5>Letter text")), (b"DATA", hex("01FF000000000000803F"))]),
    ]);
    let p = plan(&w, &source_records(&w).unwrap(), &BTreeSet::new(), None).unwrap();
    let goblin = p.registry.candidates.iter().find(|c| c.source == key(0x800)).unwrap();
    assert!(goblin.blockers.is_empty(), "{:?}", goblin.blockers);
    assert_eq!(p.admissions.iter().map(|a| (a.key.local, a.sig)).collect::<Vec<_>>(), vec![(0x901, *b"BOOK")]);
    let receipt = p.registry.records.iter().find(|r| r.source == key(0x800)).unwrap();
    assert!(receipt.degradations.iter().any(|d| d.code == "oblivion_scroll_loot_omitted" && d.affected_source_keys == [key(0x900).to_string()]), "{:?}", receipt.degradations);
}

fn oblivion_idles() -> World {
    world_for("oblivion", &[
        tes4_idle(0x44F9B, "CreaturesBaliwogIdleAnimsGetUpRight", "Creatures\\Baliwog\\IdleAnims\\GetUpRight.kf", &["000000000000803f1d010000000000000000000000000000", "20000000000000006b000000000000000000000000000000"], 5, "0000000000000000"),
        tes4_idle(0x79141, "SE03Grummites", "Creatures\\Grummite\\IdleAnims", &[], 4, "0000000057900700"),
        tes4_idle(0x79142, "SE03GnarlRoomDancers", "Creatures\\Grummite\\IdleAnims", &[], 4, "4191070000000000"),
    ])
}

#[test]
fn oblivion_idle_with_unlowerable_condition_is_a_receipt_not_a_run_failure() {
    use crate::translate::{idles::classify_legacy_idle, Family};
    let w = oblivion_idles();
    let records = source_records(&w).unwrap();
    assert!(records.iter().all(|c| classify_legacy_idle(c, Family::Oblivion).is_empty()));
    let rig = RigFamilyKey { game: LegacyCreatureGame::Oblivion, skeleton_path: "creatures/baliwog/skeleton.nif".into() };
    let routes = vec![(rig, key(0x44F9B), "Creatures\\Baliwog\\IdleAnims\\GetUpRight.kf".to_string())];
    let p = plan(&w, &records, &BTreeSet::new(), Some(&routes)).unwrap();
    assert!(p.admissions.iter().all(|a| &a.sig != b"IDLE"));
    // Every TES4 condition function fails closed (translate_condition_function has no Oblivion table).
    assert_eq!(p.blocker_counts.get("source_idle_unlowerable_condition:285"), Some(&1));
    {
        use crate::translate::fields::view;
        use crate::translate::idles::{lower_source_idle, IdleBinding};
        use crate::translate::Family;
        let w = oblivion_idles();
        let mut records = source_records(&w).unwrap();
        let c = records.iter_mut().find(|c| c.source.local == 0x79142).unwrap();
        let binding = IdleBinding { source_kf: "Creatures\\Grummite\\IdleAnims".into(), previous: None, behavior_path: String::new(), event: String::new(), dynamic_clip: None, on_command: false };
        lower_source_idle(&w, c, &binding, Family::Oblivion).unwrap();
        let out = view(c);
        assert_eq!(out.iter().map(|e| String::from_utf8_lossy(&e.sig).to_string()).collect::<Vec<_>>(), ["EDID", "DNAM", "ENAM", "ANAM", "DATA"]);
        let parent = records.iter().find(|c| c.source.local == 0x79141).unwrap().source;
        assert!(matches!(out[3].sites.as_slice(), [(0, conv_translate::site::SiteKind::FormRef(k))] if *k == parent));
        assert_eq!(out[4].raw().unwrap(), [0, 0, 1, 0, 0, 0]);
    }
}

// The translate ships an unproven package as a current-location travel and any legacy IMAD as a neutral FO4 one,
// so neither blocks a creature; only an undecodable package union does.
#[test]
fn fallback_packages_and_neutral_imagespaces_do_not_block_creatures() {
    let mut pkdt = vec![0u8; 12];
    pkdt[5] = 1; // nonzero unused PKDT byte: no proven FO4 procedure
    let w = world(&[
        crea(0x800, "Lurker", &[(b"ACBS", acbs(0, 0)), (b"PKID", 0x900u32.to_le_bytes().to_vec()), (b"SPLO", 0x902u32.to_le_bytes().to_vec())]),
        crea(0x801, "Broken", &[(b"ACBS", acbs(0, 0)), (b"PKID", 0x901u32.to_le_bytes().to_vec())]),
        rec(b"PACK", 0x900, &[(b"EDID", z("DefaultSandbox")), (b"PKDT", pkdt.clone())]),
        rec(b"PACK", 0x901, &[(b"EDID", z("BadUnion")), (b"PKDT", pkdt), (b"PLDT", vec![0; 10])]),
        rec(b"IMAD", 0x902, &[(b"EDID", z("BloodISFX"))]),
    ]);
    let records = source_records(&w).unwrap();
    let p = plan(&w, &records, &BTreeSet::new(), None).unwrap();
    let lurker = p.registry.candidates.iter().find(|c| c.source == key(0x800)).unwrap();
    assert!(lurker.blockers.is_empty(), "{:?}", lurker.blockers);
    let pack = p.registry.records.iter().find(|r| r.source == key(0x900)).unwrap();
    assert_eq!(pack.lowering, PairRecordLoweringDisposition::Ready { mechanism: "generic_legacy_package_current_location_travel_fallback".into() });
    assert!(!pack.degradations.is_empty());
    let imad = p.registry.records.iter().find(|r| r.source == key(0x902)).unwrap();
    assert_eq!(imad.lowering, PairRecordLoweringDisposition::Ready { mechanism: "legacy_imad_neutral_target_replacement".into() });
    assert!(!imad.degradations.is_empty());
    let broken = p.registry.candidates.iter().find(|c| c.source == key(0x801)).unwrap();
    assert!(matches!(broken.blockers.as_slice(), [CreatureDependencyBlocker::LoweringUnavailable { signature, .. }] if signature == "PACK"), "{:?}", broken.blockers);
}

// With navmesh in the output, an Oblivion creature keeps the packages that move it; what they name (the player's NPC_ here) is the
// whole-world pass's, never an ancillary NPC.
#[test]
fn oblivion_creatures_keep_the_packages_that_move_them() {
    let pack = |id: u32, location: u32| rec(b"PACK", id, &[(b"EDID", z("P")), (b"PKDT", vec![0, 0, 0, 0, 6, 0, 0, 0]), (b"PLDT", [location, if location == 0 { 0x902 } else { 0 }, 0].map(u32::to_le_bytes).concat()), (b"PSDT", vec![0xFF, 0xFF, 0, 0xFF, 0, 0, 0, 0])]);
    let pkid = |id: u32| id.to_le_bytes().to_vec();
    let w = world_for("oblivion", &[
        crea(0x800, "Rat", &[(b"ACBS", vec![0; 16]), (b"PKID", pkid(0x900)), (b"PKID", pkid(0x901))]),
        pack(0x900, 0), pack(0x901, 3), rec(b"NPC_", 0x902, &[(b"EDID", z("Player"))]),
    ]);
    let p = plan(&w, &source_records(&w).unwrap(), &BTreeSet::new(), None).unwrap();
    let rat = p.registry.candidates.iter().find(|c| c.source == key(0x800)).unwrap();
    assert!(rat.blockers.is_empty(), "{:?}", rat.blockers);
    let moving = p.registry.records.iter().find(|r| r.source == key(0x900)).unwrap();
    assert_eq!(moving.lowering, PairRecordLoweringDisposition::Ready { mechanism: "generic_legacy_travel_patrol_procedure_tree".into() });
    assert!(moving.references.iter().any(|r| r.target == key(0x902) && matches!(r.resolution, DependencyReferenceResolution::OutOfRuntimeScope { .. })), "{:?}", moving.references);
    assert!(p.ancillary.is_empty(), "{:?}", p.ancillary);
}

// LooseCheeringClapping (FalloutNV.esm 033CDD): the PlayIdle of an INFO result script selects it; the creature idle and the idle
// no script plays stay out.
#[test]
fn a_scripted_human_idle_lowers_to_an_fo4_dynamic_idle() {
    use crate::translate::fields::view;
    use crate::translate::idles::{human_idles, lower_source_idle, IdleBinding, HUMAN_IDLE_BEHAVIOR, HUMAN_IDLE_EVENT};
    use crate::translate::Family;
    let playidle = |name: &str| [&[0x90u8, 0x11][..], &(4 + name.len() as u16).to_le_bytes(), &[1, 0], &(name.len() as u16).to_le_bytes(), name.as_bytes()].concat();
    let links = |parent: u32| [parent.to_le_bytes(), 0u32.to_le_bytes()].concat();
    let data = vec![0x47, 0x01, 0x02, 0xCD, 0x00, 0x00, 0x00, 0x0E];
    let w = world_for("fnv", &[
        rec(b"IDLE", 0x900, &[(b"EDID", z("LooseIdles")), (b"ANAM", links(0)), (b"DATA", data.clone())]),
        rec(b"IDLE", 0x901, &[(b"EDID", z("LooseCheeringClapping")), (b"MODL", z(r"Characters\_Male\IdleAnims\CheeringClapping.kf")), (b"ANAM", links(0x900)), (b"DATA", data.clone())]),
        rec(b"IDLE", 0x902, &[(b"EDID", z("Emerge")), (b"MODL", z(r"creatures\NVSporeCarrier\IdleAnims\specialidle_EmergeReveal.kf")), (b"ANAM", links(0)), (b"DATA", data.clone())]),
        rec(b"IDLE", 0x903, &[(b"EDID", z("LooseSalute")), (b"MODL", z(r"Characters\_Male\IdleAnims\Salute.kf")), (b"ANAM", links(0x900)), (b"DATA", data)]),
        // An INFO's end script is its second compiled block.
        rec(b"INFO", 0x800, &[(b"SCDA", playidle("Emerge")), (b"SCDA", playidle("LooseCheeringClapping"))]),
    ]);
    let mut records = source_records(&w).unwrap();
    let idles = human_idles(&w, &records, Family::Fnv, &Default::default(), "FalloutNV");
    assert_eq!(idles.len(), 1, "{idles:?}");
    assert_eq!(idles[0].key.local, 0x901);
    assert_eq!(idles[0].clip, r"Actors\Character\Animations\FalloutNV\IdleAnims\CheeringClapping.hkx");
    let binding = IdleBinding {
        source_kf: idles[0].source_kf.clone(), previous: None, behavior_path: HUMAN_IDLE_BEHAVIOR.into(),
        event: HUMAN_IDLE_EVENT.into(), dynamic_clip: Some(idles[0].clip.clone()), on_command: false,
    };
    let c = records.iter_mut().find(|c| c.source.local == 0x901).unwrap();
    lower_source_idle(&w, c, &binding, Family::Fnv).unwrap();
    let out = view(c);
    assert_eq!(out.iter().map(|e| String::from_utf8_lossy(&e.sig).to_string()).collect::<Vec<_>>(), ["EDID", "DNAM", "ENAM", "ANAM", "DATA", "GNAM"]);
    assert_eq!(out[1].text().as_deref(), Some(HUMAN_IDLE_BEHAVIOR));
    assert_eq!(out[2].text().as_deref(), Some("dyn_Activation"));
    assert!(out[3].sites.is_empty(), "a dynamic idle has no parent: {:?}", out[3].sites);
    assert_eq!(out[4].raw().unwrap(), [1, 2, 1, 0, 0, 0]);
    assert_eq!(out[5].text().as_deref(), Some(idles[0].clip.as_str()));
}

#[test]
fn a_spoken_line_plays_its_idle_and_holds_its_anim_object() {
    use crate::translate::idles::human_idles;
    use crate::translate::Family;
    let idle = |id: u32, eid: &str, kf: &str| rec(b"IDLE", id, &[(b"EDID", z(eid)), (b"MODL", z(kf)), (b"ANAM", vec![0; 8]), (b"DATA", vec![0x47, 1, 2, 0xCD, 0, 0, 0, 0x0E])]);
    let w = world_for("fo3", &[
        idle(0x900, "LooseReadPaperOnHandA", r"Characters\_Male\IdleAnims\ReadPaperOnHandA.kf"),
        idle(0x901, "LooseReadNothing", r"Characters\_Male\IdleAnims\ReadPaperOnHandA.kf"),
        idle(0x902, "LooseUnspoken", r"Characters\_Male\IdleAnims\Salute.kf"),
        rec(b"ANIO", 0x910, &[(b"EDID", z("aoExamPaperA")), (b"MODL", z(r"AnimObjects\aoTestPaper.NIF")), (b"DATA", 0x900u32.to_le_bytes().to_vec())]),
        rec(b"INFO", 0x800, &[(b"SNAM", 0x900u32.to_le_bytes().to_vec()), (b"LNAM", 0x901u32.to_le_bytes().to_vec())]),
    ]);
    let idles = human_idles(&w, &source_records(&w).unwrap(), Family::Fo3, &Default::default(), "FO3");
    assert_eq!(idles.iter().map(|idle| (idle.key.local, idle.clip.as_str())).collect::<Vec<_>>(), [
        (0x900, r"Actors\Character\Animations\FO3\IdleAnims\ReadPaperOnHandA_LooseReadPaperOnHandA.hkx"),
        (0x901, r"Actors\Character\Animations\FO3\IdleAnims\ReadPaperOnHandA.hkx"),
    ]);
    assert_eq!(idles[0].holds.iter().map(|(key, editor_id)| (key.local, editor_id.as_str())).collect::<Vec<_>>(), [(0x910, "aoExamPaperA")]);
    assert!(idles[1].holds.is_empty());
}

// The Frontier's TFWolfCommonIdle (737D7D) is the root of every wolf idle and holds `MenuMode == 0`: an idle is only
// picked with no menu open, so the row is the constant it always is there and the idle (and its children) lowers.
#[test]
fn an_idle_menu_mode_row_folds_to_its_constant() {
    use crate::translate::fields::view;
    use crate::translate::idles::{lower_source_idle, unlowerable_condition, IdleBinding};
    use crate::translate::Family;
    let links = |parent: u32| [parent.to_le_bytes(), 0u32.to_le_bytes()].concat();
    let data = vec![0x47, 0x01, 0x02, 0xCD, 0x00, 0x00, 0x00, 0x0E];
    let condition = |op: u8, function: u16| {
        let mut row = vec![0u8; 28];
        row[0] = op << 5;
        row[8..10].copy_from_slice(&function.to_le_bytes());
        row
    };
    let w = world_for("fnv", &[
        rec(b"IDLE", 0x900, &[(b"EDID", z("TFWolfCommonIdle")), (b"MODL", z(r"TheFrontier\creatures\wolf\IdleAnims")), (b"CTDA", condition(0, 36)), (b"ANAM", links(0)), (b"DATA", data.clone())]),
        rec(b"IDLE", 0x901, &[(b"EDID", z("MenuOpen")), (b"MODL", z(r"TheFrontier\creatures\wolf\IdleAnims")), (b"CTDA", condition(1, 36)), (b"ANAM", links(0)), (b"DATA", data)]),
    ]);
    let mut records = source_records(&w).unwrap();
    assert_eq!(records.iter().filter_map(|c| unlowerable_condition(c, Family::Fnv)).count(), 0);
    let binding = |kf: &str| IdleBinding { source_kf: kf.into(), previous: None, behavior_path: String::new(), event: String::new(), dynamic_clip: None, on_command: false };
    for (local, holds) in [(0x900, true), (0x901, false)] {
        let c = records.iter_mut().find(|c| c.source.local == local).unwrap();
        lower_source_idle(&w, c, &binding(r"TheFrontier\creatures\wolf\IdleAnims"), Family::Fnv).unwrap();
        let entries = view(c);
        let row = entries.iter().find(|e| e.is(b"CTDA")).and_then(|e| e.raw().map(|b| b.to_vec())).unwrap();
        assert_eq!(row, conv_fnv_scripting::fnv_conditions::constant_row(0, holds).to_vec(), "{local:X}");
    }
}

#[test]
fn a_playidle_naming_no_source_idle_is_a_receipt() {
    let playidle = |name: &str| [&[0x90u8, 0x11][..], &(4 + name.len() as u16).to_le_bytes(), &[1, 0], &(name.len() as u16).to_le_bytes(), name.as_bytes()].concat();
    let w = world_for("fnv", &[
        crea(0x800, "Nightshade", &[(b"SCRI", 0x900u32.to_le_bytes().to_vec()), (b"ACBS", acbs(0, 0))]),
        rec(b"SCPT", 0x900, &[(b"EDID", z("NightshadeScript")), (b"SCDA", playidle("NSGrow"))]),
    ]);
    let p = plan(&w, &source_records(&w).unwrap(), &BTreeSet::new(), None).unwrap();
    let script = p.registry.records.iter().find(|r| r.source == key(0x900)).unwrap();
    assert!(script.references.is_empty(), "{:?}", script.references);
    assert!(script.degradations.iter().any(|d| d.code == "legacy_playidle_names_no_source_idle"), "{:?}", script.degradations);
}

#[test]
fn an_npc_dependency_without_its_race_blocks_the_creature() {
    let w = world_for("fnv", &[
        crea(0x800, "Hound", &[(b"TPLT", 0x801u32.to_le_bytes().to_vec()), (b"ACBS", acbs(0, 0))]),
        rec(b"NPC_", 0x801, &[(b"EDID", z("Handler")), (b"RNAM", 0x999u32.to_le_bytes().to_vec())]),
    ]);
    let p = plan(&w, &source_records(&w).unwrap(), &BTreeSet::new(), None).unwrap();
    let hound = p.registry.candidates.iter().find(|c| c.source == key(0x800)).unwrap();
    assert!(hound.closure_form_keys.contains(&key(0x801)), "{:?}", hound.closure_form_keys);
    assert!(hound.blockers.contains(&CreatureDependencyBlocker::MissingSourceRecord { source: key(0x999) }), "{:?}", hound.blockers);
}
