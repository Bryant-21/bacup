//! Whole-plugin catalog gate: the pre-port writers and the raw-record writers on the same input, the Skyrim capture
//! (source, `after-phase_translate_v2` target, mapper). Run `cargo test -p conversion_native --lib catalog_gate -- --ignored
//! --nocapture` with `TRANSLATE_CATALOG_MAPPER` = the mapper as decompressed JSON pairs (`side_state.mapper.source_to_target`);
//! optional `TRANSLATE_BASELINE_DUMPS`, `FO4_DIR`, `SKYRIMSE_EXTRACTED_DIR`, `TRANSLATE_GATE_OUT` (writes both catalogs).

use conv_core::error::ConversionError;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::super::raw;
use crate::api::run::{CreateRunParams, RunTarget, create_run_from_paths};
use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
use conv_legacy_model::ids::FormKey;
use crate::run::{ConversionRun, RunConfig};
use crate::game::Game;

const FO4_MASTERS: [&str; 7] = [
    "Fallout4.esm",
    "DLCRobot.esm",
    "DLCworkshop01.esm",
    "DLCCoast.esm",
    "DLCworkshop02.esm",
    "DLCworkshop03.esm",
    "DLCNukaWorld.esm",
];

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn key(text: &str, run: &ConversionRun) -> FormKey {
    let (local, plugin) = text.split_once('@').unwrap();
    FormKey { local: u32::from_str_radix(local, 16).unwrap(), plugin: run.interner.intern(plugin) }
}

fn json<T: Serialize>(output: Result<Option<T>, ConversionError>) -> CatalogSnapshot {
    match output {
        Ok(output) => CatalogSnapshot::Output(output.map(|output| String::from_utf8(serde_json::to_vec_pretty(&output).unwrap()).unwrap())),
        Err(error) => CatalogSnapshot::Error(error.to_string()),
    }
}

#[derive(Clone, Debug, PartialEq)]
enum CatalogSnapshot {
    Output(Option<String>),
    Error(String),
}

#[derive(Debug, PartialEq)]
struct Side {
    catalogs: BTreeMap<&'static str, CatalogSnapshot>,
    /// Own RACE/NPC_ subrecords after the Magic writer's edits.
    actors: Actors,
    /// The same records as the tap left them, before any writer ran.
    before: Actors,
}

type Actors = BTreeMap<String, Vec<([u8; 4], Vec<u8>)>>;

fn own_actors(run: &ConversionRun, output: conv_legacy_model::sym::Sym) -> Actors {
    raw::read(run, |reader| {
        let mut actors = BTreeMap::new();
        for sig in [*b"RACE", *b"NPC_"] {
            for key in reader.target_keys(sig).into_iter().filter(|key| key.plugin == output) {
                let record = reader.target(key).unwrap();
                actors.insert(
                    format!("{}:{:06X}", String::from_utf8_lossy(&sig), key.local),
                    record.subs.iter().map(|(sig, data)| (*sig, data.to_vec())).collect(),
                );
            }
        }
        Ok(actors)
    })
    .unwrap()
}

fn changed_sigs(a: &[([u8; 4], Vec<u8>)], b: &[([u8; 4], Vec<u8>)]) -> std::collections::BTreeSet<String> {
    fn by_sig(subs: &[([u8; 4], Vec<u8>)]) -> BTreeMap<[u8; 4], Vec<&[u8]>> {
        let mut map: BTreeMap<[u8; 4], Vec<&[u8]>> = BTreeMap::new();
        for (sig, data) in subs {
            map.entry(*sig).or_default().push(data);
        }
        map
    }
    let (a, b) = (by_sig(a), by_sig(b));
    a.keys()
        .chain(b.keys())
        .filter(|sig| a.get(*sig) != b.get(*sig))
        .map(|sig| String::from_utf8_lossy(sig).into_owned())
        .collect()
}

/// Records changed per subrecord signature between two snapshots (`order` counts records whose data matches but whose subrecord order does not).
fn histogram(name: &str, from: &Actors, to: &Actors) {
    let mut sigs: BTreeMap<String, usize> = BTreeMap::new();
    let (mut records, mut order) = (0, 0);
    for (key, subs) in from {
        let Some(other) = to.get(key) else { continue };
        if subs == other {
            continue;
        }
        records += 1;
        let changed = changed_sigs(subs, other);
        if changed.is_empty() {
            order += 1;
        }
        for sig in changed {
            *sigs.entry(sig).or_default() += 1;
        }
    }
    eprintln!("{name}: {records} records differ ({order} order-only); by subrecord: {sigs:?}");
}

const EDITED: [&str; 4] = ["ACBS", "TPLT", "PRPS", "DNAM"];
/// The lstrings the old whole-record re-encode gives new string ids.
const RESTRUNG: [&str; 3] = ["FULL", "SHRT", "DESC"];

/// The raw writer edits only `EDITED` (tap -> new), with the old writer's data; old and new may
/// otherwise differ only in `RESTRUNG` string ids (4 bytes each side, same count) and subrecord order.
fn actor_invariant(before: &Actors, old: &Actors, new: &Actors) -> Vec<String> {
    let keys = |actors: &Actors| actors.keys().cloned().collect::<Vec<_>>();
    if keys(before) != keys(new) || keys(old) != keys(new) {
        return vec!["the record sets differ".into()];
    }
    let mut violations = Vec::new();
    for (key, new_subs) in new {
        for sig in changed_sigs(&before[key], new_subs) {
            if !EDITED.contains(&sig.as_str()) {
                violations.push(format!("{key}: new edits {sig}"));
            }
        }
        for sig in changed_sigs(&old[key], new_subs) {
            let ids = |subs: &[([u8; 4], Vec<u8>)]| {
                let data = subs.iter().filter(|(s, _)| s == sig.as_bytes()).map(|(_, d)| d.len()).collect::<Vec<_>>();
                data.iter().all(|len| *len == 4).then_some(data.len())
            };
            if !RESTRUNG.contains(&sig.as_str()) {
                violations.push(format!("{key}: old and new differ in {sig}"));
            } else if ids(&old[key]).is_none() || ids(&old[key]) != ids(new_subs) {
                violations.push(format!("{key}: {sig} differs beyond its string id"));
            }
        }
    }
    violations
}

#[test]
fn actor_invariant_allows_only_scoped_edits_and_string_ids() {
    let actors = |subs: &[(&[u8; 4], &[u8])]| -> Actors {
        BTreeMap::from([("NPC_:000800".to_string(), subs.iter().map(|(s, d)| (**s, d.to_vec())).collect())])
    };
    let before = actors(&[(b"FULL", &[1, 0, 0, 0]), (b"ACBS", &[0]), (b"ZNAM", &[5])]);
    let new = actors(&[(b"FULL", &[1, 0, 0, 0]), (b"ACBS", &[9]), (b"ZNAM", &[5]), (b"PRPS", &[2])]);
    let old = actors(&[(b"ZNAM", &[5]), (b"ACBS", &[9]), (b"FULL", &[7, 0, 0, 0]), (b"PRPS", &[2])]);
    assert!(actor_invariant(&before, &old, &new).is_empty());
    let edits_other = actors(&[(b"FULL", &[1, 0, 0, 0]), (b"ACBS", &[9]), (b"ZNAM", &[6]), (b"PRPS", &[2])]);
    assert_eq!(actor_invariant(&before, &edits_other, &edits_other).len(), 1);
    let old_other_acbs = actors(&[(b"FULL", &[1, 0, 0, 0]), (b"ACBS", &[8]), (b"ZNAM", &[5]), (b"PRPS", &[2])]);
    assert_eq!(actor_invariant(&before, &old_other_acbs, &new).len(), 1);
    let inline_full = actors(&[(b"FULL", b"Bandit\0"), (b"ACBS", &[9]), (b"ZNAM", &[5]), (b"PRPS", &[2])]);
    assert_eq!(actor_invariant(&before, &inline_full, &new).len(), 1);
    assert_eq!(actor_invariant(&before, &BTreeMap::new(), &new).len(), 1);
}
fn run_side(baseline: bool, pairs: &[(String, String)]) -> Side {
    let dumps = PathBuf::from(env("TRANSLATE_BASELINE_DUMPS", concat!(env!("CARGO_MANIFEST_DIR"), "/../../../translate-baseline-dumps"))).join("skyrimse-fo4");
    let fo4 = PathBuf::from(env("FO4_DIR", "C:/Games/Fallout 4")).join("Data");
    let extracted = PathBuf::from(env("SKYRIMSE_EXTRACTED_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/skyrimse")));
    let strings = extracted.join("strings");
    let owned = create_run_from_paths(CreateRunParams {
        source: Game::SkyrimSe,
        target: Game::Fo4,
        source_plugin_path: Some(dumps.join("source/Skyrim.esm")),
        target_plugin: RunTarget::Existing { path: dumps.join("taps/0002-after-phase_translate_v2/Skyrim.esm") },
        master_plugin_paths: FO4_MASTERS.iter().map(|name| fo4.join(name)).collect(),
        source_strings_dir: source_vfs::is_dir(&strings).then_some(strings),
        config: RunConfig { output_plugin_name: "Skyrim.esm".into(), ..Default::default() },
    })
    .unwrap();
    let side = owned.with(|run| -> Result<Side, crate::run::RunError> {
        let mut state = MapperState::new(
            [],
            MapperOptions {
                output_plugin_name: "Skyrim.esm".into(),
                source_plugin_name: "Skyrim.esm".into(),
                target_master_names: FO4_MASTERS.map(String::from).to_vec(),
                ..Default::default()
            },
        );
        // The two vanilla NPCs with template flags but no TPLT: the old writer refuses them, the new one reads the flags as 0; unmapped on both sides so the rest is compared.
        for (source, target) in pairs.iter().filter(|(source, _)| !["014BFC@Skyrim.esm", "098BD1@Skyrim.esm"].contains(&source.as_str())) {
            state.source_to_target.insert(key(source, run), key(target, run));
        }
        run.legacy.skyrim_magic_resource_records =
            super::super::magic_resources::resource_targets(&state.source_to_target, &run.interner);
        run.mapper_state = Some(state);
        let output = run.interner.intern("Skyrim.esm");
        let idle = FormKey { local: 0x800, plugin: output };
        let before = own_actors(run, output);
        let mut catalogs = BTreeMap::new();
        if baseline {
            catalogs.insert("Weapons", json(super::weapons_runtime::prepare_weapon_runtime_output(run)));
            catalogs.insert("Shouts", json(super::shouts_runtime::prepare_shout_runtime_output(run, &extracted)));
            catalogs.insert(
                "Riding",
                json(super::riding::prepare_riding_runtime_output(run, &extracted, Path::new("riding-target"), idle, idle, idle, 0.0)),
            );
            catalogs.insert("Magic", json(super::magic_output::prepare_magic_runtime_output(run)));
        } else {
            use super::super::{magic_resources, riding, shouts_runtime, weapons_runtime};
            catalogs.insert("Weapons", json(weapons_runtime::prepare_weapon_runtime_output(run)));
            catalogs.insert("Shouts", json(shouts_runtime::prepare_shout_runtime_output(run, &extracted)));
            catalogs.insert(
                "Riding",
                json(riding::prepare_riding_runtime_output(run, &extracted, Path::new("riding-target"), idle, idle, idle, 0.0)),
            );
            catalogs.insert("Magic", json(magic_resources::prepare_magic_runtime_output(run)));
        }
        let actors = own_actors(run, output);
        Ok(Side { catalogs, actors, before })
    })
    .unwrap();
    drop(owned);
    side
}

#[test]
#[ignore = "whole-plugin gate: needs the Skyrim capture and TRANSLATE_CATALOG_MAPPER"]
fn catalog_gate_skyrim_capture() {
    let pairs: Vec<(String, String)> =
        serde_json::from_slice(&source_vfs::read(std::env::var("TRANSLATE_CATALOG_MAPPER").unwrap()).unwrap()).unwrap();
    let old = run_side(true, &pairs);
    let new = run_side(false, &pairs);
    let out = std::env::var("TRANSLATE_GATE_OUT").ok().map(PathBuf::from);
    let mut differences = Vec::new();
    for (name, old_catalog) in &old.catalogs {
        let mut new_catalog = new.catalogs[name].clone();
        // `effects[]` is the new MGEF contract (no old counterpart): compared without it.
        if let (&"Magic", CatalogSnapshot::Output(Some(text))) = (name, &new_catalog) {
            let mut value: serde_json::Value = serde_json::from_str(text).unwrap();
            let effects = value.as_object_mut().unwrap().remove("effects");
            eprintln!("Magic effects[]: {} rows", effects.as_ref().and_then(|e| e.as_array()).map_or(0, Vec::len));
            if let (Some(out), Some(effects)) = (&out, &effects) {
                std::fs::create_dir_all(out.join("new")).unwrap();
                std::fs::write(out.join("new/Magic.effects.json"), serde_json::to_vec_pretty(effects).unwrap()).unwrap();
            }
            new_catalog = CatalogSnapshot::Output(Some(String::from_utf8(serde_json::to_vec_pretty(&value).unwrap()).unwrap()));
        }
        let new_catalog = &new_catalog;
        let describe = |catalog: &CatalogSnapshot| match catalog {
            CatalogSnapshot::Output(Some(text)) => format!("{} bytes, blake3 {}", text.len(), blake3::hash(text.as_bytes()).to_hex()),
            CatalogSnapshot::Output(None) => "none".into(),
            CatalogSnapshot::Error(error) => format!("error: {error}"),
        };
        eprintln!("{name}: old {} | new {}", describe(old_catalog), describe(new_catalog));
        if let Some(out) = &out {
            for (side, catalog) in [("old", old_catalog), ("new", new_catalog)] {
                if let CatalogSnapshot::Output(Some(text)) = catalog {
                    std::fs::create_dir_all(out.join(side)).unwrap();
                    std::fs::write(out.join(side).join(format!("{name}.json")), text).unwrap();
                }
            }
        }
        if old_catalog != new_catalog {
            differences.push(format!("catalog {name}"));
        }
    }
    assert_eq!(old.before, new.before, "both runs start from the same tap");
    histogram("tap -> old", &old.before, &old.actors);
    histogram("tap -> new", &new.before, &new.actors);
    histogram("old -> new", &old.actors, &new.actors);
    let violations = actor_invariant(&new.before, &old.actors, &new.actors);
    for violation in violations.iter().take(20) {
        eprintln!("actor invariant: {violation}");
    }
    eprintln!("actor records: {} compared, {} violate the invariant", old.actors.len(), violations.len());
    if !violations.is_empty() {
        differences.push(format!("{} actor invariant violations", violations.len()));
    }
    assert!(differences.is_empty(), "{differences:?}");
}
