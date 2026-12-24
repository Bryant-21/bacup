//! Known-answer controls: WWE's `lodtWaterSelfTest` and the water side of `lodtWaterSlopeSelfTest`, the source
//! flowmap path, and the plane stores read back under F4FS's rules (`ImprovedLODWater.h`).

use std::collections::HashMap;
use std::io::Read;

use super::*;
use crate::format::{CELL_HAS_LAND, CELL_HAS_WATER, FLOW_SOLVED_CONFIDENCE, WATER_TYPE_DEFAULT, height_of_word, height_word};

/// Where the sections land in the tests' virtual file: right after a version-4 header.
const BASE: u64 = 0x110;

fn no_velocity(_: u32) -> Option<(f32, f32)> {
    None
}

/// A synthetic worldspace: level-0 terrain in world units and per-cell water.
struct World {
    cells: (i32, i32),
    spc: i32,
    terrain: Vec<f32>,
    flags: Vec<u16>,
    wh: Vec<f32>,
    wt: Vec<u16>,
    forms: Vec<u32>,
    default_type: u32,
    default_height: f32,
    tops: Option<StaticTops>,
}

impl World {
    fn new(cx: i32, cy: i32, spc: i32, ground: f32) -> Self {
        let n = (cx * cy) as usize;
        Self {
            cells: (cx, cy),
            spc,
            terrain: vec![ground; n * (spc * spc) as usize],
            flags: vec![CELL_HAS_WATER | CELL_HAS_LAND; n],
            wh: vec![450.0; n],
            wt: vec![WATER_TYPE_DEFAULT; n],
            forms: Vec::new(),
            default_type: 0x1111_1111,
            default_height: 450.0,
            tops: None,
        }
    }
    fn gw(&self) -> usize {
        (self.cells.0 * self.spc) as usize
    }
    fn t(&mut self, x: usize, y: usize) -> &mut f32 {
        let gw = self.gw();
        &mut self.terrain[y * gw + x]
    }
    fn cell(&self, cx: i32, cy: i32) -> usize {
        (cy * self.cells.0 + cx) as usize
    }
    fn height(&self, gx: usize, gy: usize) -> f64 {
        height_of_word(height_word(f64::from(self.terrain[gy * self.gw() + gx]), 8.0), 8.0)
    }

    fn build_with(
        &self,
        velocity: &(dyn Fn(u32) -> Option<(f32, f32)> + Sync),
        source_flow: Option<&(dyn Fn(i64, i64) -> Option<(f32, f32)> + Sync)>,
        sloped: &[SlopedWater],
        options: WaterOptions,
    ) -> Result<WaterOut, String> {
        let gw = self.gw();
        let row = |gy: i32, out: &mut [u16]| {
            for (x, o) in out.iter_mut().enumerate() {
                *o = height_word(f64::from(self.terrain[gy as usize * gw + x]), 8.0);
            }
        };
        let gather = self.tops.clone().map(|t| {
            move |_: &dyn Fn(i32, i32) -> bool, out: &mut StaticTops| {
                let want_runs = out.want_runs;
                *out = t.clone();
                if !want_runs {
                    out.runs.clear();
                }
                true
            }
        });
        let input = WaterInput {
            cells_x: self.cells.0,
            cells_y: self.cells.1,
            spc: self.spc,
            min_x: 0,
            min_y: 0,
            quantum: 8.0,
            cell_flags: &self.flags,
            cell_water_h: &self.wh,
            cell_water_t: &self.wt,
            watr_forms: &self.forms,
            default_water_type: self.default_type,
            default_water_height: self.default_height,
            height_row: &row,
            velocity,
            source_flow,
            options,
            sloped_water: sloped,
            static_tops: gather.as_ref().map(|g| g as _),
        };
        build(&input, BASE)
    }

    fn build(&self) -> WaterOut {
        self.build_with(&no_velocity, None, &[], WaterOptions::default()).expect("build")
    }
}

// F4FS's reader, mirrored (ImprovedLODWater.h ParsePlaneHead / LoadTile / ParseBodies / DecodeFlow).

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// The sections laid out as the writer places them, after `BASE` bytes of header.
struct File {
    bytes: Vec<u8>,
    id: u64,
    flow: u64,
    shore: u64,
    surface: u64,
    sky: u64,
}

fn file_of(o: &WaterOut) -> File {
    let mut bytes = vec![0u8; BASE as usize];
    let at = |b: &[u8], bytes: &mut Vec<u8>| {
        let p = bytes.len() as u64;
        bytes.extend_from_slice(b);
        p
    };
    at(&o.body_table, &mut bytes);
    at(&o.name_blob, &mut bytes);
    at(&o.stroke_store, &mut bytes);
    let id = at(&o.id_plane, &mut bytes);
    let flow = at(&o.flow_plane, &mut bytes);
    let shore = at(&o.shore_plane, &mut bytes);
    let surface = at(&o.surface_plane, &mut bytes);
    let sky = at(&o.sky_plane, &mut bytes);
    File { bytes, id, flow, shore, surface, sky }
}

struct Plane {
    edge: usize,
    bps: usize,
    tiles_x: usize,
    /// Per tile: (compressed size, raw word, inflated samples).
    tiles: Vec<(u32, u32, Vec<u8>)>,
    /// One past the last byte the store owns.
    end: u64,
}

fn parse_plane(f: &File, at: u64, cells: (i32, i32), bps: usize) -> Result<Plane, String> {
    let b = &f.bytes;
    let h = at as usize;
    let (tx, ty, edge, sbps) = (u32_at(b, h), u32_at(b, h + 4), u32_at(b, h + 8), u32_at(b, h + 12));
    let (dir_off, data_off) = (u64_at(b, h + 16), u64_at(b, h + 24));
    if tx as i32 != cells.0 || ty as i32 != cells.1 {
        return Err(format!("a plane store tiles {tx}x{ty} where the worldspace is {}x{} cells", cells.0, cells.1));
    }
    if edge == 0 || edge > 4096 || sbps as usize != bps {
        return Err(format!("a plane store declares {sbps} bytes a sample where this plane is {bps}"));
    }
    let n = (tx * ty) as usize;
    let dir_bytes = (n * 16) as u64;
    if dir_off + dir_bytes > b.len() as u64 || data_off < dir_off + dir_bytes {
        return Err("a plane store's directory does not fit the file".into());
    }
    let raw = (edge * edge) as usize * bps;
    let mut tiles = Vec::with_capacity(n);
    let mut end = dir_off + dir_bytes;
    for t in 0..n {
        let e = dir_off as usize + t * 16;
        let (off, csize, word) = (u64_at(b, e), u32_at(b, e + 8), u32_at(b, e + 12));
        if csize == 0 {
            let mut s = Vec::with_capacity(raw);
            for _ in 0..edge * edge {
                for c in 0..bps {
                    s.push((word >> (8 * c)) as u8);
                }
            }
            tiles.push((0, word, s));
            continue;
        }
        if word as usize != raw {
            return Err(format!("a tile says {word} raw bytes; its edge needs {raw}"));
        }
        let z = b.get(off as usize..(off + u64::from(csize)) as usize).ok_or("short read of a tile")?;
        let mut s = Vec::new();
        flate2::read::ZlibDecoder::new(z).read_to_end(&mut s).map_err(|e| format!("inflate: {e}"))?;
        if s.len() != raw {
            return Err("a tile does not inflate to its raw size".into());
        }
        end = end.max(off + u64::from(csize));
        tiles.push((csize, word, s));
    }
    Ok(Plane { edge: edge as usize, bps, tiles_x: tx as usize, tiles, end })
}

impl Plane {
    fn at(&self, x: usize, y: usize) -> u32 {
        let t = &self.tiles[(y / self.edge) * self.tiles_x + x / self.edge].2;
        let k = ((y % self.edge) * self.edge + x % self.edge) * self.bps;
        (0..self.bps).fold(0, |v, c| v | u32::from(t[k + c]) << (8 * c))
    }
    fn uniform(&self, tx: usize, ty: usize) -> Option<u32> {
        let t = &self.tiles[ty * self.tiles_x + tx];
        (t.0 == 0).then_some(t.1)
    }
}

#[derive(Debug, Clone, Copy)]
struct Rec {
    cls: u8,
    wh: f32,
    form: u32,
    area: u32,
    flow: (f32, f32),
    flow_source: u8,
}

fn bodies(o: &WaterOut) -> Vec<Rec> {
    o.body_table
        .chunks_exact(BODY_RECORD_BYTES)
        .enumerate()
        .map(|(i, r)| {
            assert_eq!(u16::from_le_bytes([r[0], r[1]]) as usize, i + 1, "record i is body i + 1");
            let f = |at: usize| f32::from_le_bytes(r[at..at + 4].try_into().unwrap());
            Rec {
                cls: r[2],
                wh: f(4),
                form: u32_at(r, 8),
                area: u32_at(r, 0x0C),
                flow: (f(0x1C), f(0x20)),
                flow_source: r[0x29],
            }
        })
        .collect()
}

/// F4FS `DecodeFlow`, linear encoding: the word's vector in world units a second.
fn decode_flow(word: u16, body: &Rec) -> (f64, f64) {
    if word == 0 {
        return (0.0, 0.0);
    }
    if (word >> 12) & 0xF == 0 {
        return (f64::from(body.flow.0), f64::from(body.flow.1));
    }
    let mean = f64::from(body.flow.0).hypot(f64::from(body.flow.1));
    let a = f64::from(word & 0xFF) / 256.0 * std::f64::consts::TAU;
    let s = f64::from((word >> 8) & 0xF) / 8.0 * mean;
    (a.cos() * s, a.sin() * s)
}

/// Every plane parses, the uniform body ids stay within the table, and each store ends where the next begins.
fn check_planes(o: &WaterOut, cells: (i32, i32)) -> File {
    let f = file_of(o);
    let ids = parse_plane(&f, f.id, cells, 2).unwrap();
    for ty in 0..cells.1 as usize {
        for tx in 0..cells.0 as usize {
            if let Some(v) = ids.uniform(tx, ty) {
                assert!(v as usize <= o.body_count, "a uniform tile names body {v} past {}", o.body_count);
            }
        }
    }
    let stores = [(f.id, 2), (f.flow, 2), (f.shore, 1), (f.surface, 4), (f.sky, 1)];
    let ends = [f.flow, f.shore, f.surface, f.sky, f.bytes.len() as u64];
    for ((at, bps), end) in stores.iter().zip(ends) {
        let p = parse_plane(&f, *at, cells, *bps).unwrap();
        assert_eq!(p.end, end, "the store at {at} owns exactly its bytes");
    }
    assert_eq!(o.stroke_store, vec![0, 0, 0, 0]);
    f
}

const SEA: u32 = 0x1111_1111;

fn control_world() -> World {
    const SPC: i32 = 32;
    const CELLS: i32 = 24;
    let n = (CELLS * SPC) as usize;
    let mut w = World::new(CELLS, CELLS, SPC, 1000.0);
    for y in 0..n {
        for x in 0..96 {
            *w.t(x, y) = -100.0;
        }
    }
    for y in 400..416 {
        for x in 96..608 {
            *w.t(x, y) = -50.0;
        }
    }
    for cx in 3..19 {
        let c = w.cell(cx, 12);
        w.wt[c] = 1;
        w.wh[c] = 450.0 + 50.0 * (cx - 3) as f32;
    }
    for y in 14 * 32..18 * 32 {
        for x in 14 * 32..18 * 32 {
            *w.t(x, y) = 800.0;
        }
    }
    for cy in 14..18 {
        for cx in 14..18 {
            let c = w.cell(cx, cy);
            w.wh[c] = 1000.0;
            w.wt[c] = 2;
        }
    }
    for y in 600..604 {
        for x in 200..204 {
            *w.t(x, y) = 0.0;
        }
    }
    let c = w.cell(200 / SPC, 600 / SPC);
    w.wt[c] = 3;
    w.forms = vec![SEA, 0x2222_2222, 0x3333_3333, 0x4444_4444];
    w.default_type = SEA;
    w
}

#[test]
fn control_nineteen_bodies_and_the_type_blind_refuter() {
    let mut w = control_world();
    let real = w.build();
    let recs = bodies(&real);
    let mut count: HashMap<u32, i32> = HashMap::new();
    let mut area: HashMap<u32, u32> = HashMap::new();
    for r in &recs {
        *count.entry(r.form).or_default() += 1;
        *area.entry(r.form).or_default() += r.area;
    }
    assert_eq!(real.body_count, 19, "1 sea + 16 river steps + 1 lake + 1 puddle\n{}", real.census);
    assert_eq!(count[&SEA], 1, "the sea is ONE body and keeps the worldspace's own form");
    assert_eq!(recs.iter().find(|r| r.form == SEA).unwrap().cls, 0, "the sea reaches the edge");
    assert_eq!(area[&SEA], 73728, "96 columns of 768, not one texel of the river");
    assert_eq!(count[&0x2222_2222], 16, "the stepped river is sixteen bodies, one a plane");
    assert_eq!((count[&0x3333_3333], area[&0x3333_3333]), (1, 16384));
    assert_eq!((count[&0x4444_4444], area[&0x4444_4444]), (1, 16));
    check_planes(&real, (24, 24));
    assert_eq!(real.sky_samples, 32);
    assert!(real.wet_cell.iter().any(|&c| c == 1));

    w.wt.fill(WATER_TYPE_DEFAULT);
    let blind = w.build();
    assert_ne!(blind.body_count, real.body_count, "ignoring water type changes the answer: the refuter fires");
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Ribbon,
    FlatOnly,
    NoRibbon,
}

const RIVER: u32 = 0x0A00_0002;
const STEP: f64 = 128.0;
const YC: f64 = 16384.0;
const HALF: f64 = 512.0;
const X1: f64 = 24576.0;

fn ribbon_z(x: f64) -> f64 {
    1600.0 - x * 256.0 / 4096.0
}

fn slope_build(mode: Mode) -> (World, WaterOut) {
    let mut w = World::new(8, 8, 32, 0.0);
    w.default_type = 0x0A00_0001;
    w.default_height = 0.0;
    w.forms = vec![RIVER];
    for gy in 0..256 {
        for gx in 0..256 {
            let (x, y) = (gx as f64 * STEP, gy as f64 * STEP);
            *w.t(gx, gy) = (ribbon_z(x) - 200.0 + ((y - YC).abs() - 300.0).max(0.0)) as f32;
        }
    }
    for cy in 0..8 {
        for cx in 0..8 {
            let c = w.cell(cx, cy);
            w.flags[c] = CELL_HAS_LAND;
            if cx == 7 {
                w.flags[c] |= CELL_HAS_WATER;
                w.wh[c] = 0.0;
                w.wt[c] = WATER_TYPE_DEFAULT;
            } else if mode == Mode::FlatOnly && cx <= 6 && (cy == 3 || cy == 4) {
                w.flags[c] |= CELL_HAS_WATER;
                w.wh[c] = ribbon_z(f64::from(cx) * 4096.0) as f32;
                w.wt[c] = 0;
            }
        }
    }
    let mut sloped = Vec::new();
    if mode == Mode::Ribbon {
        let mut m = SlopedWater { tris: Vec::new(), form: RIVER };
        let mut v = |x: f64, y: f64| m.tris.extend([x as f32, y as f32, ribbon_z(x) as f32]);
        for s in 0..6 {
            let (xa, xb) = (f64::from(s) * 4096.0, f64::from(s) * 4096.0 + 4096.0);
            v(xa, YC - HALF);
            v(xb, YC - HALF);
            v(xb, YC + HALF);
            v(xa, YC - HALF);
            v(xb, YC + HALF);
            v(xa, YC + HALF);
        }
        sloped.push(m);
    }
    let out = w.build_with(&no_velocity, None, &sloped, WaterOptions::default()).expect("build");
    (w, out)
}

#[derive(Default)]
struct Measure {
    under: i64,
    dry_under: i64,
    wet: i64,
    wet_above_ground: i64,
    max_err: f64,
    min_wet_z: f64,
    ribbon_body: u32,
    one_body: bool,
}

fn measure(w: &World, o: &WaterOut) -> Measure {
    let f = file_of(o);
    let ids = parse_plane(&f, f.id, (8, 8), 2).unwrap();
    let surf = parse_plane(&f, f.surface, (8, 8), 4).unwrap();
    let recs = bodies(o);
    let mut m = Measure { min_wet_z: 1e30, one_body: true, ..Default::default() };
    for gy in 0..256 {
        for gx in 0..256 {
            let (x, y) = (gx as f64 * STEP, gy as f64 * STEP);
            let gr = w.height(gx, gy);
            let id = ids.at(gx, gy);
            let z = (id != 0).then(|| f64::from(recs[id as usize - 1].wh + f32::from_bits(surf.at(gx, gy))));
            if let Some(z) = z {
                m.wet += 1;
                m.wet_above_ground += i64::from(gr >= z);
            }
            let under = x >= 0.0 && x <= X1 && (y - YC).abs() <= HALF;
            if !under || !(gr < ribbon_z(x)) {
                continue;
            }
            m.under += 1;
            let zr = ribbon_z(x);
            match z {
                Some(z) => {
                    m.max_err = m.max_err.max((z - zr).abs());
                    m.min_wet_z = m.min_wet_z.min(zr);
                    if m.ribbon_body == 0 {
                        m.ribbon_body = id;
                    } else if id != m.ribbon_body {
                        m.one_body = false;
                    }
                }
                None => {
                    m.dry_under += 1;
                    m.max_err = m.max_err.max(zr - gr);
                }
            }
        }
    }
    m
}

#[test]
fn sloped_ribbon_is_one_body_on_its_surface() {
    let (w, o) = slope_build(Mode::Ribbon);
    assert_eq!(o.surface_samples, o.body_samples);
    let m = measure(&w, &o);
    assert!(m.under > 0 && m.dry_under == 0 && m.max_err <= 8.0, "(a) max error {} ({} dry)", m.max_err, m.dry_under);
    assert!(m.wet > 0 && m.wet_above_ground == 0, "(b) {} of {} wet texels at or below ground", m.wet_above_ground, m.wet);
    let rec = bodies(&o)[m.ribbon_body as usize - 1];
    assert!(m.one_body && (f64::from(rec.wh) - m.min_wet_z).abs() <= 1e-3 && rec.form == RIVER, "(c) {rec:?}");
    assert_eq!(o.mesh_ref_h.len(), 1);
    assert!(o.cell_sloped.iter().any(|&m| m == 0));

    let f = check_planes(&o, (8, 8));
    let surf = parse_plane(&f, f.surface, (8, 8), 4).unwrap();
    let (mut outside_zero, mut outside, mut inside_carry) = (0, 0, 0);
    for ty in 0..8 {
        for tx in 0..8 {
            let zero = surf.uniform(tx, ty) == Some(0);
            if tx <= 6 && (ty == 3 || ty == 4) {
                inside_carry += i32::from(!zero);
            } else {
                outside += 1;
                outside_zero += i32::from(zero);
            }
        }
    }
    assert!(outside_zero == outside && inside_carry > 0, "(d) {outside_zero} of {outside}, ribbon carries {inside_carry}");
}

#[test]
fn no_ribbon_surface_plane_is_all_uniform_zero() {
    let (_, o) = slope_build(Mode::NoRibbon);
    let f = check_planes(&o, (8, 8));
    let surf = parse_plane(&f, f.surface, (8, 8), 4).unwrap();
    assert!(surf.tiles.iter().all(|t| t.0 == 0 && t.1 == 0));
}

#[test]
fn flat_only_refuter_fails_the_surface_check() {
    let (w, o) = slope_build(Mode::FlatOnly);
    let m = measure(&w, &o);
    assert!(m.under > 0 && m.max_err > 8.0, "(e) the flat-only build must fail (a): max error {}", m.max_err);
}

const RIVER_FORM: u32 = 0x0B00_0001;

/// A straight 16-texel channel from x 40 to 471 along y 100..115, painted, not touching the edge.
fn channel_world() -> World {
    let mut w = World::new(16, 8, 32, 1000.0);
    for y in 100..116 {
        for x in 40..472 {
            *w.t(x, y) = -50.0;
        }
    }
    w.wt.fill(0);
    w.forms = vec![RIVER_FORM];
    w
}

fn flow_at_30(gx: i64, _: i64) -> Option<(f32, f32)> {
    if gx < 60 {
        return None; // the head of the river has no flowmap
    }
    let s = 40.0 + (gx % 7) as f32 * 10.0;
    let a = 30f32.to_radians();
    Some((a.cos() * s, a.sin() * s))
}

#[test]
fn source_flow_sets_per_texel_direction_and_median_code_eight() {
    let w = channel_world();
    let nam0 = |f: u32| (f == RIVER_FORM).then_some((0.0f32, 30.0f32));
    let o = w.build_with(&nam0, Some(&flow_at_30), &[], WaterOptions::default()).unwrap();
    let f = check_planes(&o, (16, 8));
    let recs = bodies(&o);
    assert_eq!(o.body_count, 1);
    let r = recs[0];
    assert_eq!(r.flow_source, FLOW_SOURCE_FLOWMAP);
    assert_eq!(o.flow_encoding, 0);
    let mean_dir = f64::from(r.flow.1).atan2(f64::from(r.flow.0)).to_degrees();
    assert!((mean_dir - 30.0).abs() < 1e-3, "mean direction {mean_dir}");
    assert!((f64::from(r.flow.0).hypot(f64::from(r.flow.1)) - 30.0).abs() < 1e-3, "magnitude from NAM0");

    let ids = parse_plane(&f, f.id, (16, 8), 2).unwrap();
    let flow = parse_plane(&f, f.flow, (16, 8), 2).unwrap();
    let mut codes = Vec::new();
    for gy in 0..256 {
        for gx in 0..512 {
            if ids.at(gx, gy) == 0 {
                assert_eq!(flow.at(gx, gy), 0, "dry writes 0");
                continue;
            }
            let word = flow.at(gx, gy) as u16;
            if gx < 60 {
                assert_eq!(word >> 12, 0, "no source flow: the body's constant word");
                assert_eq!((word >> 8) & 0xF, 8);
                continue;
            }
            assert_eq!(word >> 12, FLOW_SOLVED_CONFIDENCE);
            let (vx, vy) = decode_flow(word, &r);
            let deg = vy.atan2(vx).to_degrees();
            assert!((deg - 30.0).abs() <= 1.5, "texel ({gx}, {gy}) decodes to {deg} degrees");
            codes.push((word >> 8) & 0xF);
        }
    }
    codes.sort_unstable();
    assert_eq!(codes[codes.len() / 2], 8, "the median texel codes as 8");
    assert!(codes.iter().all(|&c| (1..=15).contains(&c)));

    // no NAM0: the magnitude is the mean source speed
    let o = w.build_with(&no_velocity, Some(&flow_at_30), &[], WaterOptions::default()).unwrap();
    let r = bodies(&o)[0];
    let speeds: Vec<f64> = (60..472).map(|gx: i64| 40.0 + (gx % 7) as f64 * 10.0).collect();
    let mean = speeds.iter().sum::<f64>() / speeds.len() as f64;
    assert!((f64::from(r.flow.0).hypot(f64::from(r.flow.1)) - mean).abs() < 1e-2);
    assert_eq!(r.flow_source, FLOW_SOURCE_FLOWMAP);

    // no source flow at all: exactly WWE's constant word (form NAM0)
    let o = w.build_with(&nam0, None, &[], WaterOptions::default()).unwrap();
    assert_ne!(bodies(&o)[0].flow_source, FLOW_SOURCE_FLOWMAP);
}

#[test]
fn lake_without_source_flow_writes_uniform_tiles() {
    const LAKE: u32 = 0x0C00_0001;
    let mut w = World::new(8, 8, 32, 1000.0);
    for y in 3 * 32..5 * 32 {
        for x in 2 * 32..6 * 32 {
            *w.t(x, y) = 0.0;
        }
    }
    w.wt.fill(0);
    w.forms = vec![LAKE];
    let nam0 = |_: u32| Some((10.0f32, 0.0f32));
    let none = |_: i64, _: i64| None;
    let o = w.build_with(&nam0, Some(&none), &[], WaterOptions::default()).unwrap();
    let r = bodies(&o)[0];
    assert_eq!((o.body_count, r.cls, r.flow_source), (1, 2, 1), "an elongated lake with no outlet flows by NAM0");
    let f = check_planes(&o, (8, 8));
    let flow = parse_plane(&f, f.flow, (8, 8), 2).unwrap();
    for ty in 0..8 {
        for tx in 0..8 {
            let lake = (2..6).contains(&tx) && (3..5).contains(&ty);
            assert_eq!(flow.uniform(tx, ty), Some(if lake { 0x0800 } else { 0 }), "tile ({tx}, {ty})");
        }
    }
}

#[test]
fn a_deck_over_the_water_darkens_its_sky_byte() {
    let mut w = World::new(8, 8, 32, 1000.0);
    for y in 3 * 32..5 * 32 {
        for x in 2 * 32..6 * 32 {
            *w.t(x, y) = 0.0;
        }
    }
    let sky_at = |w: &World| {
        let o = w.build();
        let f = check_planes(&o, (8, 8));
        parse_plane(&f, f.sky, (8, 8), 1).unwrap().at(129, 129)
    };
    let open = sky_at(&w);
    // one 128-unit square at (128, 128) whose LOD surfaces float 50..150 above the water: a ceiling, so a slab
    w.tops = Some(StaticTops {
        gx0: 128,
        gy0: 128,
        gw: 1,
        gh: 1,
        hi: vec![600.0],
        lo: vec![500.0],
        runs: vec![SlabRun { o: 0, lo: 500.0, hi: 600.0 }],
        census: "deck".into(),
        ..Default::default()
    });
    let decked = sky_at(&w);
    assert!(open > 1 && decked >= 1 && decked < open, "open {open}, under the deck {decked}");
}
