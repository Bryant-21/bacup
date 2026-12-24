//! The Starfield→FO4 translate stage on the actor stack, without a regen: every record of the actor
//! signatures runs the stage's own hooks, map and pass A/F/E (no preflight EditorID seeding), prints
//! translated/dropped counts per signature with the drop reasons, and writes up to `PROBE_PER_SIG`
//! (default 50) emitted records per signature as an unlocalized FO4 plugin for `modkit esp check-errors`.
//!
//! cargo run -p conv_translate_stage --release --example starfield_actor_probe -- <Starfield.esm>
//!     <Strings dir> <Fallout4.esm> <out.esp>

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use conv_core::plugin::{Plugin, Sig};
use conv_translate::driver::mapper::{EidIndex, MapperState};
use conv_translate::driver::{self, DriverConfig};
use conv_translate::emit::Emitter;
use conv_translate::baseline::gate::load_source_strings;
use conv_translate::world::{RunConfig, World};
use conv_translate_stage::{enumeration, hooks, skip_signatures, Options};

const ACTORS: [&Sig; 11] = [b"NPC_", b"RACE", b"HDPT", b"BPTD", b"LVLN", b"CSTY", b"CLAS", b"FACT", b"OTFT", b"VTYP", b"ACHR"];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [starfield, strings, fo4, out_path] = args.as_slice() else { panic!("usage: <Starfield.esm> <Strings dir> <Fallout4.esm> <out.esp>") };
    let per: usize = std::env::var("PROBE_PER_SIG").ok().and_then(|s| s.parse().ok()).unwrap_or(50);
    let source = Arc::new(Plugin::open(Path::new(starfield)).unwrap());
    let fo4 = Arc::new(Plugin::open(Path::new(fo4)).unwrap());
    let strings = load_source_strings(&source.name, Path::new(strings), "en");
    let out_name = Path::new(out_path).file_name().unwrap().to_string_lossy().into_owned();
    let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: out_name.clone(), target_localized: false };
    let mut world = World::new(config, source.clone(), true, strings, Vec::new(), vec![fo4.clone()]).unwrap();

    let opts = Options { whole_plugin: false, ..Options::default() };
    let skip = skip_signatures(&world, &opts).unwrap();
    let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
    let masters = world.masters.clone();
    let eids = EidIndex::from_masters(&masters, &sigs, &mut world.names);
    let mut state = MapperState::new(driver::mapper_options(&world), Arc::new(eids));
    let seeds = conv_rules_starfield::translate::actors::seed_mappings(&world);
    let mut seeded: BTreeMap<String, u32> = BTreeMap::new();
    for (k, _) in &seeds {
        *seeded.entry(source.sig(k.local).map(|s| String::from_utf8_lossy(&s).into_owned()).unwrap_or_default()).or_default() += 1;
    }
    println!("seeded to FO4 vanilla: {seeded:?}");
    world.mapper.extend(seeds);
    let hooks = hooks(&world, &skip, false).unwrap();
    let only: Vec<(Sig, u32)> = enumeration(&world, false, true).into_iter().filter(|(s, _)| ACTORS.contains(&s)).collect();
    let mut config = DriverConfig::for_pair(&world);
    config.whole_plugin = false;
    let target = Plugin::from_records(&out_name, &["Fallout4.esm"], &[]).unwrap();
    let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(world.source.clone()));
    let mut emitter = Emitter::new("fo4", &["Fallout4.esm".to_string()], None);
    let report = driver::run(&mut world, &mut state, &hooks, &config, &only, &mut out, &mut emitter).unwrap();

    let mut why: BTreeMap<(String, &str), u32> = BTreeMap::new();
    for d in &report.decisions {
        *why.entry((d.message.chars().take(4).collect(), d.kind)).or_default() += 1;
    }
    let mut warns: BTreeMap<String, u32> = BTreeMap::new();
    for w in &report.warnings {
        *warns.entry(w.chars().take(60).collect()).or_default() += 1;
    }
    println!("signature | seen translated dropped failed vanilla_remapped");
    for sig in ACTORS {
        let s = report.by_sig.get(sig).copied().unwrap_or_default();
        println!("{} | {} {} {} {} {}", String::from_utf8_lossy(sig), s.seen, s.translated, s.dropped, s.failed, s.vanilla_remapped);
    }
    println!("drop decisions (message prefix, kind): {why:#?}");
    println!("warnings (top): {:#?}", warns.iter().filter(|(_, n)| **n > 2).collect::<Vec<_>>());

    let output = out.into_output();
    let mut taken: BTreeMap<Sig, usize> = BTreeMap::new();
    let mut recs = output.added;
    recs.sort_by_key(|r| (r.sig, r.form_id));
    recs.retain(|r| {
        let n = taken.entry(r.sig).or_default();
        *n += 1;
        *n <= per && r.subs.iter().all(|s| s.data.len() <= 0xFFFF)
    });
    let plugin = Plugin::from_records(&out_name, &["Fallout4.esm"], &recs).unwrap();
    std::fs::write(out_path, with_form_version(plugin.bytes())).unwrap();
    println!("sample: {} records -> {out_path}", recs.len());
}

/// `Plugin::from_records` writes zero record versions; FO4 reads form version < 128 records as old layouts.
fn with_form_version(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let mut at = 0;
    while at + 24 <= out.len() {
        let size = u32::from_le_bytes(out[at + 4..at + 8].try_into().unwrap()) as usize;
        if &out[at..at + 4] == b"GRUP" {
            at += 24;
            continue;
        }
        out[at + 20..at + 22].copy_from_slice(&131u16.to_le_bytes());
        at += 24 + size;
    }
    out
}
