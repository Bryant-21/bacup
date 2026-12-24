//! The live creature cluster against a dump of the previous implementation (`CREATURE_LIVE_OLD` = its output dir), on the recorded FNV capture's source. Both sides
//! take the capture's final mapper as the post-translation mapper, reserve the creature plan's `NPC_`s
//! and the Actor Action records on it in the same order, and stub the compiled-script callback.
//! Compares the recipe evidence, the reservations, the preparation registry (recipes, closures and
//! converted-artifact lists), the records each Ready recipe rebuilds and every staged file, at 1 and
//! `CREATURE_LIVE_WORKERS` (default 8) workers.
//!
//! `CREATURE_LIVE_OLD=<dir> CREATURE_LIVE_NEW=<dir> cargo test -p conv_rules_legacy --release --test creature_live_parity -- --ignored --nocapture`

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions, MapperState};
use conv_legacy_model::ids::FormKey as OldKey;
use conv_legacy_model::sym::StringInterner;
use conv_rules_legacy::translate::creatures::build::build_creature_dependency_registry;
use conv_rules_legacy::translate::creatures::catalog::{self, CreatureProvenance, LegacyCreatureGame};
use conv_rules_legacy::translate::creatures::dependencies::LegacyPluginLoadOrder;
use conv_rules_legacy::translate::creatures::legacy::{self, render_record};
use conv_rules_legacy::translate::creatures::live::{self, LiveRecipeDiagnostics};
use conv_rules_legacy::translate::creatures::live_builder::{build_live_fnv_fo3_creature_recipe_evidence, FnvFo3LiveRecipeBuildInput};
use conv_rules_legacy::translate::creatures::live_preparations::{build_live_fnv_fo3_candidate_preparations, fnv_fo3_actor_action_reservation_requests, FnvFo3LivePreparationBuildInput};
use conv_rules_legacy::translate::creatures::candidate_adapter::FnvFo3CandidateDisposition;
use conv_rules_legacy::translate::creatures::plan::source_records;
use conv_rules_legacy::translate::creatures::recipe::FamilyRecipeDisposition;
use conv_rules_legacy::translate::creatures::source_idles::selected_source_idle_routes;
use conv_translate::baseline::gate::capture_world;
use conv_translate::baseline::load::Capture;
use serde_json::{json, Value};

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn fk(key: OldKey, interner: &StringInterner) -> String {
    format!("{:06X}@{}", key.local, interner.resolve(key.plugin).unwrap_or(""))
}

fn parse_key(text: &str, interner: &StringInterner) -> OldKey {
    let (local, plugin) = text.split_once('@').unwrap();
    OldKey { local: u32::from_str_radix(local, 16).unwrap(), plugin: interner.intern(plugin) }
}

fn mapper_state(side: &Value, interner: &StringInterner) -> MapperState {
    let m = &side["mapper"];
    let options = MapperOptions { output_plugin_name: "FalloutNV.esm".into(), source_plugin_name: "FalloutNV.esm".into(), ..MapperOptions::default() };
    let mut state = MapperState::new(std::iter::empty(), options);
    for pair in m["source_to_target"].as_array().unwrap() {
        state.source_to_target.insert(parse_key(pair[0].as_str().unwrap(), interner), parse_key(pair[1].as_str().unwrap(), interner));
    }
    state.next_object_id = m["next_object_id"].as_u64().unwrap() as u32;
    let ids = |key: &str| m[key].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect::<rustc_hash::FxHashSet<u32>>();
    state.used_object_ids = ids("used_object_ids");
    state.reserved_generated_object_ids = ids("reserved_generated_object_ids");
    state.leased_object_ids = ids("leased_object_ids");
    state
}

fn sorted_keys(keys: Vec<OldKey>, interner: &StringInterner) -> Vec<OldKey> {
    let mut keys = keys;
    keys.sort_by_key(|k| (interner.resolve(k.plugin).unwrap_or_default().to_ascii_lowercase(), k.local));
    keys.dedup();
    keys
}

fn reserve(state: &mut MapperState, interner: &StringInterner, sources: &[OldKey]) -> Vec<(OldKey, OldKey)> {
    // The capture translated the ancillary NPC_s (only CREA/ACRE were fenced): those keep their capture
    // mapping.
    let mapped = sources.iter().map(|s| state.source_to_target.get(s).copied()).collect::<Vec<_>>();
    let mut mapper = FormKeyMapper::from_state(state, interner);
    let mut out = Vec::new();
    let mut fresh = Vec::new();
    for (&source, existing) in sources.iter().zip(mapped) {
        let target = existing.unwrap_or_else(|| {
            let target = mapper.allocate_generated();
            mapper.add_mapping(source, target);
            fresh.push(target.local);
            target
        });
        out.push((source, target));
    }
    drop(mapper);
    FormKeyMapper::from_state(state, interner).lease_allocated_object_ids(fresh).unwrap();
    out
}

fn hash_tree(root: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let relative = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(relative, blake3::hash(&fs::read(&path).unwrap()).to_hex().to_string());
            }
        }
    }
    out
}

fn dump(world: &conv_translate::world::World, out: &Path, side: &Value) {
    fs::create_dir_all(out).unwrap();
    let extracted = PathBuf::from(env_or("CREATURE_LIVE_EXTRACTED", concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted")));
    let started = std::time::Instant::now();
    let records = source_records(world).unwrap();
    let interner = StringInterner::new();
    let provenance = CreatureProvenance { game: LegacyCreatureGame::Fnv, source_plugin: world.source.name.clone(), precedence: 0 };
    let raw = records.iter().map(|record| catalog::LegacyRecordSource { record, provenance: provenance.clone() }).collect::<Vec<_>>();
    let old_records = records.iter().map(|c| legacy::record(world, c, &interner)).collect::<Vec<_>>();
    let sources = old_records.iter().map(|record| legacy::LegacyRecordSource { record, provenance: provenance.clone() }).collect::<Vec<_>>();
    let load_orders = [LegacyPluginLoadOrder { game: LegacyCreatureGame::Fnv, source_plugin: world.source.name.clone(), source_master_names: world.source.masters.clone() }];
    let dependency = build_creature_dependency_registry(world, &raw, &load_orders, &BTreeSet::new()).unwrap();
    println!("  registry {:.0} s", started.elapsed().as_secs_f64());

    let source_data_root = live::legacy_namespaced_source_data_root(&extracted, LegacyCreatureGame::Fnv);
    let evidence = build_live_fnv_fo3_creature_recipe_evidence(
        FnvFo3LiveRecipeBuildInput { world, raw_records: &raw, winning_records: &sources, retargeted_sources: &[], dependency_registry: &dependency, source_data_root: &source_data_root, mod_data_roots: &[] },
        &interner,
    )
    .unwrap();
    let routes = evidence
        .recipe_registry
        .families
        .iter()
        .filter(|family| matches!(family.disposition, FamilyRecipeDisposition::Ready))
        .flat_map(|family| selected_source_idle_routes(family).into_iter().map(|(source, path)| (family.rig.clone(), source, path)))
        .collect::<Vec<_>>();
    let routes_json = routes.iter().map(|(rig, source, path)| json!([rig, source.to_string(), path])).collect::<Vec<_>>();
    fs::write(out.join("evidence.json"), serde_json::to_vec_pretty(&json!({"diagnostics": LiveRecipeDiagnostics::of(&evidence), "routes": routes_json})).unwrap()).unwrap();
    println!("  evidence {:.0} s: {} families, {} routes", started.elapsed().as_secs_f64(), evidence.recipe_registry.families.len(), routes.len());

    let mut state = mapper_state(side, &interner);
    let primary = sorted_keys(dependency.candidates.iter().map(|c| OldKey { local: c.source.local, plugin: interner.intern(&c.source.plugin) }).collect(), &interner);
    assert_eq!(primary.len(), dependency.winning_creatures);
    let ancillary = sorted_keys(dependency.records.iter().filter(|r| r.signature == "NPC_").map(|r| OldKey { local: r.source.local, plugin: interner.intern(&r.source.plugin) }).collect(), &interner);
    let primary_reserved = reserve(&mut state, &interner, &primary);
    let ancillary_reserved = reserve(&mut state, &interner, &ancillary);
    let requests = fnv_fo3_actor_action_reservation_requests(&evidence, &dependency, "B21_").unwrap();
    let actions = live::reserve_actor_actions(&mut state, &interner, requests).unwrap();
    let reservations = json!({
        "primary": primary_reserved.iter().map(|(s, t)| [fk(*s, &interner), fk(*t, &interner)]).collect::<Vec<_>>(),
        "ancillary": ancillary_reserved.iter().map(|(s, t)| [fk(*s, &interner), fk(*t, &interner)]).collect::<Vec<_>>(),
        "actions": actions.iter().map(|a| json!([a.family_id, a.requirement, a.editor_id, fk(a.target, &interner)])).collect::<Vec<_>>(),
        "next_object_id": state.next_object_id,
    });
    fs::write(out.join("reservations.json"), serde_json::to_vec_pretty(&reservations).unwrap()).unwrap();

    let destinations = live::destinations(&dependency);
    let work_root = PathBuf::from(env_or("CREATURE_LIVE_WORK", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../creature-live-proof/work")));
    let _ = fs::remove_dir_all(&work_root);
    fs::create_dir_all(&work_root).unwrap();
    let fo4_data = PathBuf::from(env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"));
    let no_scripts = |_: OldKey, _: OldKey| -> Result<conv_rigs::CreatureNpcScriptAttachment, conv_core::error::ConversionError> { Err("live parity harness: no compiled FNV creature scripts".into()) };
    let prepared = build_live_fnv_fo3_candidate_preparations(
        FnvFo3LivePreparationBuildInput {
            world,
            raw_records: &raw,
            winning_records: &sources,
            retargeted_sources: &[],
            dependency_registry: &dependency,
            source_data_root: &source_data_root,
            mod_data_roots: &[],
            target_data_root: &fo4_data,
            private_staging_root: &work_root,
            mapper_state: &state,
            compiled_script: &no_scripts,
            actor_action_reservations: &actions,
            destinations: &destinations,
            editor_id_prefix: "B21_",
            converted_masters: &[],
            retargeted_records: &Default::default(),
        },
        &interner,
    )
    .unwrap();
    println!("  preparations {:.0} s: {} ready, {} accounted, {} blocked", started.elapsed().as_secs_f64(), prepared.ready_count, prepared.accounted_count, prepared.blocked_count);
    let work_text = work_root.to_string_lossy().to_string();
    let text = serde_json::to_string_pretty(&prepared).unwrap();
    let text = text.replace(&work_text.replace('\\', "\\\\"), "<WORK>").replace(&work_text, "<WORK>");
    fs::write(out.join("preparations.json"), text).unwrap();
    fs::write(out.join("preparation_registry.json"), serde_json::to_vec_pretty(&live::preparation_registry(&prepared, LegacyCreatureGame::Fnv).unwrap()).unwrap()).unwrap();

    let mut text = String::new();
    for candidate in &prepared.candidates {
        let FnvFo3CandidateDisposition::Ready { recipe, additional_branches, .. } = &candidate.disposition else { continue };
        for recipe in std::iter::once(recipe).chain(additional_branches.iter().map(|b| &b.recipe)) {
            let batch = recipe.rebuild_record_family_batch(&interner).unwrap();
            text.push_str(&format!("== family {} source {}\n", batch.family_id, recipe.projection.source_primary_identity.stable_key()));
            for closure in &batch.closures {
                for record in &closure.closure.records {
                    text.push_str(&render_record(record, &interner));
                }
            }
        }
    }
    fs::write(out.join("records.txt"), text).unwrap();
    fs::write(out.join("work_files.json"), serde_json::to_vec_pretty(&hash_tree(&work_root)).unwrap()).unwrap();
    println!("  done {:.0} s", started.elapsed().as_secs_f64());
}

fn in_pool<T: Send>(threads: usize, f: impl FnOnce() -> T + Send) -> T {
    rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap().install(f)
}

fn compare(old: &Path, new: &Path) -> usize {
    let mut differences = 0;
    for name in ["evidence.json", "reservations.json", "preparations.json", "preparation_registry.json", "records.txt", "work_files.json"] {
        let (a, b) = (fs::read(old.join(name)).expect("old dump file"), fs::read(new.join(name)).expect("new dump file"));
        // records.txt is empty when no candidate reaches Ready (the recorded FNV source).
        let same = if name.ends_with(".json") { serde_json::from_slice::<Value>(&a).ok() == serde_json::from_slice::<Value>(&b).ok() } else { a == b };
        println!("{name:26} old {:>11} new {:>11} {}", a.len(), b.len(), if same { "equal" } else { "DIFFER" });
        differences += usize::from(!same);
    }
    differences
}

#[test]
#[ignore]
fn live_cluster_matches_the_old_one() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("fnvfo3-fo4");
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
    let side = cap.side_state().unwrap();
    let old = PathBuf::from(env_or("CREATURE_LIVE_OLD", ""));
    let new = PathBuf::from(env_or("CREATURE_LIVE_NEW", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../creature-live-proof/new")));
    let workers: usize = env_or("CREATURE_LIVE_WORKERS", "8").parse().unwrap();
    let mut differences = 0;
    for threads in [1, workers] {
        let out = new.join(format!("w{threads}"));
        println!("{threads} worker(s):");
        in_pool(threads, || dump(&world, &out, &side));
        differences += compare(&old, &out);
    }
    assert_eq!(differences, 0);
}

/// why the widened driver run stops at `creature_dependency_terminal:IDLE:13A23E:failed`.
#[test]
#[ignore]
fn idle_13a23e_lowering() {
    use conv_rules_legacy::translate::idles::{classify_legacy_idle, lower_source_idle, IdleBinding};
    use conv_rules_legacy::translate::Family;
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("fnvfo3-fo4");
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
    let mut records = source_records(&world).unwrap();
    for local in [0x13A23E_u32, 0x13A237, 0x13A23B] {
        let c = records.iter_mut().find(|c| c.source.local == local && &c.rec.sig == b"IDLE").unwrap();
        println!("IDLE {local:06X} kinds {:?} classify {:?}", c.kinds, classify_legacy_idle(c, Family::Fnv));
        for sub in c.rec.subs.iter().filter(|s| &s.sig == b"CTDA" || &s.sig == b"CTDT") {
            println!("  {} len {} function {}", String::from_utf8_lossy(&sub.sig), sub.data.len(), u16::from_le_bytes(sub.data[8..10].try_into().unwrap()));
        }
        let binding = IdleBinding { source_kf: "creatures/NVMrHouse/IdleAnims".into(), previous: None, behavior_path: String::new(), event: String::new(), dynamic_clip: None, on_command: false };
        println!("  lower: {:?}", lower_source_idle(&world, c, &binding, Family::Fnv));
    }
}
