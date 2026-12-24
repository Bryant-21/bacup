//! The FO4→Starfield translate stage on real records, without a regen: every non-placed record of the given
//! signatures, then a sample of worldspaces, cells and placed refs through the cell pass' session. Prints counts and
//! decisions, and writes one line per output record: `<sig> <source id> <hex sub>...`.
//!
//! cargo run -p conv_translate_stage --example fo4_starfield_probe -- <Fallout4.esm> <Starfield.esm> <out.txt> SIG...
//!     [every Nth placed ref, default 40]

use std::io::Write;
use std::sync::Arc;

use conv_core::plugin::{Plugin, Rec, Sig};
use conv_translate::emit::Emitter;
use conv_translate::world::{RunConfig, World};
use conv_translate_stage::{run, subset, Options};

fn line(out: &mut impl Write, id: u32, rec: &Rec) {
    write!(out, "{} {id:08X} {:08X}", String::from_utf8_lossy(&rec.sig), rec.form_id).unwrap();
    for s in &rec.subs {
        write!(out, " {}:", String::from_utf8_lossy(&s.sig)).unwrap();
        s.data.iter().for_each(|b| write!(out, "{b:02x}").unwrap());
    }
    writeln!(out).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [fo4, starfield, out_path, rest @ ..] = args.as_slice() else { panic!("usage: <Fallout4.esm> <Starfield.esm> <out.txt> SIG... [N]") };
    let every: usize = rest.last().and_then(|n| n.parse().ok()).unwrap_or(40);
    let sigs: Vec<Sig> = rest.iter().filter_map(|s| s.as_bytes().try_into().ok()).filter(|s: &Sig| s[0].is_ascii_uppercase()).collect();
    let started = std::time::Instant::now();
    let fo4 = Arc::new(Plugin::open(std::path::Path::new(fo4)).unwrap());
    let starfield = Arc::new(Plugin::open(std::path::Path::new(starfield)).unwrap());
    let base_of = |raw: u32| fo4.read(raw).and_then(|r| r.first(b"NAME").map(|d| u32::from_le_bytes(d[..4].try_into().unwrap())));
    let refs: Vec<u32> = fo4.form_ids(b"REFR").iter().copied().step_by(every).filter(|r| base_of(*r).and_then(|b| fo4.sig(b)).is_some_and(|s| sigs.contains(&s))).collect();
    let cells: Vec<u32> = fo4.form_ids(b"CELL").iter().copied().step_by(every).collect();
    let worlds: Vec<u32> = fo4.form_ids(b"WRLD").to_vec();
    let source = fo4.clone();
    let others = source.all_form_ids().filter_map(|id| source.sig(id)).filter(|s| !sigs.contains(s));
    let opts = Options { exclude: others.chain([*b"CELL", *b"REFR"]).collect(), ..Options::default() };

    let config = || RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Probe.esm".into(), target_localized: true };
    let mut main = World::new(config(), source.clone(), false, Default::default(), vec![], vec![starfield.clone()]).unwrap();
    let target = Plugin::from_records("Probe.esm", &["Starfield.esm"], &[]).unwrap();
    let mut out = conv_core::world::World::new(target, main.masters.clone(), Some(source.clone()));
    let mut emitter = Emitter::new("starfield", &["Starfield.esm".into()], None);
    let ran = run(&mut main, &opts, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
    let mut persisted = subset::persist(&mut main, ran.state, &opts).unwrap();
    drop(main);
    for sig in &sigs {
        println!("{} {:?}", String::from_utf8_lossy(sig), ran.report.by_sig.get(sig));
    }
    let mut kinds: std::collections::BTreeMap<&str, usize> = Default::default();
    ran.report.decisions.iter().for_each(|d| *kinds.entry(d.kind).or_default() += 1);
    println!("decisions {kinds:?}");

    let mut file = std::io::BufWriter::new(std::fs::File::create(out_path).unwrap());
    let output = out.into_output();
    output.added.iter().for_each(|rec| line(&mut file, 0, rec));
    let mut later = World::new(config(), source.clone(), false, Default::default(), vec![], vec![starfield]).unwrap();
    let mut session = subset::Session::open(&mut later, &mut persisted, subset::SubsetOptions { ignore_skip: true, class_a: true, ..Default::default() }).unwrap();
    for (sig, ids) in [(*b"WRLD", &worlds), (*b"CELL", &cells), (*b"REFR", &refs)] {
        let rows: Vec<(Sig, u32)> = ids.iter().map(|id| (sig, *id)).collect();
        let cands = session.translate(&rows, None);
        println!("{} {} of {}", String::from_utf8_lossy(&sig), cands.iter().filter(|c| c.live()).count(), rows.len());
        for ((_, id), c) in rows.iter().zip(&cands).filter(|(_, c)| c.live()) {
            line(&mut file, *id, &session.emit(c, &mut emitter));
        }
    }
    eprintln!("{:?}", started.elapsed());
}
