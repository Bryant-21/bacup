//! The raw-record creature planner against the previous implementation, on the recorded FNV capture's source. The old
//! side's dump is given by `CREATURE_PLAN_OLD`; its IDLE routes are fed to the new planner because they come from the live
//! recipe builder, which this test does not cover.
//!
//! `CREATURE_PLAN_OLD=<old dump> cargo test -p conv_rules_legacy --release --test creature_plan_parity -- --ignored --nocapture`

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use conv_rules_legacy::translate::creatures::catalog::{build_creature_corpus_plan, CreatureCatalogOptions, CreatureProvenance, LegacyCreatureGame, LegacyRecordSource, RigFamilyKey, StableFormKey};
use conv_rules_legacy::translate::creatures::plan::{plan, source_records, IdleRoute};
use conv_rules_legacy::translate::creatures::templates::resolve_template_plan;
use conv_translate::baseline::gate::capture_world;
use conv_translate::baseline::load::Capture;
use conv_translate::site::FormKey;
use conv_translate::world::World;
use serde_json::{json, Value};

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn fk(world: &World, key: FormKey) -> String {
    format!("{:06X}@{}", key.local, world.names.name(key.plugin).to_ascii_lowercase())
}

fn parse_stable(text: &str) -> StableFormKey {
    let (local, plugin) = text.split_once('@').unwrap();
    StableFormKey { local: u32::from_str_radix(local, 16).unwrap(), plugin: plugin.to_string() }
}

fn routes_of(old: &Value) -> Vec<IdleRoute> {
    old["routes"].as_array().unwrap().iter().map(|r| {
        let rig: RigFamilyKey = serde_json::from_value(r[0].clone()).unwrap();
        (rig, parse_stable(r[1].as_str().unwrap()), r[2].as_str().unwrap().to_string())
    }).collect()
}

fn dump(world: &World, routes: &[IdleRoute]) -> Value {
    let records = source_records(world).unwrap();
    let plan = plan(world, &records, &BTreeSet::new(), Some(routes)).unwrap();
    let admissions = plan.admissions.iter().map(|a| {
        let idle = a.legacy_idle.as_ref().map(|b| json!({
            "source_kf": b.source_kf,
            "previous": b.previous.map(|p| fk(world, p)),
            "behavior_path": b.behavior_path,
            "event": b.event,
        }));
        json!({"key": fk(world, a.key), "sig": String::from_utf8_lossy(&a.sig), "owners": a.owner_family_ids, "idle": idle})
    }).collect::<Vec<_>>();
    let by_key = records.iter().map(|c| (StableFormKey::of(world, c.source), c)).collect::<BTreeMap<_, _>>();
    let templates = by_key.iter().filter(|(_, c)| &c.source_sig == b"CREA").map(|(key, _)| {
        let plan = resolve_template_plan(world, key, LegacyCreatureGame::Fnv, &by_key);
        (key.to_string(), match plan { Ok(p) => serde_json::to_value(p).unwrap(), Err(e) => json!({"error": e}) })
    }).collect::<serde_json::Map<_, _>>();
    let provenance = CreatureProvenance { game: LegacyCreatureGame::Fnv, source_plugin: world.source.name.clone(), precedence: 0 };
    let sources = records.iter().map(|record| LegacyRecordSource { record, provenance: provenance.clone() }).collect::<Vec<_>>();
    let extracted = PathBuf::from(env_or("CREATURE_PLAN_EXTRACTED", concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted")));
    let corpus = build_creature_corpus_plan(world, &sources, CreatureCatalogOptions { mesh_root: Some(&extracted), mod_data_roots: &[] });
    json!({
        "corpus": format!("{corpus:#?}"),
        "registry": plan.registry,
        "admissions": admissions,
        "registry_admissions": plan.registry_admissions,
        "primary": plan.primary.iter().map(|k| fk(world, *k)).collect::<Vec<_>>(),
        "ancillary": plan.ancillary.iter().map(|k| fk(world, *k)).collect::<Vec<_>>(),
        "blocker_counts": plan.blocker_counts,
        "templates": templates,
    })
}

// The two harnesses spell plugin names in dump keys differently (`FalloutNV.esm` / `falloutnv.esm`);
// planner values are compared exactly apart from that.
fn fold(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(s.to_ascii_lowercase()),
        Value::Array(a) => Value::Array(a.iter().map(fold).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.to_ascii_lowercase(), fold(v))).collect()),
        other => other.clone(),
    }
}

fn in_pool<T: Send>(threads: usize, f: impl FnOnce() -> T + Send) -> T {
    rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap().install(f)
}

#[test]
#[ignore]
fn creature_plan_matches_the_old_planner() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("fnvfo3-fo4");
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let world = capture_world(&cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
    let old: Value = serde_json::from_slice(&std::fs::read(env_or("CREATURE_PLAN_OLD", "")).unwrap()).unwrap();
    let routes = routes_of(&old);
    let started = std::time::Instant::now();
    let one = in_pool(1, || dump(&world, &routes));
    println!("1 worker: {:.1} s", started.elapsed().as_secs_f64());
    let started = std::time::Instant::now();
    // Whole-plugin runs default to 8 workers; set CREATURE_PLAN_WORKERS to compare against a different count.
    let workers: usize = env_or("CREATURE_PLAN_WORKERS", "8").parse().unwrap();
    let many = in_pool(workers, || dump(&world, &routes));
    println!("{workers} workers: {:.1} s", started.elapsed().as_secs_f64());
    assert!(one == many, "1 vs {workers} workers differ");
    if let Ok(out) = std::env::var("CREATURE_PLAN_NEW") {
        std::fs::write(Path::new(&out), serde_json::to_vec_pretty(&one).unwrap()).unwrap();
    }
    let mut differences = 0;
    for part in ["corpus", "registry", "admissions", "registry_admissions", "primary", "ancillary", "blocker_counts", "templates"] {
        let same = fold(&old[part]) == fold(&one[part]);
        let count = |v: &Value| v.as_array().map(Vec::len).or_else(|| v.as_object().map(|o| o.len())).unwrap_or(0);
        println!("{part:18} old {:>6} new {:>6} {}", count(&old[part]), count(&one[part]), if same { "equal" } else { "DIFFER" });
        differences += usize::from(!same);
    }
    println!("registry hash old {} new {}", old["registry"]["content_hash_blake3"], one["registry"]["content_hash_blake3"]);
    assert_eq!(differences, 0);
}
