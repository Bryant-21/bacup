//! The Starfield→FO4 translate stage on every magic record of Starfield.esm (MGEF, SPEL, ENCH, ALCH,
//! AVIF, HAZD, DMGT, EFSH, ARTO, LSCR, CLFM), without a regen: the run's own seeding (preflight EditorID
//! remap + the pair's vanilla tables), hooks, map and passes over just those records. Prints per-signature
//! counts and writes an unlocalized FO4 plugin for `modkit esp check-errors` / `get-record`.
//!
//! cargo run -p conv_translate_stage --release --example starfield_magic_probe -- <Starfield.esm>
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

const MAGIC: [&Sig; 11] = [b"MGEF", b"SPEL", b"ENCH", b"ALCH", b"AVIF", b"HAZD", b"DMGT", b"EFSH", b"ARTO", b"LSCR", b"CLFM"];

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
    let hooks = hooks(&world, &skip, false).unwrap();
    let only: Vec<(Sig, u32)> = enumeration(&world, false, true).into_iter().filter(|(s, _)| MAGIC.contains(&s)).collect();
    let mut config = DriverConfig::for_pair(&world);
    config.whole_plugin = false;
    let target = Plugin::from_records(&out_name, &["Fallout4.esm"], &[]).unwrap();
    let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(world.source.clone()));
    let mut emitter = Emitter::new("fo4", &["Fallout4.esm".to_string()], None);
    let report = driver::run(&mut world, &mut state, &hooks, &config, &only, &mut out, &mut emitter).unwrap();
    // `PROBE_LIST=AVIF`: each source record of that signature, its EditorID and where the mapper put it.
    if let Ok(list) = std::env::var("PROBE_LIST") {
        let edid = |p: &Plugin, raw: u32| p.read(raw).and_then(|r| r.first(b"EDID").map(conv_translate::default::zstring)).unwrap_or_default();
        let sig: Sig = list.as_bytes().try_into().unwrap();
        for &raw in source.form_ids(&sig) {
            let target = world.source_key(raw).and_then(|k| world.mapper.get(&k).copied());
            let vanilla = target.filter(|t| Some(t.plugin) == world.names.get("Fallout4.esm")).map(|t| format!("Fallout4.esm:{:06X} {}", t.local, edid(&fo4, t.local))).unwrap_or_default();
            println!("list {raw:06X} {} -> {vanilla}", edid(&source, raw));
        }
        for &raw in fo4.form_ids(&sig) {
            println!("fo4 {raw:06X} {}", edid(&fo4, raw));
        }
    }
    // `PROBE_HEX=MGEF.DATA`: that subrecord of every source record of the signature, as hex.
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
    let mut kinds: std::collections::BTreeMap<String, u32> = Default::default();
    for w in &report.warnings {
        let kind: String = w.to_string().split(':').take(2).collect::<Vec<_>>().join(":");
        *kinds.entry(kind).or_default() += 1;
        if std::env::var("PROBE_WARNINGS").is_ok() {
            println!("warning {w}");
        }
    }
    println!("warnings by kind: {kinds:#?}");
    println!("signature | seen translated dropped failed vanilla_remapped");
    for sig in MAGIC {
        let s = report.by_sig.get(sig).copied().unwrap_or_default();
        println!("{} | {} {} {} {} {}", String::from_utf8_lossy(sig), s.seen, s.translated, s.dropped, s.failed, s.vanilla_remapped);
    }
    let output = out.into_output();
    let plugin = Plugin::from_records(&out_name, &["Fallout4.esm"], &output.added).unwrap();
    std::fs::write(out_path, with_form_version(plugin.bytes())).unwrap();
    println!("{} source records, {} written -> {out_path}", only.len(), output.added.len());
}
