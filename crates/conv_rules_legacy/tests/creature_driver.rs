//! The whole driver on the recorded FNV dump with CREA/ACRE admitted (no `--exclude-record`), the creature plan's admissions
//! installed in lane C and its `NPC_` reservations made. Reports where the run stops (`fail_closed`) and what the widened
//! run does with the admitted records. IDLE routes come from the previous planner's dump (`CREATURE_PLAN_OLD`, see
//! `creature_plan_parity`) or, without it, from the live recipe builder.
//!
//! `CREATURE_PLAN_OLD=<old dump> cargo test -p conv_rules_legacy --release --test creature_driver -- --ignored --nocapture`
//! (`CREATURE_PLAN_DRIVER=closed,widened` picks the runs.)

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use conv_core::plugin::{Plugin, Sig};
use conv_rules_legacy::translate::creatures::catalog::{RigFamilyKey, StableFormKey};
use conv_rules_legacy::translate::creatures::live;
use conv_rules_legacy::translate::creatures::plan::{plan, source_records, IdleRoute};
use conv_rules_legacy::translate::gate_c::preflight_from_masters;
use conv_rules_legacy::translate::hooks;
use conv_rules_legacy::translate::lane_c::{self, finish, install, LegacyRun};
use conv_rules_legacy::translate::seed::{reserve_creature_npcs, seed_mapper};
use conv_translate::driver::mapper::{EidIndex, MapperState};
use conv_translate::driver::{self, DriverConfig};
use conv_translate::emit::Emitter;
use conv_translate::maps::{map_step, target::target_step, PairMap};
use conv_translate::baseline::driver_gate::add_masters;
use conv_translate::baseline::gate::{capture_world, source_raw_id};
use conv_translate::baseline::load::{parse_row, Capture, Lines, RecordRow};

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn sig4(text: &str) -> Sig {
    let mut s = [b' '; 4];
    s.iter_mut().zip(text.bytes()).for_each(|(d, b)| *d = b);
    s
}

/// The previous planner dump's routes (`CREATURE_PLAN_OLD`), or `None`: the live builder's.
fn routes() -> Option<Vec<IdleRoute>> {
    let path = env_or("CREATURE_PLAN_OLD", "");
    if path.is_empty() {
        return None;
    }
    let old: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    old["routes"].as_array().unwrap().iter().map(|r| {
        let rig: RigFamilyKey = serde_json::from_value(r[0].clone()).unwrap();
        let (local, plugin) = r[1].as_str().unwrap().split_once('@').unwrap();
        (rig, StableFormKey { local: u32::from_str_radix(local, 16).unwrap(), plugin: plugin.to_string() }, r[2].as_str().unwrap().to_string())
    }).collect::<Vec<_>>().into()
}

fn native_routes(world: &conv_translate::world::World, records: &[conv_translate::driver::Cand]) -> Vec<IdleRoute> {
    let registry = plan(world, records, &BTreeSet::new(), None).unwrap().registry;
    let legacy = live::LegacySources::new(world, records).unwrap();
    let root = live::legacy_namespaced_source_data_root(Path::new(&env_or("CREATURE_LIVE_EXTRACTED", concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted"))), legacy.provenance.game);
    live::idle_routes(&live::evidence(world, records, &legacy, &registry, &root).unwrap())
}

fn run(root: &Path, cap: &Capture, routes: Option<&[IdleRoute]>, fail_closed: bool) {
    let mut world = capture_world(cap, &root.join("source").join(&cap.run.source_plugin), Default::default()).unwrap();
    add_masters(cap, &mut world, Path::new(&env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data"))).unwrap();
    let mut enumeration: Vec<(Sig, u32)> = Vec::new();
    let mut lines = Lines::open(&cap.dir.join("records.jsonl.zst")).unwrap();
    loop {
        let chunk = lines.chunk(16384).unwrap();
        if chunk.is_empty() {
            break;
        }
        for line in chunk {
            let r: RecordRow = parse_row(&line).unwrap();
            enumeration.push((sig4(&r.src_sig), source_raw_id(&world, &r.src).unwrap()));
        }
    }
    let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
    let masters = world.masters.clone();
    let eids = Arc::new(EidIndex::from_masters(&masters, &sigs, &mut world.names));
    let mut state = MapperState::new(driver::mapper_options(&world), eids.clone());

    let started = std::time::Instant::now();
    let records = source_records(&world).unwrap();
    let native;
    let routes = match routes {
        Some(routes) => routes,
        None => {
            native = native_routes(&world, &records);
            println!("native routes: {}", native.len());
            &native
        }
    };
    let creature_plan = plan(&world, &records, &BTreeSet::new(), Some(routes)).unwrap();
    drop(records);
    let (primary, ancillary) = reserve_creature_npcs(&mut world, &mut state, &creature_plan.primary, creature_plan.registry.winning_creatures, &creature_plan.ancillary).unwrap();
    // Seeded after the reservations: seeding first stops with "already has a mapping before reservation" for a reservation
    // held by its source (e.g. the ancillary `Player` NPC_ 000007). The preflight remap keeps existing mappings.
    seed_mapper(&mut world, &mut state, &preflight_from_masters(&eids)).unwrap();
    let mut admitted: BTreeMap<String, usize> = BTreeMap::new();
    for a in &creature_plan.admissions {
        *admitted.entry(String::from_utf8_lossy(&a.sig).into_owned()).or_default() += 1;
    }
    println!(
        "plan {:.0} s: {} candidates ({} ready), {} admissions {admitted:?}, {} primary + {} ancillary NPC_ reservations",
        started.elapsed().as_secs_f64(),
        creature_plan.registry.winning_creatures,
        creature_plan.registry.ready_candidates,
        creature_plan.admissions.len(),
        primary.len(),
        ancillary.len()
    );
    let pruned: BTreeMap<_, _> = creature_plan.blocker_counts.iter().filter(|(k, _)| k.starts_with("source_idle_")).collect();
    println!("pruned source IDLEs: {pruned:?}");

    let map = PairMap::for_pair("fnv", "fo4").unwrap();
    let mut legacy = LegacyRun::for_world(&world).with_admissions(creature_plan.admissions).unwrap();
    legacy.skip = map.skip.clone();
    legacy.fail_closed = fail_closed;
    install(&mut world, legacy);
    let mut config = DriverConfig::for_pair(&world);
    let run = lane_c::run_of(&world);
    config.excluded_bases = driver::excluded_bases(&world, &enumeration, |sig, key| run.excludes(sig, key));
    let mut hooks = hooks(&world);
    hooks.map = Some(map_step(map));
    hooks.target = vec![target_step()];
    let target = Plugin::from_records(&world.config.output_plugin.clone(), &cap.run.target_masters.iter().map(String::as_str).collect::<Vec<_>>(), &[]).unwrap();
    let mut out = conv_core::world::World::new(target, masters, Some(world.source.clone()));
    let mut emitter = Emitter::new("fo4", &cap.run.target_masters, None);
    let started = std::time::Instant::now();
    let report = driver::run(&mut world, &mut state, &hooks, &config, &enumeration, &mut out, &mut emitter);
    println!("driver run (fail_closed={fail_closed}) {:.0} s", started.elapsed().as_secs_f64());
    match report {
        Err(error) => {
            let error = error.to_string();
            println!("STOPPED: {}", &error[..error.len().min(600)]);
        }
        Ok(report) => {
            println!("finished: {}", finish(&world).unwrap_or_else(|e| format!("finish error: {e}")));
            let mut kinds: BTreeMap<&str, u32> = BTreeMap::new();
            for d in &report.decisions {
                *kinds.entry(d.kind).or_default() += 1;
            }
            for sig in [b"CREA", b"ACRE", b"IDLE", b"NPC_", b"LVLC", b"PACK", b"SCPT"] {
                let s = report.by_sig.get(sig).copied().unwrap_or_default();
                println!("{} seen/translated/dropped/failed: {}/{}/{}/{}", String::from_utf8_lossy(sig), s.seen, s.translated, s.dropped, s.failed);
            }
            println!("decisions by kind: {kinds:?}");
            println!("totals: {:?}", report.totals);
        }
    }
}

#[test]
#[ignore]
fn driver_run_with_creatures_admitted_through_the_plan() {
    let root = PathBuf::from(env_or("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("fnvfo3-fo4");
    let cap = Capture::open(&root.join("baseline")).unwrap();
    let routes = routes();
    let runs = env_or("CREATURE_PLAN_DRIVER", "closed,widened");
    if runs.contains("closed") {
        run(&root, &cap, routes.as_deref(), true);
    }
    if runs.contains("widened") {
        run(&root, &cap, routes.as_deref(), false);
    }
}
