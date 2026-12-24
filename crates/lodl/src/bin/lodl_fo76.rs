//! `lodl_fo76 --plugin <esm> --btd <btd> --flowmaps <dir> --data <dir>... --worldspace <EDID> --out <dir>`: writes
//! `<out>/FO4CSLOD/<EDID>/<EDID>.lodl` for a converted Fallout 76 worldspace, then reads it back.

use std::path::PathBuf;
use std::time::Instant;

use lodl_native::fo76::{Fo76Inputs, Fo76Source, water};
use terrain_native::btd::BtdFile;
use lodl_native::format::{BODY_RECORD_BYTES, CELL_HAS_WATER};
use lodl_native::read::LodlFile;
use lodl_native::source::LodlSource;
use lodl_native::write::{LodlOptions, write};

fn main() {
    if let Err(e) = run() {
        eprintln!("lodl_fo76: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let (mut plugin, mut btd, mut flowmaps, mut ws, mut out) = (None, None, None, None, None);
    let mut data = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--plugin" => plugin = Some(val()?),
            "--btd" => btd = Some(val()?),
            "--flowmaps" => flowmaps = Some(PathBuf::from(val()?)),
            "--data" => data.push(PathBuf::from(val()?)),
            "--worldspace" => ws = Some(val()?),
            "--out" => out = Some(PathBuf::from(val()?)),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    fn need<T>(v: Option<T>, n: &str) -> Result<T, String> {
        v.ok_or(format!("missing {n}"))
    }
    let (plugin, btd, flowmaps, ws, out) = (
        need(plugin, "--plugin")?,
        need(btd, "--btd")?,
        need(flowmaps, "--flowmaps")?,
        need(ws, "--worldspace")?,
        need(out, "--out")?,
    );

    let t0 = Instant::now();
    let src = Fo76Source::open(&Fo76Inputs { plugin: &plugin, btd: &btd, flowmaps: &flowmaps, data: &data, worldspace: &ws })?;
    let t_open = t0.elapsed();
    for n in &src.notes {
        println!("{n}");
    }
    let opts = LodlOptions { height_quantum: src.quantum(), block_edge: 128, ..LodlOptions::default() };
    let path = out.join("FO4CSLOD").join(src.edid()).join(format!("{}.lodl", src.edid()));
    let t1 = Instant::now();
    let r = write(&src, &opts, &path)?;
    let t_write = t1.elapsed();
    for n in &r.notes {
        println!("{n}");
    }
    println!(
        "wrote {} (version {}, {}x{} cells, {} land, {} water, quantum {}): open {:.1}s, write {:.1}s",
        r.path.display(),
        r.version,
        r.cells_x,
        r.cells_y,
        r.land_cells,
        r.water_cells,
        opts.height_quantum,
        t_open.as_secs_f64(),
        t_write.as_secs_f64()
    );

    let f = LodlFile::open(&path)?;
    let b = f.bytes();
    let rd = |at: usize, n: usize| &b[at..at + n];
    let table = u64::from_le_bytes(rd(0xA0, 8).try_into().unwrap()) as usize;
    let (mut cls, mut src_count) = ([0usize; 3], [0usize; 6]);
    for i in 0..f.body_count as usize {
        let rec = rd(table + i * BODY_RECORD_BYTES, BODY_RECORD_BYTES);
        cls[usize::from(rec[2]).min(2)] += 1;
        src_count[usize::from(rec[0x29]).min(5)] += 1;
    }
    let mut wet = 0;
    for cy in f.min_y..=f.max_y {
        for cx in f.min_x..=f.max_x {
            wet += usize::from(f.cell(cx, cy).is_some_and(|c| c.4 & CELL_HAS_WATER != 0));
        }
    }
    println!(
        "read back: LodlFile::open OK, version {}, sections {:#x}, {} bytes, plugins {:?}, bodies {} (sea {}, river {}, \
         lake {}), flow source none/nam0/bed/drain/stroke/flowmap {:?}, wet cells {wet}",
        f.version,
        f.sections,
        b.len(),
        f.plugins,
        f.body_count,
        cls[0],
        cls[1],
        cls[2],
        src_count
    );
    spot_heights(&f, &btd)?;
    spot_river(&f, table, &flowmaps);
    Ok(())
}

/// Heights at a spread of cells against the .btd's own, shifted by half a cell: within half a quantum.
fn spot_heights(f: &LodlFile, btd: &str) -> Result<(), String> {
    let mut b = BtdFile::open(btd).map_err(|e| e.to_string())?;
    let h = b.header().clone();
    let world = |v: u16| f64::from(h.world_height_min) + f64::from(v) / 65535.0 * f64::from(h.world_height_max - h.world_height_min);
    let (mut worst, mut n) = (0f64, 0);
    for (fx, fy) in [(0.5, 0.5), (0.25, 0.3), (0.7, 0.6), (0.4, 0.8), (0.8, 0.2)] {
        let cx = f.min_x + (f64::from(f.cells_x()) * fx) as i32;
        let cy = f.min_y + (f64::from(f.cells_y()) * fy) as i32;
        for (i, j) in [(0, 0), (63, 64), (64, 63), (127, 127), (17, 101)] {
            let (gx, gy) = (cx * 128 + i + 64, cy * 128 + j + 64);
            let (bx, by) = (gx.div_euclid(128), gy.div_euclid(128));
            let Ok(cell) = b.cell_height_map_u16(bx, by, 0) else { continue };
            let want = world(cell[(gy.rem_euclid(128) * 128 + gx.rem_euclid(128)) as usize]);
            let got = f64::from(f.height((cx - f.min_x) * 128 + i, (cy - f.min_y) * 128 + j));
            worst = worst.max((got - want).abs());
            n += 1;
        }
    }
    println!(
        "spot heights: {n} samples vs the .btd shifted by 64, worst |diff| {worst:.3} (half a quantum = {:.3}) {}",
        f.quantum / 2.0,
        if worst <= f64::from(f.quantum) / 2.0 + 1e-3 { "OK" } else { "FAIL" }
    );
    Ok(())
}

/// The biggest flowmap river: its class, and its flow words against the flowmap at a few wet texels.
fn spot_river(f: &LodlFile, table: usize, flowmaps: &std::path::Path) {
    let (Some(ids), Some(flow)) = (&f.id_store, &f.flow_store) else { return };
    let b = f.bytes();
    let rec = |i: usize| &b[table + i * BODY_RECORD_BYTES..][..BODY_RECORD_BYTES];
    let i16_at = |r: &[u8], o: usize| i32::from(i16::from_le_bytes([r[o], r[o + 1]]));
    let Some(k) = (0..f.body_count as usize)
        .filter(|&i| rec(i)[0x29] == 5)
        .max_by_key(|&i| u32::from_le_bytes(rec(i)[12..16].try_into().unwrap()))
    else {
        println!("spot river: no body takes its flow from a flowmap");
        return;
    };
    let r = rec(k);
    let id = u32::from(u16::from_le_bytes([r[0], r[1]]));
    let (x0, y0, x1, y1) = (i16_at(r, 16), i16_at(r, 18), i16_at(r, 20), i16_at(r, 22));
    println!(
        "spot river: body {id} class {} area {} cells {x0}..{x1} x {y0}..{y1}",
        ["sea", "river", "lake"][usize::from(r[2]).min(2)],
        u32::from_le_bytes(r[12..16].try_into().unwrap())
    );
    let maps = water::load_flowmaps(flowmaps);
    let s = f.body_samples;
    let mut shown = 0;
    'cells: for cy in y0..=y1 {
        for cx in x0..=x1 {
            for (i, j) in [(s / 2, s / 2), (s / 4, s / 4)] {
                let (px, py) = ((cx - f.min_x) * s + i, (cy - f.min_y) * s + j);
                if f.plane_sample(ids, px, py, 0) != id {
                    continue;
                }
                let step = 4096.0 / f64::from(s);
                let Some((e, n)) = water::flow_at(&maps, f64::from(cx) * 4096.0 + f64::from(i) * step, f64::from(cy) * 4096.0 + f64::from(j) * step)
                else {
                    continue;
                };
                let fs = f.flow_samples;
                let word = f.plane_sample(flow, (cx - f.min_x) * fs + i * fs / s, (cy - f.min_y) * fs + j * fs / s, 0);
                let map_deg = f64::from(n).atan2(f64::from(e)).to_degrees().rem_euclid(360.0);
                let word_deg = f64::from(word & 0xFF) * 360.0 / 256.0;
                let d = (word_deg - map_deg + 540.0).rem_euclid(360.0) - 180.0;
                println!(
                    "  cell ({cx},{cy}) texel ({i},{j}): flowmap {map_deg:.1} deg, word {word:#06x} -> {word_deg:.1} deg \
                     speed {} conf {}, off by {d:.1} deg",
                    (word >> 8) & 15,
                    word >> 12
                );
                shown += 1;
                if shown == 4 {
                    break 'cells;
                }
            }
        }
    }
}
