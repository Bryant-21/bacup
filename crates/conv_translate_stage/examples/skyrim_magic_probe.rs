//! The Skyrim→FO4 translate stage on the magic closure of a few source records, without a regen: every
//! SPEL/SHOU/MGEF/PROJ/EXPL/HAZD/ARTO/EFSH/IPDS/IPCT/LIGH/ENCH/WOOP reachable from the roots runs the
//! stage's own hooks, map, pass A/F/E (no creature plan, no preflight EditorID seeding), and the result is
//! written as an unlocalized FO4 plugin for `modkit esp get-record` / `check-errors`.
//!
//! cargo run -p conv_translate_stage --release --example skyrim_magic_probe -- <Skyrim.esm> <Strings dir>
//!     <Fallout4.esm> <out.esp> <root hex>...

use std::path::Path;
use std::sync::Arc;

use conv_core::plugin::{Plugin, Sig};
use conv_translate::default::Decoder;
use conv_translate::driver::mapper::{EidIndex, Mapper, MapperState};
use conv_translate::driver::{self, DriverConfig};
use conv_translate::emit::Emitter;
use conv_translate::baseline::gate::load_source_strings;
use conv_translate::site::SiteKind;
use conv_translate::world::{RunConfig, World};
use conv_translate_stage::{enumeration, hooks, skip_signatures, Options};
use rustc_hash::FxHashSet;

const MAGIC: [&Sig; 13] = [b"SPEL", b"SHOU", b"MGEF", b"PROJ", b"EXPL", b"HAZD", b"ARTO", b"EFSH", b"IPDS", b"IPCT", b"LIGH", b"ENCH", b"WOOP"];

/// `Plugin::from_records` writes zero record versions; FO4 reads form version < 128 EFSH/... as old layouts.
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
    let [skyrim, strings, fo4, out_path, roots @ ..] = args.as_slice() else { panic!("usage: <Skyrim.esm> <Strings dir> <Fallout4.esm> <out.esp> <root hex>...") };
    let source = Arc::new(Plugin::open(Path::new(skyrim)).unwrap());
    let fo4 = Arc::new(Plugin::open(Path::new(fo4)).unwrap());
    let strings = load_source_strings(&source.name, Path::new(strings), "en");
    let out_name = Path::new(out_path).file_name().unwrap().to_string_lossy().into_owned();
    let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: out_name.clone(), target_localized: false };
    let mut world = World::new(config, source.clone(), true, strings, Vec::new(), vec![fo4.clone()]).unwrap();

    let decoder = Decoder::new(&world);
    let mut closure: FxHashSet<u32> = FxHashSet::default();
    let mut queue: Vec<u32> = roots.iter().map(|r| u32::from_str_radix(r, 16).unwrap()).collect();
    while let Some(raw) = queue.pop() {
        let Some(rec) = source.read(raw) else { continue };
        if !MAGIC.contains(&&rec.sig) || !closure.insert(raw) {
            continue;
        }
        let d = decoder.decode(&world, &rec);
        if std::env::var("PROBE_SITES").is_ok_and(|s| s.as_bytes() == rec.sig) {
            let subs: Vec<String> = d.trec.subs.iter().enumerate().map(|(j, s)| format!("{}({:?},{}B,{} sites)", String::from_utf8_lossy(&s.sig), d.kinds[j], s.data.len(), d.trec.sites_in(j).count())).collect();
            println!("sites {raw:06X}: {}", subs.join(" "));
        }
        for site in &d.trec.sites {
            if let SiteKind::FormRef(k) = site.kind
                && k.local != 0
                && k.plugin == world.names.get(&source.name).unwrap()
            {
                queue.push(k.local);
            }
        }
    }

    let opts = Options { whole_plugin: false, ..Options::default() };
    let skip = skip_signatures(&world, &opts).unwrap();
    let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
    let masters = world.masters.clone();
    let eids = EidIndex::from_masters(&masters, &sigs, &mut world.names);
    let mut state = MapperState::new(driver::mapper_options(&world), Arc::new(eids));
    let mappings = conv_rules_skyrim::translate::seed::seed_mappings(&world);
    world.mapper.extend(mappings);
    let mut map = std::mem::take(&mut world.mapper);
    let _runtime = conv_rules_skyrim::translate::seed::allocate_runtime_records(&world, &decoder, &mut Mapper { state: &mut state, map: &mut map }).unwrap();
    world.mapper = map;
    let hooks = hooks(&world, &skip, false).unwrap();
    let only: Vec<(Sig, u32)> = enumeration(&world, false, true).into_iter().filter(|(_, raw)| closure.contains(raw)).collect();
    let mut config = DriverConfig::for_pair(&world);
    config.whole_plugin = false;
    let target = Plugin::from_records(&out_name, &["Fallout4.esm"], &[]).unwrap();
    let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(world.source.clone()));
    let mut emitter = Emitter::new("fo4", &["Fallout4.esm".to_string()], None);
    if let Ok(trace) = std::env::var("PROBE_TRACE") {
        let raw = u32::from_str_radix(&trace, 16).unwrap();
        let parts = driver::Parts::new(&world).unwrap();
        let sig = source.sig(raw).unwrap();
        let mut c = driver::p_pre(&world, &parts, &hooks, &config, sig, raw);
        let show = |what: &str, c: &conv_translate::driver::Cand| {
            let subs: Vec<String> = c.rec.subs.iter().enumerate().map(|(j, s)| format!("{}({:?},{}B,{:?})", String::from_utf8_lossy(&s.sig), c.kinds[j], s.data.len(), c.rec.sites_in(j).map(|x| x.off).collect::<Vec<_>>())).collect();
            println!("trace {what} {:?}: {}", c.disposition, subs.join(" "));
        };
        show("pre", &c);
        driver::p_map(&world, &state, &hooks, &mut c);
        show("map", &c);
    }
    let report = driver::run(&mut world, &mut state, &hooks, &config, &only, &mut out, &mut emitter).unwrap();
    for w in &report.warnings {
        println!("warning {w}");
    }
    for d in &report.decisions {
        println!("decision {d:?}");
    }
    let output = out.into_output();
    let plugin = Plugin::from_records(&out_name, &["Fallout4.esm"], &output.added).unwrap();
    std::fs::write(out_path, with_form_version(plugin.bytes())).unwrap();
    let mut sigs: Vec<String> = output.added.iter().map(|r| String::from_utf8_lossy(&r.sig).into_owned()).collect();
    sigs.sort();
    sigs.dedup_by(|a, b| a == b);
    println!("closure {} source records, {} written ({sigs:?}) -> {out_path}", only.len(), output.added.len());
}
