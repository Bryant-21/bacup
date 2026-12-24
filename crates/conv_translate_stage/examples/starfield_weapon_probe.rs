//! The Starfield→FO4 translate stage on every weapon/crafting record of Starfield.esm (WEAP, AMMO, PROJ,
//! OMOD, COBJ, KYWD, LVLI, EXPL, IPDS), without a regen: the run's own seeding, hooks, map and passes over
//! just those records. Prints per-signature counts and writes an unlocalized FO4 plugin for
//! `modkit esp check-errors` / `get-record`.
//!
//! cargo run -p conv_translate_stage --release --example starfield_weapon_probe -- <Starfield.esm>
//!     <Strings dir> <Fallout4.esm> <out.esp>

use std::path::Path;
use std::sync::Arc;

use conv_core::plugin::{Plugin, Sig};
use conv_translate::driver::mapper::{EidIndex, MapperState};
use conv_translate::driver::{self, DriverConfig};
use conv_translate::emit::Emitter;
use conv_translate::baseline::gate::load_source_strings;
use conv_translate::world::{RunConfig, World};
use conv_translate_stage::{enumeration, hooks, skip_signatures, Options};

const WEAPONS: [&str; 15] = ["WEAP", "AMMO", "PROJ", "OMOD", "COBJ", "KYWD", "LVLI", "EXPL", "IPDS", "DMGT", "SPEL", "ENCH", "MGEF", "AVIF", "LIGH"];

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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [starfield, strings, fo4, out_path] = args.as_slice() else { panic!("usage: <Starfield.esm> <Strings dir> <Fallout4.esm> <out.esp>") };
    let source = Arc::new(Plugin::open(Path::new(starfield)).unwrap());
    let fo4 = Arc::new(Plugin::open(Path::new(fo4)).unwrap());
    let strings = load_source_strings(&source.name, Path::new(strings), "en");
    let out_name = Path::new(out_path).file_name().unwrap().to_string_lossy().into_owned();
    let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: out_name.clone(), target_localized: false };
    let mut world = World::new(config, source.clone(), true, strings, Vec::new(), vec![fo4.clone()]).unwrap();

    let opts = Options { whole_plugin: false, use_base_game_assets: true, ..Options::default() };
    let skip = skip_signatures(&world, &opts).unwrap();
    let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
    let masters = world.masters.clone();
    let eids = EidIndex::from_masters(&masters, &sigs, &mut world.names);
    let mut state = MapperState::new(driver::mapper_options(&world), Arc::new(eids));
    let preflight = conv_translate_stage::preflight::rows(&mut world);
    let log = conv_translate_stage::seed_starfield(&mut world, &state, &preflight);
    println!("seed: {log:?}");
    let actors = conv_rules_starfield::translate::actors::seed_mappings(&world);
    println!("seed starfield actors: {}", actors.len());
    world.mapper.extend(actors);
    let hooks = hooks(&world, &skip, false).unwrap();
    // `PROBE_SIGS=ARMO,ARMA,...` replaces the weapon signature set.
    let probe_sigs: Vec<Sig> = match std::env::var("PROBE_SIGS") {
        Ok(list) => list.split(',').map(|s| s.as_bytes().try_into().unwrap()).collect(),
        Err(_) => WEAPONS.iter().map(|s| s.as_bytes().try_into().unwrap()).collect(),
    };
    let only: Vec<(Sig, u32)> = enumeration(&world, false, true).into_iter().filter(|(s, _)| probe_sigs.contains(s)).collect();
    let mut config = DriverConfig::for_pair(&world);
    config.whole_plugin = false;
    let target = Plugin::from_records(&out_name, &["Fallout4.esm"], &[]).unwrap();
    let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(world.source.clone()));
    let mut emitter = Emitter::new("fo4", &["Fallout4.esm".to_string()], None);
    let report = driver::run(&mut world, &mut state, &hooks, &config, &only, &mut out, &mut emitter).unwrap();
    // `PROBE_HEX=WEAP.DNAM`: that subrecord of every source record of the signature, as hex.
    if let Ok(spec) = std::env::var("PROBE_HEX") {
        let (rsig, ssig) = spec.split_once('.').unwrap();
        let (rsig, ssig): (Sig, Sig) = (rsig.as_bytes().try_into().unwrap(), ssig.as_bytes().try_into().unwrap());
        for &raw in source.form_ids(&rsig) {
            let Some(rec) = source.read(raw) else { continue };
            let edid = rec.first(b"EDID").map(conv_translate::default::zstring).unwrap_or_default();
            let hex: String = rec.first(&ssig).unwrap_or_default().iter().map(|b| format!("{b:02X}")).collect();
            println!("hex {raw:06X} {edid} {hex}");
        }
    }
    // `PROBE_DUMP=Ammo777mm,fo4:Projectile10mm`: every subrecord of those records (source, or `fo4:` the FO4 master), as hex.
    if let Ok(list) = std::env::var("PROBE_DUMP") {
        for name in list.split(',') {
            let (plugin, name) = match name.strip_prefix("fo4:") { Some(n) => (&fo4, n), None => (&source, name) };
            let raw = plugin.all_form_ids().find(|r| plugin.read(*r).and_then(|x| x.first(b"EDID").map(conv_translate::default::zstring)).is_some_and(|e| e.eq_ignore_ascii_case(name)));
            let Some(rec) = raw.and_then(|r| plugin.read(r)) else { println!("dump {name}: not found"); continue };
            println!("dump {name} {}", String::from_utf8_lossy(&rec.sig));
            for s in &rec.subs {
                let hex: String = s.data.iter().map(|b| format!("{b:02X}")).collect();
                println!("  {} {} {hex}", String::from_utf8_lossy(&s.sig), s.data.len());
            }
        }
    }
    // `PROBE_OTFT=1`: how many outfits reach a WEAP and how many reach an ARMO (through LVLI).
    if std::env::var("PROBE_OTFT").is_ok() {
        fn reach(p: &Plugin, raw: u32, seen: &mut std::collections::BTreeSet<u32>, out: &mut std::collections::BTreeSet<Sig>) {
            if !seen.insert(raw) { return; }
            let Some(r) = p.read(raw) else { return };
            if &r.sig == b"LVLI" {
                for s in r.subs.iter().filter(|s| &s.sig == b"LVLO") {
                    if let Some(b) = s.data.get(4..8) { reach(p, u32::from_le_bytes(b.try_into().unwrap()), seen, out); }
                }
            } else { out.insert(r.sig); }
        }
        let (mut weap, mut armo, mut both, mut total, mut real) = (0, 0, 0, 0, 0);
        for &raw in source.form_ids(b"OTFT") {
            let Some(r) = source.read(raw) else { continue };
            total += 1;
            let mut sigs = Default::default();
            for c in r.first(b"INAM").unwrap_or_default().chunks_exact(4) { reach(&source, u32::from_le_bytes(c.try_into().unwrap()), &mut Default::default(), &mut sigs); }
            let (w, a) = (sigs.contains(b"WEAP"), sigs.contains(b"ARMO"));
            weap += w as u32; armo += a as u32; both += (w && a) as u32; real += sigs.iter().any(|s| !skip.contains(s)) as u32;
        }
        println!("otft total {total} reach_weap {weap} reach_armo {armo} both {both} real_gear {real} fallback {}", total - real);
    }
    // `PROBE_PROPS=TESObjectARMOR_InstanceData`: property code, value type, function type and the first
    // value of every OMOD row of that instance class (plus every ARMO object-template row), counted.
    if let Ok(class) = std::env::var("PROBE_PROPS") {
        use conv_codecs::obts::{Obts, OmodData, OmodTarget};
        use conv_codecs::{Codec, Game};
        let mut rows: std::collections::BTreeMap<String, u32> = Default::default();
        let mut count = |p: &conv_codecs::obts::Property, from: &str| {
            let code = String::from_utf8_lossy(&p.property_code().to_le_bytes()).into_owned();
            let value = if p.value1_is_form_id() { source.read(p.value1).and_then(|r| r.first(b"EDID").map(conv_translate::default::zstring)).unwrap_or_default() } else { format!("{:08X}", p.value1) };
            *rows.entry(format!("{from} {code} vt{} ft{} {value}", p.value_type, p.function_type)).or_default() += 1;
        };
        for &raw in source.form_ids(b"OMOD") {
            let Some(d) = source.read(raw).and_then(|r| r.first(b"DATA").and_then(|d| OmodData::parse(d, Game::Starfield))) else { continue };
            if d.target == OmodTarget::InstanceData(class.as_bytes().to_vec()) {
                d.properties.iter().for_each(|p| count(p, "omod"));
            }
        }
        for &raw in source.form_ids(b"ARMO") {
            let Some(rec) = source.read(raw) else { continue };
            for s in rec.subs.iter().filter(|s| &s.sig == b"OBTS") {
                Obts::parse(&s.data, ()).iter().flat_map(|o| o.properties.iter()).for_each(|p| count(p, "obts"));
            }
        }
        for (row, n) in rows {
            println!("prop {n} {row}");
        }
    }
    let mut kinds: std::collections::BTreeMap<String, u32> = Default::default();
    for w in &report.warnings {
        let kind: String = w.to_string().split(':').take(2).collect::<Vec<_>>().join(":");
        *kinds.entry(kind).or_default() += 1;
        if std::env::var("PROBE_WARNINGS").is_ok() {
            println!("warning {w}");
        }
    }
    println!("warnings by kind: {kinds:#?}");
    let mut why: std::collections::BTreeMap<(String, String), u32> = Default::default();
    // Per kind: drop messages (OMOD instance class, recipe created signature), and per dropped code.
    for d in &report.decisions {
        for part in d.message.split(", ") {
            *why.entry((d.kind.to_string(), part.chars().take(40).collect())).or_default() += 1;
        }
    }
    println!("decisions: {why:#?}");
    println!("signature | seen translated dropped failed vanilla_remapped");
    for sig in &probe_sigs {
        let s = report.by_sig.get(sig).copied().unwrap_or_default();
        println!("{} | {} {} {} {} {}", String::from_utf8_lossy(sig), s.seen, s.translated, s.dropped, s.failed, s.vanilla_remapped);
    }
    let output = out.into_output();
    let plugin = Plugin::from_records(&out_name, &["Fallout4.esm"], &output.added).unwrap();
    std::fs::write(out_path, with_form_version(plugin.bytes())).unwrap();
    println!("{} source records, {} written -> {out_path}", only.len(), output.added.len());
    // `PROBE_OUT=co_gun_mod_X,...`: every subrecord of those output records, as hex.
    if let Ok(list) = std::env::var("PROBE_OUT") {
        let written = Plugin::open(Path::new(out_path)).unwrap();
        for name in list.split(',') {
            let raw = written.all_form_ids().find(|r| written.read(*r).and_then(|x| x.first(b"EDID").map(conv_translate::default::zstring)).is_some_and(|e| e.eq_ignore_ascii_case(name)));
            let Some(rec) = raw.and_then(|r| written.read(r)) else { println!("out {name}: not found"); continue };
            println!("out {name} {}", String::from_utf8_lossy(&rec.sig));
            for s in &rec.subs {
                let hex: String = s.data.iter().map(|b| format!("{b:02X}")).collect();
                println!("  {} {} {hex}", String::from_utf8_lossy(&s.sig), s.data.len());
            }
        }
    }
}
