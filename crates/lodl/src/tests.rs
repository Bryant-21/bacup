use std::path::Path;

use crate::format::*;
use crate::read::LodlFile;
use crate::source::{CellPlanes, LodlSource};
use crate::water::{SlopedWater, WaterInput, WaterOptions, WaterOut};
use crate::write::{LodlOptions, WriteReport, compute_ao, write_with};

const DEFAULT_WATR: u32 = 0x400;
const CELL_WATR: u32 = 0x500;
const SLOPED_WATR: u32 = 0x600;

struct Synth {
    spc: i32,
    bounds: (i32, i32, i32, i32),
    landless: (i32, i32),
    colour_cell: Option<(i32, i32)>,
    gcvr: bool,
    sloped: Vec<SlopedWater>,
    plugins: Vec<String>,
}

fn hash(a: i32, b: i32, c: i32) -> u32 {
    let mut x = (a as u32).wrapping_mul(0x9E37_79B1) ^ (b as u32).wrapping_mul(0x85EB_CA77) ^ (c as u32).wrapping_mul(0xC2B2_AE3D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^ (x >> 12)
}

impl Synth {
    fn h(&self, cx: i32, cy: i32, lx: i32, ly: i32) -> f32 {
        let x = (cx * self.spc + lx) as f32;
        let y = (cy * self.spc + ly) as f32;
        300.0 * (x * 0.13).sin() + 5.3 * y - 1000.0 + 0.37
    }
    fn is_land(&self, cx: i32, cy: i32) -> bool {
        (cx, cy) != self.landless
    }
}

impl LodlSource for Synth {
    fn edid(&self) -> &str {
        "SynthWorld"
    }
    fn bounds(&self) -> (i32, i32, i32, i32) {
        self.bounds
    }
    fn spc(&self) -> i32 {
        self.spc
    }
    fn default_land(&self) -> f32 {
        -352.0
    }
    fn default_water(&self) -> (u32, f32) {
        (DEFAULT_WATR, -10.0)
    }
    fn range(&self, cx: i32, cy: i32) -> Option<(f32, f32)> {
        self.is_land(cx, cy).then(|| {
            let mut r = (f32::MAX, f32::MIN);
            for ly in 0..self.spc {
                for lx in 0..self.spc {
                    let h = self.h(cx, cy, lx, ly);
                    r = (r.0.min(h), r.1.max(h));
                }
            }
            r
        })
    }
    fn has_colour(&self, cx: i32, cy: i32) -> bool {
        self.colour_cell == Some((cx, cy))
    }
    fn quad_forms(&self, cx: i32, cy: i32, q: i32) -> [u32; 6] {
        [0x100 + (cx + cy + q).rem_euclid(3) as u32, if q == 1 { 0x110 } else { 0 }, 0, 0, 0, 0x200]
    }
    fn quad_gcvr(&self, _cx: i32, _cy: i32, q: i32) -> Vec<u32> {
        if self.gcvr && q == 0 { vec![0x700, 0, 0x701] } else { Vec::new() }
    }
    fn planes(&self, cx: i32, cy: i32, slot_forms: &[u32; 24], quantum: f32) -> Option<CellPlanes> {
        if !self.is_land(cx, cy) {
            return None;
        }
        assert_eq!(slot_forms[5], 0x200, "the writer hands back the interned forms");
        let mut p = CellPlanes::default();
        for ly in 0..self.spc {
            for lx in 0..self.spc {
                p.h.push(height_word(f64::from(self.h(cx, cy, lx, ly)), f64::from(quantum)));
                p.a.push(alpha(cx, cy, lx, ly));
                if self.has_colour(cx, cy) {
                    p.c.push(colour(cx, cy, lx, ly));
                }
                if self.gcvr {
                    p.g.push(gcvr(cx, cy, lx, ly));
                }
            }
        }
        Some(p)
    }
    fn water(&self, cx: i32, cy: i32) -> Option<(f32, u32)> {
        self.is_land(cx, cy).then(|| (0.0, if (cx, cy) == (self.bounds.0, self.bounds.1) { CELL_WATR } else { DEFAULT_WATR }))
    }
    fn sloped_water(&self) -> &[SlopedWater] {
        &self.sloped
    }
    fn plugins(&self) -> Vec<String> {
        self.plugins.clone()
    }
}

fn alpha(cx: i32, cy: i32, lx: i32, ly: i32) -> u16 {
    (hash(cx * 1000 + lx, cy * 1000 + ly, 1) & 0x7FFF) as u16
}
fn colour(cx: i32, cy: i32, lx: i32, ly: i32) -> u16 {
    hash(cx * 1000 + lx, cy * 1000 + ly, 2) as u16
}
fn gcvr(cx: i32, cy: i32, lx: i32, ly: i32) -> u16 {
    (hash(cx * 1000 + lx, cy * 1000 + ly, 3) & 0xFF) as u16
}

fn synth32() -> Synth {
    Synth { spc: 32, bounds: (-1, -1, 1, 0), landless: (1, 0), colour_cell: Some((0, 0)), gcvr: false, sloped: Vec::new(), plugins: Vec::new() }
}

fn no_water(_: &WaterInput<'_>, _: u64) -> Result<WaterOut, String> {
    unreachable!("water is off")
}

/// A water pass that packs one body over the first cell, in `lodtBuildWater`'s section order.
fn stub_water(input: &WaterInput<'_>, base: u64) -> Result<WaterOut, String> {
    let (cx, cy, spc) = (input.cells_x as usize, input.cells_y as usize, input.spc as usize);
    let mut body = Buf::default();
    body.u16(1);
    body.0.resize(BODY_RECORD_BYTES, 0);
    let mut pos = base + BODY_RECORD_BYTES as u64 + 4;
    let mut plane = |bps: usize, fill: &dyn Fn(usize, usize, &mut [u8])| {
        let (bytes, _) = pack_plane(cx, cy, spc, bps, pos, fill);
        pos += bytes.len() as u64;
        bytes
    };
    let id_plane = plane(2, &|tx, ty, out| {
        if (tx, ty) == (0, 0) {
            out.chunks_exact_mut(2).skip(1).for_each(|s| s[0] = 1);
        }
    });
    let flow_plane = plane(2, &|_, _, _| {});
    let shore_plane = plane(1, &|_, _, out| out.fill(255));
    let surface_plane = plane(4, &|_, _, _| {});
    let sky_plane = if input.options.sky_vis { plane(1, &|_, _, _| {}) } else { Vec::new() };
    let landless = input.cell_flags.iter().position(|&f| f & CELL_HAS_LAND == 0).unwrap();
    let mut cell_sloped = vec![-1; cx * cy];
    cell_sloped[landless] = 0;
    let mut wet_cell = vec![0; cx * cy];
    wet_cell[0] = 1;
    wet_cell[landless] = 1;
    Ok(WaterOut {
        body_table: body.0,
        stroke_store: vec![0; 4],
        id_plane,
        flow_plane,
        shore_plane,
        surface_plane,
        sky_plane,
        body_count: 1,
        body_samples: spc as u32,
        flow_samples: spc as u32,
        shore_samples: spc as u32,
        surface_samples: spc as u32,
        sky_samples: spc as u32,
        wet_cell,
        cell_sloped,
        mesh_ref_h: vec![12.0],
        summary: "stub".into(),
        ..Default::default()
    })
}

fn refuse(_: &WaterInput<'_>, _: u64) -> Result<WaterOut, String> {
    Err("no water above the ground".into())
}

/// F4FS `EvaluateLodt` (FarFieldLodtFormat.h), the checks it makes before any block is read.
fn f4fs_evaluate(d: &[u8]) -> Result<(), &'static str> {
    let r32 = |at: usize| u32::from_le_bytes(d[at..at + 4].try_into().unwrap());
    let r64 = |at: usize| u64::from_le_bytes(d[at..at + 8].try_into().unwrap());
    if d.len() < HEADER_V1 {
        return Err("too small");
    }
    if d[..4] != MAGIC {
        return Err("magic");
    }
    let ver = r32(4);
    let hb = match ver {
        3 => HEADER_V3_OLD,
        v => header_bytes(v),
    } as u64;
    if hb == 0 || ver > 5 || (d.len() as u64) < hb {
        return Err("version");
    }
    let (x0, y0, x1, y1) = (r32(8) as i32, r32(12) as i32, r32(16) as i32, r32(20) as i32);
    if x1 < x0 || y1 < y0 {
        return Err("extent");
    }
    let (cx, cy) = (u64::from((x1 - x0 + 1) as u32), u64::from((y1 - y0 + 1) as u32));
    let (spc, be, levels) = (r32(0x18), r32(0x1C), r32(0x20));
    if !spc.is_power_of_two() || spc > 1024 {
        return Err("rate");
    }
    if be == 0 || be % 2 != 0 || be > 1024 {
        return Err("block edge");
    }
    if levels == 0 || levels > 16 {
        return Err("levels");
    }
    let q = f32::from_le_bytes(d[0x2C..0x30].try_into().unwrap());
    if !(q > 0.0 && q < 1.0e6) {
        return Err("quantum");
    }
    let total = r64(0x90);
    if total != d.len() as u64 {
        return Err("size field");
    }
    let offs: Vec<u64> = (0..10).map(|i| r64(0x48 + i * 8)).collect();
    if offs.iter().any(|&o| o < hb || o > total) {
        return Err("offset out of file");
    }
    if offs.windows(2).any(|w| w[0] > w[1]) {
        return Err("offsets not ascending");
    }
    let across = |c: u64, l: u32| (c + (1 << l) - 1) >> l;
    let blocks: u64 = (0..levels).map(|l| across(cx, l) * across(cy, l)).sum();
    if offs[8] - offs[7] != blocks * 16 {
        return Err("directory count");
    }
    let (ao_s, ov_s, sect) = (u64::from(r32(0x3C)), u64::from(r32(0x40)), r32(0x44));
    if offs[4] - offs[3] < cx * 2 * cy * 2 * 12
        || offs[5] - offs[4] < cx * cy * 16
        || offs[6] - offs[5] < cx * ov_s * cy * ov_s * 2
        || (sect & SECT_AO != 0 && offs[7] - offs[6] < cx * ao_s * cy * ao_s)
        || offs[1] - offs[0] < u64::from(r32(0x30)) * 4
        || offs[2] - offs[1] < u64::from(r32(0x34)) * 4
    {
        return Err("section truncated");
    }
    if ver >= 3 && sect & SECT_BODIES != 0 {
        let (o, n, stride) = (r64(0xA0), r32(0xA8), r32(0xAC));
        if o == 0 || n == 0 || r32(0xBC) == 0 || r64(0xC0) == 0 || stride < 48 || o + u64::from(n) * u64::from(stride) > total {
            return Err("body table");
        }
    }
    if sect & SECT_SKY != 0
        && (ver < 4 || r64(0x100) == 0 || sect & SECT_BODIES == 0 || r32(0xBC) == 0 || r32(0x108) != r32(0xBC) || r64(0x100) >= total)
    {
        return Err("sky plane");
    }
    Ok(())
}

/// F4FS `ParseWaterOffsets` (ImprovedLODWater.h): checks bits, never offsets of absent sections. Returns the planes'
/// offsets with their bytes a sample.
fn f4fs_water_offsets(h: &[u8]) -> Result<Vec<(u64, usize)>, String> {
    let r32 = |at: usize| u32::from_le_bytes(h[at..at + 4].try_into().unwrap());
    let r64 = |at: usize| u64::from_le_bytes(h[at..at + 8].try_into().unwrap());
    let (ver, sect) = (r32(4), r32(0x44));
    if ver < 3 || sect & SECT_BODIES == 0 {
        return Err(format!("the file carries no water bodies (version {ver})"));
    }
    if h.len() < 0x100 {
        return Err("short header".into());
    }
    if r64(0xA0) == 0 || r32(0xA8) == 0 || r32(0xBC) == 0 || r64(0xC0) == 0 {
        return Err("the body section is declared but its table, rate or plane is empty".into());
    }
    if r32(0xAC) < 48 {
        return Err("body stride".into());
    }
    let mut planes = vec![(r64(0xC0), 2)];
    if sect & SECT_FLOW != 0 {
        if r32(0xC8) == 0 || r64(0xD0) == 0 {
            return Err("flow".into());
        }
        planes.push((r64(0xD0), 2));
    }
    if sect & SECT_SHORE != 0 {
        if r32(0xD8) == 0 || r32(0xDC) == 0 || r64(0xE0) == 0 {
            return Err("shore".into());
        }
        planes.push((r64(0xE0), 1));
    }
    if sect & SECT_SURFACE != 0 {
        if r64(0xF8) == 0 {
            return Err("surface".into());
        }
        planes.push((r64(0xF8), 4));
    }
    if ver >= 4 && sect & SECT_SKY != 0 {
        if h.len() < 0x110 || r64(0x100) == 0 || r32(0x108) != r32(0xBC) {
            return Err("sky".into());
        }
        planes.push((r64(0x100), 1));
    }
    Ok(planes)
}

fn write_and_read(src: &Synth, opts: &LodlOptions, build: &crate::write::WaterBuild) -> (WriteReport, LodlFile) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("FO4CSLOD/SynthWorld/SynthWorld.lodl");
    let report = write_with(src, opts, &path, build).unwrap();
    let file = LodlFile::open(&path).unwrap();
    f4fs_evaluate(file.bytes()).unwrap();
    (report, file)
}

fn check_terrain(src: &Synth, f: &LodlFile) {
    let (min_x, min_y, ..) = src.bounds;
    let spc = src.spc;
    let default_word = height_word(-352.0, f64::from(f.quantum));
    for gy in 0..f.cells_y() * spc {
        for gx in 0..f.cells_x() * spc {
            let (cx, cy, lx, ly) = (min_x + gx / spc, min_y + gy / spc, gx % spc, gy % spc);
            if !src.is_land(cx, cy) {
                assert_eq!(f.height_word(gx, gy), default_word, "landless ({gx}, {gy})");
                assert_eq!(f.alpha_word(gx, gy), 0);
                assert_eq!(f.colour_word(gx, gy), 0xFFFF);
                assert_eq!(f.ground_cover(gx, gy), 0);
                continue;
            }
            let err = (f.height(gx, gy) - src.h(cx, cy, lx, ly)).abs();
            assert!(err <= f.quantum / 2.0 + 1e-3, "height ({gx}, {gy}) off by {err}");
            assert_eq!(f.alpha_word(gx, gy), alpha(cx, cy, lx, ly), "alpha ({gx}, {gy})");
            let c = if src.has_colour(cx, cy) { colour(cx, cy, lx, ly) } else { 0xFFFF };
            assert_eq!(f.colour_word(gx, gy), if src.colour_cell.is_some() { c } else { 0xFFFF });
            assert_eq!(f.ground_cover(gx, gy), if src.gcvr { gcvr(cx, cy, lx, ly) } else { 0 });
        }
    }
    for cy in src.bounds.1..=src.bounds.3 {
        for cx in src.bounds.0..=src.bounds.2 {
            let (lo, hi, ..) = f.cell(cx, cy).unwrap();
            match src.range(cx, cy) {
                Some(r) => assert_eq!((lo, hi), r),
                None => assert_eq!((lo, hi), (-352.0, -352.0)),
            }
            if !src.is_land(cx, cy) {
                assert_eq!(f.quadrant_slots(cx, cy, 0), [0xFFFF; 6]);
                continue;
            }
            for q in 0..4 {
                let forms = f.quadrant_slots(cx, cy, q).map(|s| if s == 0xFFFF { 0 } else { f.ltex[s as usize] });
                assert_eq!(forms, src.quad_forms(cx, cy, q));
                let g = f.gcvr_slots(cx, cy, q).map(|s| if s == 0xFFFF { 0 } else { f.gcvr[s as usize] });
                let mut want = [0u32; 8];
                src.quad_gcvr(cx, cy, q).iter().enumerate().for_each(|(k, &v)| want[k] = v);
                assert_eq!(g, want);
            }
        }
    }
    // Overview: a subsample of the stored words; landless cells keep 32767. AO is computed from it.
    let k = f.overview_samples;
    let step = spc / k;
    let (ow, oh) = (f.cells_x() * k, f.cells_y() * k);
    let mut grid = Vec::new();
    for oy in 0..oh {
        for ox in 0..ow {
            let land = src.is_land(min_x + ox / k, min_y + oy / k);
            let want = if land { f.height_word(ox * step, oy * step) } else { 32767 };
            assert_eq!(f.overview_word(ox, oy), want);
            grid.push(want);
        }
    }
    let ao = compute_ao(&grid, ow as usize, oh as usize, f.ao_samples, f.quantum);
    for oy in 0..oh {
        for ox in 0..ow {
            assert_eq!(f.ao_sample(ox, oy), ao[(oy * ow + ox) as usize]);
        }
    }
    assert!(ao.iter().any(|&v| v < 255), "the synthetic slope occludes something");
}

#[test]
fn rate_32_with_colour_and_a_landless_cell_round_trips() {
    let src = synth32();
    let opts = LodlOptions { water: None, ..Default::default() };
    let (r, f) = write_and_read(&src, &opts, &no_water);
    assert_eq!((r.version, f.version), (2, 2));
    assert_eq!(f.sections, SECT_COLOUR | SECT_AO | SECT_WATER);
    assert_eq!(f.watr, vec![CELL_WATR], "the worldspace default is never interned");
    assert_eq!((f.default_water_type, f.default_water_height), (DEFAULT_WATR, -10.0));
    let (.., wt, flags) = f.cell(-1, -1).unwrap();
    assert_eq!((wt, flags), (0, CELL_HAS_LAND | CELL_HAS_WATER));
    let (.., wt, flags) = f.cell(0, 0).unwrap();
    assert_eq!((wt, flags), (WATER_TYPE_DEFAULT, CELL_HAS_LAND | CELL_HAS_WATER));
    let (.., flags) = f.cell(1, 0).unwrap();
    assert_eq!(flags, 0);
    assert_eq!(f.block_count, 6 + 2 + 1 + 1);
    check_terrain(&src, &f);
}

#[test]
fn rate_128_with_ground_cover_and_no_colour_round_trips() {
    let src = Synth { spc: 128, bounds: (0, 0, 1, 1), landless: (1, 1), colour_cell: None, gcvr: true, sloped: Vec::new(), plugins: Vec::new() };
    let opts = LodlOptions { height_quantum: 0.25, block_edge: 128, water: None, ..Default::default() };
    let (_, f) = write_and_read(&src, &opts, &no_water);
    assert_eq!(f.sections, SECT_GROUNDCOVER | SECT_AO | SECT_WATER);
    assert_eq!(f.gcvr, vec![0x700, 0x701]);
    check_terrain(&src, &f);
}

#[test]
fn colour_and_ground_cover_together_keep_their_plane_order() {
    let src = Synth { gcvr: true, ..synth32() };
    let opts = LodlOptions { water: None, ..Default::default() };
    let (_, f) = write_and_read(&src, &opts, &no_water);
    assert_eq!(f.sections & (SECT_COLOUR | SECT_GROUNDCOVER), SECT_COLOUR | SECT_GROUNDCOVER);
    check_terrain(&src, &f);
}

fn sloped_everywhere() -> Vec<SlopedWater> {
    vec![SlopedWater { tris: vec![-1e6, -1e6, 0.0, 1e6, -1e6, 0.0, 0.0, 1e6, 50.0], form: SLOPED_WATR }]
}

#[test]
fn water_sections_follow_the_blocks_and_satisfy_f4fs() {
    for sky in [true, false] {
        let src = Synth { sloped: sloped_everywhere(), ..synth32() };
        let opts = LodlOptions { water: Some(WaterOptions { sky_vis: sky, ..Default::default() }), ..Default::default() };
        let (r, f) = write_and_read(&src, &opts, &stub_water);
        let version = if sky { 4 } else { 3 };
        assert_eq!((r.version, f.version), (version, version));
        assert_eq!(f.bytes().len() as u64, u64::from_le_bytes(f.bytes()[0x90..0x98].try_into().unwrap()));
        let want = SECT_COLOUR | SECT_AO | SECT_WATER | SECT_BODIES | SECT_FLOW | SECT_SHORE | SECT_STROKE | SECT_SURFACE;
        assert_eq!(f.sections, if sky { want | SECT_SKY } else { want });
        assert_eq!(f.watr, vec![CELL_WATR, SLOPED_WATR]);

        let planes = f4fs_water_offsets(&f.bytes()[..header_bytes(version)]).unwrap();
        let data_at = u64::from_le_bytes(f.bytes()[0x88..0x90].try_into().unwrap());
        let mut last = data_at;
        for (o, bps) in planes {
            assert!(o > last, "water sections are appended after the block data, in order");
            last = o;
            let d = &f.bytes()[o as usize..];
            assert_eq!(u32::from_le_bytes(d[12..16].try_into().unwrap()) as usize, bps);
            assert_eq!(u64::from_le_bytes(d[16..24].try_into().unwrap()), o + 32);
        }
        let ids = f.id_store.as_ref().unwrap();
        assert_eq!(f.plane_sample(ids, 0, 0, 9), 0);
        assert_eq!(f.plane_sample(ids, 5, 3, 9), 1);
        assert_eq!(ids.uniform(1, 0), Some(0));
        assert_eq!(f.shore_store.as_ref().unwrap().uniform(2, 1), Some(255));
        assert_eq!(f.sky_store.is_some(), sky);

        // The wet cell keeps bit 0, a dry cell under its water height loses it (height and type stay),
        // and the landless cell only the sloped mesh wets takes the mesh's height and type.
        let c = f.cell(-1, -1).unwrap();
        assert_eq!((c.3, c.4), (0, CELL_HAS_LAND | CELL_HAS_WATER));
        let c = f.cell(0, -1).unwrap();
        assert_eq!((c.2, c.3, c.4), (0.0, WATER_TYPE_DEFAULT, CELL_HAS_LAND));
        let c = f.cell(1, 0).unwrap();
        assert_eq!((c.2, c.3, c.4), (12.0, 1, CELL_HAS_WATER));
        assert!(r.notes[0].contains("2 cell(s) with water over ground, 4 cleared"), "{:?}", r.notes);
        check_terrain(&src, &f);
    }
}

#[test]
fn a_refusing_water_pass_falls_back_to_the_asked_version() {
    let src = synth32();
    let (r, f) = write_and_read(&src, &LodlOptions::default(), &refuse);
    assert_eq!(f.version, 2);
    assert_eq!(f.sections & !(SECT_COLOUR | SECT_AO | SECT_WATER), 0);
    assert!(r.notes.iter().any(|n| n.contains("no water above the ground")), "{:?}", r.notes);

    let strict = LodlOptions { water: Some(WaterOptions { fallback_v2: false, ..Default::default() }), ..Default::default() };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.lodl");
    let err = write_with(&src, &strict, &path, &refuse).unwrap_err();
    assert!(err.starts_with("water bodies: "), "{err}");
    assert!(!path.exists(), "the partial file is removed");
}

#[test]
fn header_versions_one_to_four_and_no_other() {
    let src = synth32();
    for v in 1..=4 {
        let opts = LodlOptions { header_version: v, water: None, ..Default::default() };
        let (_, f) = write_and_read(&src, &opts, &no_water);
        assert_eq!(f.version, v);
        assert_eq!(u64::from_le_bytes(f.bytes()[0x48..0x50].try_into().unwrap()), header_bytes(v) as u64);
        assert!(f4fs_water_offsets(&f.bytes()[..header_bytes(v)]).is_err(), "no bodies without the bit");
    }
    let dir = tempfile::tempdir().unwrap();
    let opts = LodlOptions { header_version: 5, water: None, ..Default::default() };
    assert!(write_with(&src, &opts, &dir.path().join("x.lodl"), &no_water).unwrap_err().contains("plugin table"));
    let opts = LodlOptions { header_version: 6, water: None, ..Default::default() };
    assert!(write_with(&src, &opts, &dir.path().join("x.lodl"), &no_water).unwrap_err().contains("header version 6"));
}

#[test]
fn reader_refuses_by_name() {
    let src = synth32();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.lodl");
    write_with(&src, &LodlOptions { water: None, ..Default::default() }, &path, &no_water).unwrap();
    let good = std::fs::read(&path).unwrap();
    let parse = |edit: &dyn Fn(&mut Vec<u8>)| {
        let mut d = good.clone();
        edit(&mut d);
        LodlFile::parse(d).err().unwrap_or_default()
    };
    assert!(parse(&|d| d[..4].copy_from_slice(b"LDTX")).contains("TEXTURE"));
    assert!(parse(&|d| d[4] = 9).contains("unsupported version 9"));
    assert!(parse(&|d| d.push(0)).contains("do not fit"));
    assert!(parse(&|d| d[0x44] |= 0x80).is_empty(), "stroke bit below version 3 is ignored, not refused");
    assert!(parse(&|d| d[0x45] = 0x10).contains("unknown section bit"));
    assert!(parse(&|d| d[0x45] = 0x04).contains("needs version 4"));
    assert!(LodlFile::open(Path::new("no/such/file.lodl")).is_err());
}

#[test]
fn the_real_water_pass_writes_a_version_4_file_f4fs_accepts() {
    let src = Synth { sloped: sloped_everywhere(), ..synth32() };
    let (r, f) = write_and_read(&src, &LodlOptions::default(), &crate::water::build);
    assert_eq!((r.version, f.version), (4, 4), "{:?}", r.notes);
    assert!(f.body_count > 0);
    f4fs_water_offsets(&f.bytes()[..header_bytes(4)]).unwrap();
    let ids = f.id_store.as_ref().unwrap();
    let samples = f.cells_x() * src.spc;
    for y in 0..f.cells_y() * src.spc {
        for x in 0..samples {
            assert!(f.plane_sample(ids, x, y, 0) <= f.body_count);
        }
    }
    check_terrain(&src, &f);
}

#[test]
fn a_plugin_table_makes_version_5_with_local_form_ids() {
    let plugins = vec!["Fallout4.esm".to_string(), "SeventySix.esm".to_string()];
    let src = Synth { sloped: sloped_everywhere(), plugins: plugins.clone(), ..synth32() };
    let (r, f) = write_and_read(&src, &LodlOptions::default(), &crate::water::build);
    assert_eq!((r.version, f.version), (5, 5), "{:?}", r.notes);
    assert_eq!(f.plugins, plugins);
    assert_eq!(f.bytes().len() as u64, u64::from_le_bytes(f.bytes()[0x90..0x98].try_into().unwrap()));
    f4fs_water_offsets(&f.bytes()[..header_bytes(5)]).unwrap();

    let bad = Synth { plugins: vec!["Only.esm".into()], ..synth32() };
    let mut forms = bad.quad_forms(0, 0, 0);
    forms[0] |= 0x0500_0000;
    let dir = tempfile::tempdir().unwrap();
    let wide = WideForm(bad, forms[0]);
    let err = write_with(&wide, &LodlOptions::default(), &dir.path().join("w.lodl"), &crate::water::build).unwrap_err();
    assert!(err.contains("past the 1-entry plugin table"), "{err}");
}

/// A source whose first LTEX slot names a plugin the table does not hold.
struct WideForm(Synth, u32);
impl LodlSource for WideForm {
    fn edid(&self) -> &str { self.0.edid() }
    fn bounds(&self) -> (i32, i32, i32, i32) { self.0.bounds() }
    fn spc(&self) -> i32 { self.0.spc() }
    fn default_land(&self) -> f32 { self.0.default_land() }
    fn default_water(&self) -> (u32, f32) { self.0.default_water() }
    fn plugins(&self) -> Vec<String> { self.0.plugins() }
    fn range(&self, cx: i32, cy: i32) -> Option<(f32, f32)> { self.0.range(cx, cy) }
    fn quad_forms(&self, cx: i32, cy: i32, q: i32) -> [u32; 6] {
        let mut f = self.0.quad_forms(cx, cy, q);
        f[0] = self.1;
        f
    }
    fn planes(&self, cx: i32, cy: i32, slots: &[u32; 24], quantum: f32) -> Option<CellPlanes> { self.0.planes(cx, cy, slots, quantum) }
    fn water(&self, cx: i32, cy: i32) -> Option<(f32, u32)> { self.0.water(cx, cy) }
}
