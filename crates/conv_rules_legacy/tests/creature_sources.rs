//! Creature phase modules over the real merged FalloutNV.esm (not in the default run): checks that every source record of
//! the kinds they read decodes, and prints the outcome counts.
//!
//! `cargo test -p conv_rules_legacy --release --test creature_sources -- --ignored --nocapture`

use std::collections::BTreeMap;

#[test]
#[ignore = "requires installed Oblivion source and extracted creature assets"]
fn oblivion_installed_all_preparations() {
    oblivion_preparations(None);
}

fn oblivion_preparations(editor_id: Option<&str>) {
    use std::{path::Path, sync::Arc};
    use conv_core::plugin::Plugin;
    use conv_translate::world::{RunConfig, World};
    use conv_rules_legacy::translate::creatures::{catalog, plan, legacy, live, live_builder, live_preparations};
    use conv_legacy_model::{formkey_mapper::{FormKeyMapper, MapperOptions, MapperState}, sym::StringInterner, ids::FormKey};
    // OBLIVION_SOURCE_PLUGIN: a snapshot of the source plugin reproduces a regen's discovery.
    let source_path = env_or("OBLIVION_SOURCE_PLUGIN", "C:/Games/Oblivion Remastered/OblivionRemastered/Content/Dev/ObvData/Data/Oblivion.esm");
    let source = Plugin::open(Path::new(&source_path)).unwrap();
    let world = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "ImperialCity.esm".into(), target_localized: false }, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
    let mut raw = plan::source_records(&world).unwrap();
    let selected = editor_id.map(|id| raw.iter().find(|record| record.source_sig == *b"CREA" && source_editor_id(record) == id).expect("source creature").source);
    if let Some(selected) = selected {
        let mut retained = std::collections::BTreeSet::from([selected]);
        loop {
            let before = retained.len();
            for record in raw.iter().filter(|record| record.source_sig == *b"CREA").collect::<Vec<_>>() {
                if !retained.contains(&record.source) { continue; }
                for entry in conv_rules_legacy::translate::fields::view(record).iter().filter(|entry| entry.is(b"CSCR")) {
                    if let Some(key) = entry.sites.iter().find_map(|(_, site)| match site { conv_translate::site::SiteKind::FormRef(key) => Some(*key), _ => None }) { retained.insert(key); }
                }
            }
            if before == retained.len() { break; }
        }
        raw.retain(|record| record.source_sig != *b"CREA" || retained.contains(&record.source));
    }
    let provenance = catalog::CreatureProvenance { game: catalog::LegacyCreatureGame::Oblivion, source_plugin: world.source.name.clone(), precedence: 0 };
    let sources: Vec<_> = raw.iter().map(|record| catalog::LegacyRecordSource { record, provenance: provenance.clone() }).collect();
    let interner = StringInterner::new();
    let records: Vec<_> = raw.iter().filter(|record| conv_rules_legacy::translate::creatures::build::REQUIRED_RUNTIME_DEPENDENCY_SIGNATURES.iter().any(|sig| sig.as_bytes() == record.source_sig))
        .map(|record| legacy::record(&world, record, &interner)).collect();
    let decoded: Vec<_> = records.iter().map(|record| legacy::LegacyRecordSource { record, provenance: provenance.clone() }).collect();
    let planned = plan::plan(&world, &raw, &Default::default(), None).unwrap();
    let expected = raw.iter().filter(|record| record.source_sig == *b"CREA").count();
    if editor_id.is_none() && std::env::var("OBLIVION_SOURCE_PLUGIN").is_err() { assert_eq!(expected, 914); }
    assert_eq!(planned.registry.winning_creatures, expected);
    println!("Oblivion dependencies: {:?}", planned.blocker_counts);
    let assets = std::env::var("OBLIVION_SOURCE_DATA").map(std::path::PathBuf::from)
        .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp/horse-probe/source"));
    let out = std::env::var("OBLIVION_PROBE_OUT").map(std::path::PathBuf::from).unwrap_or_else(|_| assets.parent().unwrap().to_path_buf());
    let evidence = live_builder::build_live_fnv_fo3_creature_recipe_evidence(live_builder::FnvFo3LiveRecipeBuildInput {
        world: &world, raw_records: &sources, winning_records: &decoded, retargeted_sources: &[], dependency_registry: &planned.registry,
        source_data_root: &assets, mod_data_roots: &[],
    }, &interner).unwrap();
    if let Some(label) = editor_id {
        std::fs::write(out.join(format!("{label}-motion.json")), serde_json::to_vec(&evidence.motion_sets).unwrap()).unwrap();
    }
    let mut state = MapperState::new(std::iter::empty(), MapperOptions {
        output_plugin_name: "ImperialCity.esm".into(), source_plugin_name: "Oblivion.esm".into(),
        generated_object_id_floor: 0x200000, ..Default::default()
    });
    // This asset probe reserves dependencies; publication and compiled scripts are checked by conversion_native.
    // Source plugins share object ids (Knights.esp 000CEA beside Oblivion.esm 000CEA); like the run's mapper, give each its own.
    let mut next_local = 0xC0_0000;
    let mut targets = Vec::with_capacity(records.len());
    let mut target_of = std::collections::HashMap::new();
    for record in &records {
        let local = if state.used_object_ids.insert(record.form_key.local) { record.form_key.local } else {
            next_local += 1;
            state.used_object_ids.insert(next_local);
            next_local
        };
        state.source_to_target.insert(record.form_key, FormKey { local, plugin: interner.intern("ImperialCity.esm") });
        target_of.insert((interner.resolve(record.form_key.plugin).unwrap().to_ascii_lowercase(), record.form_key.local), local);
        targets.push(local);
    }
    let reservations: Vec<_> = planned.registry.candidates.iter().map(|row| target_of[&(row.source.plugin.to_ascii_lowercase(), row.source.local)]).collect();
    FormKeyMapper::from_state(&mut state, &interner).lease_allocated_object_ids(reservations).unwrap();
    let actions = live::reserve_actor_actions(&mut state, &interner,
        live_preparations::fnv_fo3_actor_action_reservation_requests(&evidence, &planned.registry, "B21_").unwrap()).unwrap();
    let destinations = live::destinations(&planned.registry);
    let label = editor_id.unwrap_or("all");
    let staging = out.join(format!("{label}-prepared-{}", std::process::id()));
    let prepared = live_preparations::build_live_fnv_fo3_candidate_preparations(live_preparations::FnvFo3LivePreparationBuildInput {
        world: &world, raw_records: &sources, winning_records: &decoded, retargeted_sources: &[], dependency_registry: &planned.registry,
        source_data_root: &assets, mod_data_roots: &[], target_data_root: Path::new("C:/Games/Fallout 4/Data"),
        private_staging_root: &staging, mapper_state: &state,
        compiled_script: &|_, _| Err(conv_core::error::ConversionError::Unsupported("Script compilation is checked by conversion_native; this asset probe supplies no compiled script".into())),
        actor_action_reservations: &actions, destinations: &destinations, editor_id_prefix: "B21_",
        converted_masters: &[], retargeted_records: &Default::default(),
    }, &interner).unwrap();
    let rows: Vec<_> = prepared.candidates.iter().map(|candidate| {
        use conv_rules_legacy::translate::creatures::candidate_adapter::FnvFo3CandidateDisposition as Disposition;
        let result = match &candidate.disposition {
            Disposition::Ready { recipe, .. } => serde_json::json!({"state": "ready", "npc": recipe.projection.base.form_keys.npc}),
            Disposition::Blocked { reasons } => serde_json::json!({"state": "blocked", "reasons": reasons}),
            Disposition::Accounted { reason } => serde_json::json!({"state": "accounted", "reason": reason}),
        };
        serde_json::json!({"source": candidate.source, "family": candidate.family_id, "result": result})
    }).collect();
    std::fs::write(out.join(format!("{label}-preparation-summary.json")), serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
    println!("Oblivion preparations: {}/{} ready, {} accounted", prepared.ready_count, prepared.candidate_count, prepared.accounted_count);
    if editor_id.is_none() && std::env::var("OBLIVION_SOURCE_PLUGIN").is_ok() {
        let summary = String::from_utf8(serde_json::to_vec(&rows).unwrap()).unwrap();
        assert!(!summary.contains("source_plugin_mismatch") && !summary.contains("oblivion_magic_item_conversion_unavailable"));
        assert!(prepared.ready_count >= 817, "{}", prepared.ready_count);
    }
    let mut action_owners = BTreeMap::<&str, usize>::new();
    for candidate in &prepared.candidates {
        if let conv_rules_legacy::translate::creatures::candidate_adapter::FnvFo3CandidateDisposition::Ready { recipe, .. } = &candidate.disposition {
            *action_owners.entry(&candidate.family_id).or_default() += usize::from(!recipe.actor_action_records.is_empty());
        }
    }
    assert!(action_owners.values().all(|&count| count == 1), "Every ready family needs exactly one action owner: {action_owners:?}");
    if editor_id.is_none() {
        let recipes = prepared.candidates.iter().filter_map(|candidate| match &candidate.disposition {
            conv_rules_legacy::translate::creatures::candidate_adapter::FnvFo3CandidateDisposition::Ready { recipe, .. } => Some(recipe.clone()),
            _ => None,
        }).collect();
        let mapped: Vec<_> = raw.iter().filter(|record| conv_rules_legacy::translate::creatures::build::REQUIRED_RUNTIME_DEPENDENCY_SIGNATURES.iter().any(|sig| sig.as_bytes() == record.source_sig))
            .zip(targets.iter().copied()).collect();
        oblivion_record_batch(&world, &mapped, recipes, &mut state, &interner);
    }
    if let Some(selected) = selected {
        let candidate = prepared.candidates.iter().find(|candidate| candidate.source.local == selected.local).expect("prepared creature");
        let conv_rules_legacy::translate::creatures::candidate_adapter::FnvFo3CandidateDisposition::Ready { recipe, .. } = &candidate.disposition else { panic!("See {label}-preparation-summary.json") };
        let projected = recipe.rebuild_projection_closure(&interner).unwrap();
        for signature in ["NPC_", "RACE", "ARMA", "ARMO", "MOVT"] {
            assert!(projected.closure.record(signature).is_some(), "{label} must emit {signature}");
        }
        let npc = projected.closure.record("NPC_").unwrap();
        assert_eq!(npc.form_key.local, recipe.projection.base.form_keys.npc.local);
        println!("{label}: emitted {} FO4 records", projected.closure.records.len());
    }
}

fn oblivion_record_batch(
    world: &conv_translate::world::World,
    mapped: &[(&Cand, u32)],
    mut recipes: Vec<conv_rigs::SourceRigExecutableRecipe>,
    state: &mut conv_legacy_model::formkey_mapper::MapperState,
    interner: &conv_legacy_model::sym::StringInterner,
) {
    use conv_legacy_model::{ids::{FormKey, SigCode}, record::Record, schema::AuthoringSchema, sym::StringInterner};
    use conv_translate::driver::Disposition;
    struct ProbeTarget { masters: Vec<String>, written: rustc_hash::FxHashMap<u32, SigCode> }
    impl conv_rigs::CreatureRecordTarget for ProbeTarget {
        type PreparedBatch = usize;
        type Error = String;
        fn target_masters(&self) -> &[String] { &self.masters }
        fn target_plugin_name(&self) -> &str { "ImperialCity.esm" }
        fn own_record_signatures(&mut self) -> Result<rustc_hash::FxHashMap<u32, SigCode>, String> { Ok(self.written.clone()) }
        fn decode_own_record(&mut self, form_key: &FormKey, _: &AuthoringSchema, _: &StringInterner) -> Result<Record, String> {
            Err(format!("the probe target holds no record {:06X}", form_key.local))
        }
        fn prepare_record_batch(&self, records: Vec<Record>, _: &AuthoringSchema, _: &StringInterner) -> Result<usize, conv_rigs::PrepareRecordBatchFailure> { Ok(records.len()) }
        fn prepared_record_count(batch: &usize) -> usize { *batch }
        fn commit_prepared_record_batch(&mut self, batch: usize) -> usize { batch }
    }
    recipes.sort_by_key(|recipe| recipe.projection.source_primary_identity.stable_key().to_ascii_lowercase());
    let families = recipes.iter().map(|recipe| recipe.rebuild_record_family_batch(interner)).collect::<Result<Vec<_>, _>>().unwrap();
    let mut families = conv_rigs::merge_creature_record_family_batches(families).unwrap();
    conv_rigs::consolidate_legacy_creature_races(&mut families, interner);
    let mut hooks = conv_rules_legacy::translate::oblivion::hooks(world);
    hooks.map = Some(conv_translate::maps::map_step(conv_translate::maps::PairMap::for_pair("oblivion", "fo4").unwrap()));
    let translated = |record: &Cand| {
        let mut c = Cand::new(record.source, record.rec.clone(), record.kinds.clone());
        // The pair map renames what the hooks keep (SLGM/APPA/SGST → MISC).
        for hook in hooks.admit.iter().chain(&hooks.pre).chain(&hooks.map) {
            let outcome = hook(world, &mut c);
            if !c.apply(outcome) { break; }
        }
        // The run reserves wearable addons before translating; this world has none.
        if !matches!(c.disposition, Disposition::Translated | Disposition::VanillaRemapped) && matches!(&record.source_sig, b"ARMO" | b"CLOT") {
            c = Cand::new(record.source, record.rec.clone(), record.kinds.clone());
            conv_rules_legacy::translate::oblivion::armor::validate(world, &mut c);
        }
        SigCode(c.rec.sig)
    };
    let written = mapped.iter()
        .filter(|(_, local)| !state.leased_object_ids.contains(local))
        .map(|(record, local)| (*local, translated(record)))
        .collect();
    let masters = ["Fallout4.esm", "DLCRobot.esm", "DLCworkshop01.esm", "DLCCoast.esm", "DLCworkshop02.esm", "DLCworkshop03.esm", "DLCNukaWorld.esm", "XDI.esm"];
    let mut target = ProbeTarget { masters: masters.map(String::from).to_vec(), written };
    let schema = AuthoringSchema::for_game("fo4").unwrap();
    let batch = conv_rigs::prepare_creature_record_families_batch(&mut target, state, families, &schema, interner)
        .unwrap_or_else(|error| panic!("prepare creature record batch: {error}"));
    println!("Oblivion record batch: {} records", batch.receipt().record_count);
    conv_rigs::prepare_creature_record_commit_batch(batch, "ImperialCity.esm", "fo4", &recipes, &schema, interner)
        .unwrap_or_else(|error| panic!("bind creature record batch to recipes: {error}"));
}

/// The translate stage stops the run on the first creature dependency admission that does not translate
/// (`creature_dependency_terminal`).
#[test]
#[ignore = "requires installed Oblivion source"]
fn oblivion_installed_admissions_translate() {
    use std::{path::Path, sync::Arc};
    use conv_core::plugin::Plugin;
    use conv_translate::driver::{Cand, Disposition};
    use conv_translate::world::{RunConfig, World};
    use conv_rules_legacy::translate::creatures::plan;
    let source_path = env_or("OBLIVION_SOURCE_PLUGIN", "C:/Games/Oblivion Remastered/OblivionRemastered/Content/Dev/ObvData/Data/Oblivion.esm");
    let world = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "ImperialCity.esm".into(), target_localized: false }, Arc::new(Plugin::open(Path::new(&source_path)).unwrap()), false, Default::default(), Vec::new(), Vec::new()).unwrap();
    let raw = plan::source_records(&world).unwrap();
    let planned = plan::plan(&world, &raw, &Default::default(), None).unwrap();
    let hooks = conv_rules_legacy::translate::oblivion::hooks(&world);
    let by_key: std::collections::HashMap<_, _> = raw.iter().map(|record| (record.source, record)).collect();
    let mut failures = Vec::new();
    for admission in &planned.admissions {
        let Some(record) = by_key.get(&admission.key) else { failures.push(format!("{:06X} not enumerated", admission.key.local)); continue };
        let mut c = Cand::new(record.source, record.rec.clone(), record.kinds.clone());
        for hook in hooks.admit.iter().chain(&hooks.pre) {
            let outcome = hook(&world, &mut c);
            if !c.apply(outcome) { break; }
        }
        // The run seeds magic effects and reserves armor addons and arrow projectiles before translating; this world has none.
        let seeded_by_the_run = c.warnings.last().is_some_and(|w| w.contains("magic effects were not seeded")
            || w.contains("has no reserved armor addon") || w.contains("has no reserved projectile"));
        if !matches!(c.disposition, Disposition::Translated | Disposition::VanillaRemapped) && !seeded_by_the_run {
            failures.push(format!("{} {:06X} {:?} owners={} {:?}", String::from_utf8_lossy(&admission.sig), admission.key.local, c.disposition, admission.owner_family_ids.len(), c.warnings.last()));
        }
    }
    println!("{} admissions, {} do not translate", planned.admissions.len(), failures.len());
    for failure in &failures { println!("{failure}"); }
    assert!(failures.is_empty());
}

fn source_editor_id(record: &conv_translate::driver::Cand) -> String {
    conv_rules_legacy::translate::fields::view(record).into_iter().find(|entry| entry.is(b"EDID")).and_then(|entry| entry.text()).unwrap_or_default()
}

/// discover_creature_corpus reuses the recipe evidence plan_creature_dependencies built. Each phase loads its own world from
/// the merged source; this builds both registries as the two phases do and the evidence twice, and requires equal results.
///
/// `B21_FNV_MERGED_ESM` is a regen's merged FalloutNV.esm, `B21_LEGACY_DATA_ROOT` an extracted tree.
#[test]
#[ignore = "reads the merged FNV source and extracted creature assets"]
fn fnv_fo3_plan_and_discover_build_the_same_recipe_evidence() {
    use std::{collections::BTreeSet, sync::Arc};
    use conv_core::plugin::Plugin;
    use conv_translate::world::{RunConfig, World};
    use conv_rules_legacy::translate::creatures::{build, catalog, dependencies, legacy, live_builder, plan};
    let esm = PathBuf::from(std::env::var("B21_FNV_MERGED_ESM").unwrap());
    let data_root = PathBuf::from(std::env::var("B21_LEGACY_DATA_ROOT").unwrap());
    let interner = conv_legacy_model::sym::StringInterner::new();
    let excluded = BTreeSet::new();
    let world_of = || {
        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "FalloutNV.esm".into(), target_localized: false };
        World::new(config, Arc::new(Plugin::open(&esm).unwrap()), false, Default::default(), Vec::new(), Vec::new()).unwrap()
    };
    let evidence_json = |world: &World, raw: &[Cand], registry: &dependencies::FnvFo3CreatureDependencyRegistry| {
        let provenance = catalog::CreatureProvenance { game: LegacyCreatureGame::Fnv, source_plugin: world.source.name.clone(), precedence: 0 };
        let sources: Vec<_> = raw.iter().map(|record| catalog::LegacyRecordSource { record, provenance: provenance.clone() }).collect();
        let records: Vec<_> = raw.iter().filter(|record| build::REQUIRED_RUNTIME_DEPENDENCY_SIGNATURES.iter().any(|sig| sig.as_bytes() == record.source_sig))
            .map(|record| legacy::record(world, record, &interner)).collect();
        let decoded: Vec<_> = records.iter().map(|record| legacy::LegacyRecordSource { record, provenance: provenance.clone() }).collect();
        let evidence = live_builder::build_live_fnv_fo3_creature_recipe_evidence(live_builder::FnvFo3LiveRecipeBuildInput {
            world, raw_records: &sources, winning_records: &decoded, retargeted_sources: &[], dependency_registry: registry,
            source_data_root: &data_root, mod_data_roots: &[],
        }, &interner).unwrap();
        serde_json::to_string(&serde_json::json!([evidence.motion_families, evidence.motion_sets, evidence.movement_issues, evidence.graph_contracts, evidence.recipe_registry])).unwrap()
    };

    let plan_world = world_of();
    let plan_raw = plan::source_records(&plan_world).unwrap();
    let planned = plan::dependency_registry(&plan_world, &plan_raw, &excluded).unwrap();
    let planned_evidence = evidence_json(&plan_world, &plan_raw, &planned);

    let discover_world = world_of();
    let discover_raw = plan::source_records(&discover_world).unwrap();
    let provenance = catalog::CreatureProvenance { game: LegacyCreatureGame::Fnv, source_plugin: discover_world.source.name.clone(), precedence: 0 };
    let sources: Vec<_> = discover_raw.iter().map(|record| catalog::LegacyRecordSource { record, provenance: provenance.clone() }).collect();
    let load_orders = [dependencies::LegacyPluginLoadOrder { game: LegacyCreatureGame::Fnv, source_plugin: discover_world.source.name.clone(), source_master_names: discover_world.source.masters.clone() }];
    let discovered = build::build_creature_dependency_registry(&discover_world, &sources, &load_orders, &excluded).unwrap();
    assert!(planned == discovered, "the two phases' registries differ");
    let discovered_evidence = evidence_json(&discover_world, &discover_raw, &discovered);
    println!("registry: {} candidates, {} records; evidence JSON {} bytes", planned.candidates.len(), planned.records.len(), planned_evidence.len());
    assert!(planned_evidence == discovered_evidence, "the recipe evidence differs between two builds");
}

use std::path::PathBuf;

use conv_rules_legacy::creature::{appearance, npc_appearance, race_appearance};
use conv_rules_legacy::translate::creatures::catalog::{LegacyCreatureGame, StableFormKey};
use conv_rules_legacy::translate::fields::view;
use conv_translate::default::Decoder;
use conv_translate::driver::Cand;
use conv_translate::baseline::gate::capture_world;
use conv_translate::baseline::load::Capture;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

#[test]
#[ignore]
fn creature_sources_decode_like_the_old_evidence() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("fnvfo3-fo4");
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
    let decoder = Decoder::new(&world);
    let decode = |raw: u32| {
        let d = decoder.decode(&world, &world.source.read(raw).unwrap());
        Cand::new(d.trec.key, d.trec, d.kinds)
    };

    let mut races: BTreeMap<String, u32> = BTreeMap::new();
    let mut alternates = 0;
    for &raw in world.source.form_ids(b"RACE") {
        let c = decode(raw);
        let key = StableFormKey::of(&world, c.source);
        match race_appearance::decode_legacy_race_face_assets(&world, LegacyCreatureGame::Fnv, &key, &view(&c)) {
            Ok(e) => {
                alternates += e.male.rows.iter().chain(&e.female.rows).map(|r| r.alternate_textures.len()).sum::<usize>();
                *races.entry("ok".into()).or_default() += 1;
            }
            Err(e) => *races.entry(e.reason_code).or_default() += 1,
        }
    }
    println!("RACE face assets: {races:?}, alternate textures {alternates}");
    assert!(races.get("ok").copied().unwrap_or(0) > 0, "no source RACE decodes");
    assert!(!races.keys().any(|k| k.ends_with("_shape")), "a shape error means a decoder kind the old code did not see: {races:?}");

    for (sig, reasons) in [(b"EYES", true), (b"HAIR", false)] {
        let mut out: BTreeMap<Vec<String>, u32> = BTreeMap::new();
        for &raw in world.source.form_ids(sig) {
            let c = decode(raw);
            let s = if reasons { appearance::classify_legacy_eye(sig, &view(&c)) } else { appearance::classify_legacy_hair(sig, &view(&c)) };
            *out.entry(s.reason_codes).or_default() += 1;
        }
        println!("{}: {out:?}", String::from_utf8_lossy(sig));
    }

    let cands: Vec<Cand> = [b"NPC_", b"EYES", b"HAIR"].into_iter().flat_map(|sig| world.source.form_ids(sig).to_vec()).map(decode).collect();
    let records: npc_appearance::LegacyRecords<'_> = cands.iter().map(|c| ((LegacyCreatureGame::Fnv, StableFormKey::of(&world, c.source)), c)).collect();
    let mut npcs: BTreeMap<String, u32> = BTreeMap::new();
    for c in cands.iter().filter(|c| c.rec.sig == *b"NPC_") {
        let key = StableFormKey::of(&world, c.source);
        let reason = match npc_appearance::build_legacy_npc_appearance_evidence(&world, LegacyCreatureGame::Fnv, &key, &records) {
            Ok(_) => "ok".to_string(),
            Err(e) => e.reason_code,
        };
        *npcs.entry(reason).or_default() += 1;
    }
    println!("NPC_ appearance evidence: {npcs:?}");
    assert!(!npcs.keys().any(|k| k.ends_with("form_key_shape_unverified") || k.ends_with("byte_field_shape_unverified")),"a shape error means a decoder kind the old code did not see: {npcs:?}");
}

/// Every FNV/FO3 creature ragdoll's animation skeleton must equal the recipe's (conv_anims) one bone for bone, or the
/// strict executor rejects the family (`ragdoll_skeleton_mismatch`, FNV mirelurk skeleton2.nif).
#[test]
#[ignore = "requires extracted FNV/FO3 meshes (FNV_EXTRACTED_DIR, FO3_EXTRACTED_DIR)"]
fn fnv_fo3_ragdoll_animation_skeletons_match_recipe_skeletons() {
    fn skeleton_nifs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                skeleton_nifs(&path, out);
            } else if path.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
                let name = name.to_ascii_lowercase();
                name.starts_with("skeleton") && name.ends_with(".nif")
            }) {
                out.push(path);
            }
        }
    }
    let mut nifs = Vec::new();
    for var in ["FNV_EXTRACTED_DIR", "FO3_EXTRACTED_DIR"] {
        if let Some(root) = std::env::var_os(var) {
            skeleton_nifs(&std::path::Path::new(&root).join("meshes"), &mut nifs);
        }
    }
    let (mut checked, mut mismatched) = (0, Vec::new());
    for path in &nifs {
        let Ok(nif) = nif_core_native::model::NifFile::load(path) else { continue };
        let Ok(ragdoll) = nif_core_native::creature_ragdoll::extract_fnv_fo3_creature_ragdoll(&nif) else { continue };
        let recipe = conv_anims::skeleton::extract_nif_skeleton(&nif, "skeleton", true).unwrap();
        let recipe_bones = recipe.bones.iter().map(|bone| (bone.name.clone(), bone.parent_index)).collect::<Vec<_>>();
        let ragdoll_bones = ragdoll
            .animation_skeleton
            .bones
            .iter()
            .map(|bone| (bone.name.clone(), bone.parent.map_or(-1, |parent| parent as i32)))
            .collect::<Vec<_>>();
        checked += 1;
        let lowered = havok_native::convert::creature_ragdoll::lower_primitive_shapes_to_fo4_convex_hulls(&ragdoll, 12).unwrap();
        havok_native::convert::creature_ragdoll::reconstruct_fo4_creature_ragdoll_packfile(&lowered)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        if recipe_bones != ragdoll_bones {
            mismatched.push(path.display().to_string());
        }
    }
    println!("checked {checked} ragdoll skeletons of {}", nifs.len());
    assert!(checked > 0, "no FNV/FO3 ragdoll skeletons found");
    assert!(mismatched.is_empty(), "{} mismatched: {mismatched:#?}", mismatched.len());
}

/// Expected creature record counts after `conv_rigs::consolidate_legacy_creature_races`: one RACE (and BPTD) per
/// game-agnostic skeleton path, one skin ARMO per distinct (skeleton, body NIF set), one NPC_ per CREA (plus template
/// variants, not counted here). Reads the installed masters (`FO3_DIR`, `FNV_DIR`).
#[test]
#[ignore = "requires installed Fallout 3 and New Vegas masters"]
fn fnv_fo3_creature_family_race_counts() {
    use std::collections::BTreeSet;
    let games = [
        ("fo3", env_or("FO3_DIR", "C:/Games/Fallout 3 goty"), &["Fallout3.esm", "Anchorage.esm", "ThePitt.esm", "BrokenSteel.esm", "PointLookout.esm", "Zeta.esm"][..]),
        ("fnv", env_or("FNV_DIR", "C:/Games/Fallout New Vegas"), &["FalloutNV.esm", "DeadMoney.esm", "HonestHearts.esm", "OldWorldBlues.esm", "LonesomeRoad.esm", "GunRunnersArsenal.esm", "CaravanPack.esm", "ClassicPack.esm", "MercenaryPack.esm", "TribalPack.esm"][..]),
    ];
    let text = |data: &[u8]| String::from_utf8_lossy(data).trim_end_matches('\0').replace('/', "\\").to_ascii_lowercase();
    let (mut creatures, mut skeletons, mut per_game, mut skins) = (BTreeMap::<&str, usize>::new(), BTreeMap::<String, BTreeSet<&str>>::new(), BTreeSet::new(), BTreeSet::new());
    for (game, dir, plugins) in games {
        for name in plugins {
            let Ok(plugin) = conv_core::plugin::Plugin::open(&PathBuf::from(&dir).join("Data").join(name)) else { continue };
            for &raw in plugin.form_ids(b"CREA") {
                if raw >> 24 != plugin.own_index() {
                    continue;
                }
                let record = plugin.read(raw).unwrap();
                *creatures.entry(game).or_default() += 1;
                let Some(model) = record.subs.iter().find(|sub| &sub.sig == b"MODL").map(|sub| text(&sub.data)) else { continue };
                let bodies = record.subs.iter().find(|sub| &sub.sig == b"NIFZ").map(|sub| sub.data.split(|byte| *byte == 0).filter(|part| !part.is_empty()).map(text).collect::<Vec<_>>()).unwrap_or_default();
                skeletons.entry(model.clone()).or_default().insert(game);
                per_game.insert((game, model.clone()));
                skins.insert((model, bodies));
            }
        }
    }
    let shared = skeletons.values().filter(|games| games.len() > 1).count();
    println!("CREA {creatures:?}; skeletons per game {} -> family RACE/BPTD {} ({shared} shared by FO3 and FNV); skin ARMO <= {}",
        per_game.len(), skeletons.len(), skins.len());
    for (skeleton, games) in &skeletons {
        println!("  {skeleton} {games:?}");
    }
    assert!(skeletons.len() < per_game.len() && skeletons.len() < 100);
}
