use std::path::{Path, PathBuf};
use std::sync::Arc;

use conv_core::plugin::{Plugin, Rec, Sig};
use conv_translate::driver::mapper::{EidIndex, MapperState};
use conv_translate::driver::{self, DriverConfig};
use conv_translate::emit::Emitter;
use conv_translate::maps::{map_step, target::target_step, PairMap};

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn sig4(text: &str) -> Sig {
    let mut s = [b' '; 4];
    s.iter_mut().zip(text.bytes()).for_each(|(d, b)| *d = b);
    s
}

/// The REV-8 (SFBGS004.esm) through the driver with the Starfield hooks: its FURN must stay an
/// activatable "Drive" seat furniture on a vanilla FO4 sit animation, and the mounted laser and its
/// projectile/impact chain must translate.
///
/// `cargo test -p conv_rules_starfield --test widen rev8 -- --ignored --nocapture`
#[test]
#[ignore]
fn rev8_converts_as_seat_furniture_with_its_weapon() {
    use conv_translate::baseline::gate::load_source_strings;
    use conv_translate::world::{RunConfig, World};
    let data = PathBuf::from(env_or("STARFIELD_DATA_DIR", "C:/Games/Starfield/Data"));
    let source = Arc::new(Plugin::open(&data.join("SFBGS004.esm")).unwrap());
    let starfield = Arc::new(Plugin::open(&data.join("Starfield.esm")).unwrap());
    let strings = load_source_strings("SFBGS004.esm", &data.join("Strings"), "en");
    let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "SFBGS004.esm".into(), target_localized: false };
    let fo4 = Arc::new(Plugin::open(&Path::new(&env_or("TRANSLATE_FO4_DATA", "C:/Games/Fallout 4/Data")).join("Fallout4.esm")).unwrap());
    let localized = source.is_localized();
    let mut world = World::new(config, source.clone(), localized, strings, vec![starfield], vec![fo4]).unwrap();
    let probe: Vec<Sig> = ["FURN", "WEAP", "PROJ", "EXPL", "IPDS", "IPCT", "KYWD"].map(sig4).to_vec();
    let enumeration: Vec<(Sig, u32)> = probe.iter().flat_map(|s| world.source.form_ids(s).iter().map(move |id| (*s, *id))).collect();
    let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
    let masters = world.masters.clone();
    let eids = EidIndex::from_masters(&masters, &sigs, &mut world.names);
    let mut state = MapperState::new(driver::mapper_options(&world), Arc::new(eids));
    let mut hooks = conv_rules_starfield::translate::hooks(&world);
    hooks.map = Some(map_step(PairMap::for_pair("starfield", "fo4").unwrap()));
    hooks.target = vec![target_step()];
    let config = DriverConfig::for_pair(&world);
    let target = Plugin::from_records("SFBGS004.esm", &["Fallout4.esm"], &[]).unwrap();
    let mut out = conv_core::world::World::new(target, masters, Some(world.source.clone()));
    let mut emitter = Emitter::new("fo4", &["Fallout4.esm".to_string()], None);
    let report = driver::run(&mut world, &mut state, &hooks, &config, &enumeration, &mut out, &mut emitter).unwrap();
    for sig in &probe {
        println!("{} {:?}", String::from_utf8_lossy(sig), report.by_sig.get(sig).copied().unwrap_or_default());
    }
    for w in report.warnings.iter().filter(|w| w.contains("Rev8") || w.contains("Rover")) {
        println!("warning: {w}");
    }
    let edid = |r: &Rec| r.subs.iter().find(|s| &s.sig == b"EDID").map(|s| String::from_utf8_lossy(&s.data).trim_end_matches('\0').to_string()).unwrap_or_default();
    let rev8 = out.edits().values().find(|r| &r.sig == b"FURN" && edid(r) == "Rev8").expect("Rev8 FURN emitted").clone();
    for s in &rev8.subs {
        println!("FURN {} {}", String::from_utf8_lossy(&s.sig), s.data.iter().take(48).map(|b| format!("{b:02X}")).collect::<String>());
    }
    let sub = |sig: &[u8; 4]| rev8.subs.iter().find(|s| &s.sig == sig).map(|s| s.data.clone()).unwrap_or_default();
    let u32s = |d: &[u8]| d.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<_>>();
    assert!(!sub(b"ATTX").is_empty(), "keeps its \"Drive\" activation text");
    assert_eq!(sub(b"FNPR").first(), Some(&1), "a sit furniture");
    let keywords = u32s(&sub(b"KWDA"));
    assert!(keywords.contains(&0x0003_0BB2), "Fallout4.esm AnimFurnChairSitAnims: {keywords:08X?}");
    assert_eq!(u32s(&sub(b"KSIZ")), [keywords.len() as u32]);
    let markers = u32s(&sub(b"MNAM"))[0];
    assert_eq!((markers & 0x7, markers & 0x0020_0000), (0x7, 0), "three seats, no Starfield Disable Physics bit");
    let snam = sub(b"SNAM");
    assert_eq!(snam.len(), 3 * 24, "driver, companion and Vasco seats");
    let driver_x = f32::from_le_bytes(snam[0..4].try_into().unwrap());
    assert!((driver_x + 0.35 * 69.99125).abs() < 0.01, "seat offsets in units: {driver_x}");
    for row in snam.chunks_exact(24) {
        assert_eq!(row[19], 0x01, "seat keyword is the output plugin's KYWD, not Starfield's raw FE id: {:02X?}", &row[16..20]);
    }
    let laser = out.edits().values().find(|r| &r.sig == b"WEAP" && edid(r) == "Rev8_MountedLaser").expect("mounted laser emitted").clone();
    for s in &laser.subs {
        println!("WEAP {} {}", String::from_utf8_lossy(&s.sig), s.data.iter().take(48).map(|b| format!("{b:02X}")).collect::<String>());
    }
    let weap = |sig: &[u8; 4]| laser.subs.iter().find(|s| &s.sig == sig).map(|s| s.data.clone()).unwrap_or_default();
    assert_eq!(weap(b"DNAM").len(), 132, "rebuilt on the FO4 template (the SFBGS004 record is read, not passed through)");
    assert_eq!(&weap(b"DNAM")[0..4], &[0; 4], "power-based: no ammo");
    let projectile = u32::from_le_bytes(weap(b"FNAM")[29..33].try_into().unwrap());
    let proj = out.edits().values().find(|r| &r.sig == b"PROJ").expect("laser projectile emitted");
    assert_eq!(projectile, proj.form_id, "fires the converted SFBGS004_RoverWeapon projectile");
    let dir = PathBuf::from(env_or("SF_PROBE_OUT", "target/sf_probe"));
    let recs: Vec<Rec> = out.edits().values().filter(|r| probe.contains(&r.sig)).cloned().collect();
    let plugin = Plugin::from_records("SFBGS004.esm", &["Fallout4.esm"], &recs).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Rev8Probe.esm"), plugin.bytes()).unwrap();
}
