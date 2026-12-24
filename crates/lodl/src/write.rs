//! Port of WWE's `lodtWriteSource` and its version-2 fallback `lodtWriteSourceOrV2Bare`.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;

use crate::format::*;
use crate::source::{CellPlanes, LodlSource};
use crate::water::{self, SlopedWater, WaterInput, WaterOptions, WaterOut};

/// WWE's `LodtOptions` minus the front-end parts (progress, report path, env switches).
#[derive(Clone, Debug)]
pub struct LodlOptions {
    /// World units per stored height step. 8 is VHGT's quantum and lossless for FO4.
    pub height_quantum: f32,
    /// Block edge in samples. At level 0 a block is one cell when this equals the source rate.
    pub block_edge: i32,
    pub level_count: i32,
    /// Coarse always-resident overview, samples a cell edge. 0 = none.
    pub overview_samples: i32,
    /// Baked AO, samples a cell edge. 0 = none.
    pub ao_samples: i32,
    /// Version to write, 1..=4. Water raises it to 3, or to 4 with the sky plane.
    pub header_version: u32,
    /// Water-bodies module. None = off: no water sections, and the file is the version asked for.
    pub water: Option<WaterOptions>,
}

impl Default for LodlOptions {
    fn default() -> Self {
        Self {
            height_quantum: 8.0,
            block_edge: 32,
            level_count: 4,
            overview_samples: 8,
            ao_samples: 8,
            header_version: 2,
            water: Some(WaterOptions::default()),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct WriteReport {
    pub path: PathBuf,
    pub version: u32,
    pub cells_x: i32,
    pub cells_y: i32,
    pub land_cells: usize,
    pub water_cells: usize,
    pub filled_cells: usize,
    pub watr_types: usize,
    pub min_height: f32,
    pub max_height: f32,
    /// The census lines: water summary, placed-water note, sloped-water note, fallback reason.
    pub notes: Vec<String>,
}

pub type WaterBuild = dyn Fn(&WaterInput<'_>, u64) -> Result<WaterOut, String>;

const WATER_TAG: &str = "water bodies: ";

/// Writes `out_path`. If the water pass refuses and `WaterOptions::fallback_v2` is set, writes the file again
/// without water and records why in the notes.
pub fn write(source: &dyn LodlSource, options: &LodlOptions, out_path: &Path) -> Result<WriteReport, String> {
    write_with(source, options, out_path, &water::build)
}

pub(crate) fn write_with(
    source: &dyn LodlSource,
    options: &LodlOptions,
    out_path: &Path,
    build: &WaterBuild,
) -> Result<WriteReport, String> {
    let err = match write_source(source, options, out_path, build) {
        Ok(r) => return Ok(r),
        Err(e) => e,
    };
    let fallback = options.water.as_ref().is_some_and(|w| w.fallback_v2);
    let Some(reason) = err.strip_prefix(WATER_TAG).filter(|_| fallback) else {
        return Err(err);
    };
    let mut o2 = options.clone();
    o2.water = None;
    let mut r = write_source(source, &o2, out_path, build)?;
    r.notes.push(format!("water: bodies not written ({reason}); the file is version {}", r.version));
    Ok(r)
}

/// FIFO cache of decoded cells (`cellCache`/`cacheOrder`). The mutex is for the water pass, which reads height
/// rows through it.
struct Cells<'a> {
    src: &'a dyn LodlSource,
    min_x: i32,
    min_y: i32,
    quads_x: usize,
    quantum: f32,
    cap: usize,
    cache: Mutex<(HashMap<(i32, i32), Arc<CellPlanes>>, VecDeque<(i32, i32)>)>,
}

impl Cells<'_> {
    fn planes(&self, cx: i32, cy: i32, quad_slots: &[u16], ltex: &[u32]) -> Option<Arc<CellPlanes>> {
        if let Some(cp) = self.cache.lock().unwrap().0.get(&(cx, cy)) {
            return Some(cp.clone());
        }
        let mut slot_forms = [0u32; 24];
        for q in 0..4 {
            let o = quad_index(self.quads_x, cx - self.min_x, cy - self.min_y, q) * 6;
            for k in 0..6 {
                let idx = quad_slots[o + k];
                slot_forms[q as usize * 6 + k] =
                    if idx == 0xFFFF { 0 } else { ltex.get(idx as usize).copied().unwrap_or(0) };
            }
        }
        let cp = Arc::new(self.src.planes(cx, cy, &slot_forms, self.quantum)?);
        let mut guard = self.cache.lock().unwrap();
        let (map, order) = &mut *guard;
        if order.len() >= self.cap
            && let Some(old) = order.pop_front()
        {
            map.remove(&old);
        }
        if map.insert((cx, cy), cp.clone()).is_none() {
            order.push_back((cx, cy));
        }
        Some(cp)
    }
}

fn quad_index(quads_x: usize, lcx: i32, lcy: i32, q: i32) -> usize {
    (lcy * 2 + (q >> 1)) as usize * quads_x + (lcx * 2 + (q & 1)) as usize
}

fn intern(forms: &mut Vec<u32>, index: &mut HashMap<u32, usize>, form: u32) -> usize {
    *index.entry(form).or_insert_with(|| {
        forms.push(form);
        forms.len() - 1
    })
}

struct Out {
    w: BufWriter<File>,
    pos: u64,
}

impl Out {
    fn put(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.w.write_all(b)?;
        self.pos += b.len() as u64;
        Ok(())
    }
    fn put_at(&mut self, at: u64, b: &[u8]) -> std::io::Result<()> {
        self.w.seek(SeekFrom::Start(at))?;
        self.w.write_all(b)?;
        self.w.seek(SeekFrom::Start(self.pos))?;
        Ok(())
    }
}

fn flush_batch(batch: &mut Vec<Vec<u8>>, dir: &mut Buf, out: &mut Out) -> std::io::Result<()> {
    let zs: Vec<Vec<u8>> = batch.par_iter().map(|raw| zlib(raw)).collect();
    for (z, raw) in zs.iter().zip(batch.iter()) {
        dir.u64(out.pos);
        dir.u32(z.len() as u32);
        dir.u32(raw.len() as u32);
        out.put(z)?;
    }
    batch.clear();
    Ok(())
}

fn write_source(
    src: &dyn LodlSource,
    opts: &LodlOptions,
    path: &Path,
    build: &WaterBuild,
) -> Result<WriteReport, String> {
    let edid = src.edid();
    if edid.is_empty() {
        return Err("worldspace has no editor ID to name the file with".into());
    }
    let (min_x, min_y, max_x, max_y) = src.bounds();
    if min_x > max_x || min_y > max_y {
        return Err("worldspace has no indexed cells".into());
    }
    let cells_x = max_x - min_x + 1;
    let cells_y = max_y - min_y + 1;
    let n_cells = cells_x as usize * cells_y as usize;
    let spc = src.spc();
    let quantum = if opts.height_quantum > 0.0 { opts.height_quantum } else { 8.0 };
    let default_word = height_word(f64::from(src.default_land()), f64::from(quantum));
    let (default_water_type, default_water_height) = src.default_water();

    let mut watr_forms = Vec::new();
    let mut watr_index = HashMap::new();
    let mut ltex_forms: Vec<u32> = Vec::new();
    let mut ltex_index = HashMap::new();
    let mut gcvr_forms = Vec::new();
    let mut gcvr_index = HashMap::new();
    let quads_x = cells_x as usize * 2;
    let quads_y = cells_y as usize * 2;
    let mut quad_slots = vec![0xFFFFu16; quads_x * quads_y * 6];
    let mut gcvr_slots: Vec<u16> = Vec::new();
    let mut colour_cells = 0;
    let mut cell_min_h = vec![0f32; n_cells];
    let mut cell_max_h = vec![0f32; n_cells];
    let mut cell_water_h = vec![0f32; n_cells];
    let mut cell_water_t = vec![WATER_TYPE_DEFAULT; n_cells];
    let mut cell_flags = vec![0u16; n_cells];
    let gw = cells_x * spc;
    let gh = cells_y * spc;

    // 1 GB budget, floored at 512 cells so a level-3 block's 64 cells always fit.
    let bytes_per_cell = i64::from(spc) * i64::from(spc) * 2 * 4 + 256;
    let cap = ((1i64 << 30) / bytes_per_cell).min(n_cells as i64).max(512) as usize;
    let cells = Cells {
        src,
        min_x,
        min_y,
        quads_x,
        quantum,
        cap,
        cache: Mutex::new((HashMap::new(), VecDeque::new())),
    };

    let ov = opts.overview_samples.max(0);
    let ao_s = opts.ao_samples.max(0);
    let mut world_min = 3.4e38f32;
    let mut world_max = -3.4e38f32;
    let mut land_cells = 0;
    let mut water_cells = 0;
    let mut filled_cells = 0;
    for cy in min_y..=max_y {
        for cx in min_x..=max_x {
            let s = (cy - min_y) as usize * cells_x as usize + (cx - min_x) as usize;
            let (mut lo, mut hi);
            if let Some((l, h)) = src.range(cx, cy) {
                (lo, hi) = (l, h);
                land_cells += 1;
                cell_flags[s] |= CELL_HAS_LAND;
            } else {
                // Widen the default land height by the row and column a terrain neighbour shares, or a renderer
                // culling on the range would cull the inherited row.
                (lo, hi) = (src.default_land(), src.default_land());
                if let Some((l, h)) = src.fill_range(cx, cy) {
                    (lo, hi) = (l, h);
                    filled_cells += 1;
                }
                if let Some((elo, ehi)) = src.edge_range(cx, cy) {
                    lo = lo.min(elo);
                    hi = hi.max(ehi);
                }
            }
            if cell_flags[s] & CELL_HAS_LAND != 0 {
                if src.has_colour(cx, cy) {
                    colour_cells += 1;
                }
                for q in 0..4 {
                    let qi = quad_index(quads_x, cx - min_x, cy - min_y, q);
                    for (k, &f) in src.quad_forms(cx, cy, q).iter().enumerate() {
                        quad_slots[qi * 6 + k] =
                            if f == 0 { 0xFFFF } else { intern(&mut ltex_forms, &mut ltex_index, f) as u16 };
                    }
                    let gf = src.quad_gcvr(cx, cy, q);
                    if !gf.is_empty() && gcvr_slots.is_empty() {
                        gcvr_slots = vec![0xFFFF; quads_x * quads_y * 8];
                    }
                    for (k, &f) in gf.iter().take(8).enumerate() {
                        if f != 0 {
                            gcvr_slots[qi * 8 + k] = intern(&mut gcvr_forms, &mut gcvr_index, f) as u16;
                        }
                    }
                }
            }
            cell_min_h[s] = lo;
            cell_max_h[s] = hi;
            world_min = world_min.min(lo);
            world_max = world_max.max(hi);
            // Decode while the source's memo still holds this cell, and only when the cache holds the whole world.
            if cell_flags[s] & CELL_HAS_LAND != 0 && cap >= n_cells {
                cells.planes(cx, cy, &quad_slots, &ltex_forms);
            }
            if let Some((wh, wt)) = src.water(cx, cy) {
                water_cells += 1;
                cell_flags[s] |= CELL_HAS_WATER;
                cell_water_h[s] = wh;
                // The worldspace default is never interned, so 0xFFFF stays distinguishable from "explicitly this".
                if wt != 0 && wt != default_water_type {
                    cell_water_t[s] = intern(&mut watr_forms, &mut watr_index, wt) as u16;
                }
            }
        }
    }
    if land_cells == 0 {
        return Err("worldspace has no LAND records".into());
    }

    let sample_at = |plane: usize, gx: i32, gy: i32| -> u16 {
        let gx = gx.clamp(0, gw - 1);
        let gy = gy.clamp(0, gh - 1);
        let Some(cp) = cells.planes(min_x + gx / spc, min_y + gy / spc, &quad_slots, &ltex_forms) else {
            return match plane {
                0 => default_word,
                2 => 0xFFFF,
                _ => 0,
            };
        };
        let k = (gy % spc) as usize * spc as usize + (gx % spc) as usize;
        match plane {
            0 => cp.h[k],
            1 => cp.a[k],
            2 => cp.c.get(k).copied().unwrap_or(0xFFFF),
            _ => cp.g.get(k).copied().unwrap_or(0),
        }
    };

    let build_coarse = |k: i32| -> Vec<u16> {
        let row_len = cells_x as usize * k as usize;
        let mut g = vec![32767u16; row_len * cells_y as usize * k as usize];
        let step = (spc / k).max(1);
        for lcy in 0..cells_y {
            for lcx in 0..cells_x {
                if cell_flags[lcy as usize * cells_x as usize + lcx as usize] & CELL_HAS_LAND == 0 {
                    continue;
                }
                for j in 0..k {
                    for i in 0..k {
                        let row = (lcy * k + j) as usize;
                        let col = (lcx * k + i) as usize;
                        g[row * row_len + col] = sample_at(0, lcx * spc + i * step, lcy * spc + j * step);
                    }
                }
            }
        }
        g
    };
    let overview = if ov > 0 { build_coarse(ov) } else { Vec::new() };
    let ao_grid = if ao_s > 0 && ao_s != ov { build_coarse(ao_s) } else { Vec::new() };
    let ao_grid = if ao_s > 0 && ao_s == ov { &overview } else { &ao_grid };

    let want_water = opts.water.as_ref();
    let mut version = opts.header_version;
    if let Some(w) = want_water {
        version = version.max(3);
        if w.sky_vis {
            version = version.max(4);
        }
    }
    if !(VERSION_MIN..=VERSION_MAX).contains(&version) {
        return Err(format!("header version {version} is not one this writer knows ({VERSION_MIN}..{VERSION_MAX})"));
    }
    let plugins = src.plugins();
    if !plugins.is_empty() {
        version = 5;
    } else if version >= 5 {
        return Err("version 5 stores local form ids and needs the source's plugin table; it has none".into());
    }
    if plugins.len() > 255 || plugins.iter().any(|p| p.is_empty() || p.len() > usize::from(u16::MAX)) {
        return Err("the plugin table holds 1..255 non-empty names".into());
    }

    // Sloped water's forms must be in the type table, which is written before any block. Only meshes that cover a
    // texel are interned, and only when bodies are written.
    let sloped = src.sloped_water();
    let mut mesh_tq = vec![WATER_TYPE_DEFAULT; sloped.len()];
    let mut notes = Vec::new();
    if version >= 3 && want_water.is_some() && !sloped.is_empty() {
        let mut covering = 0;
        for (m, mesh) in sloped.iter().enumerate() {
            if !mesh_covers_grid(mesh, min_x, min_y, cells_x, cells_y, spc) {
                continue;
            }
            covering += 1;
            if mesh.form != 0 && mesh.form != default_water_type {
                mesh_tq[m] = intern(&mut watr_forms, &mut watr_index, mesh.form) as u16;
            }
        }
        notes.push(format!("sloped water: {} mesh(es), {covering} over the grid", sloped.len()));
    }

    let mut h = Buf::default();
    h.0.extend_from_slice(&MAGIC);
    h.u32(version);
    h.i32(min_x);
    h.i32(min_y);
    h.i32(max_x);
    h.i32(max_y);
    h.u32(spc as u32);
    h.u32(opts.block_edge as u32);
    h.u32(opts.level_count as u32);
    h.f32(world_min);
    h.f32(world_max);
    h.f32(quantum);
    h.u32(ltex_forms.len() as u32);
    h.u32(watr_forms.len() as u32);
    h.u32(gcvr_forms.len() as u32);
    h.u32(ao_s as u32);
    h.u32(ov as u32);
    let base_sect = (if colour_cells > 0 { SECT_COLOUR } else { 0 })
        | (if gcvr_forms.is_empty() { 0 } else { SECT_GROUNDCOVER })
        | (if opts.ao_samples > 0 { SECT_AO } else { 0 });
    let off_sect_at = h.len();
    h.u32(base_sect | if water_cells > 0 { SECT_WATER } else { 0 });
    let mut slot = || {
        let at = h.len();
        h.u64(0);
        at
    };
    let [off_ltex, off_watr, off_gcvr, off_quad, off_cell, off_over, off_ao, off_dir, off_data, off_size] =
        std::array::from_fn(|_| slot());
    if version >= 2 {
        h.f32(default_water_height);
        h.u32(default_water_type);
    }
    // Version 3's fields stay zero until their sections exist after the block data.
    if version >= 3 {
        h.u64(0); // 0xA0 body table
        h.u32(0); // body count
        h.u32(BODY_RECORD_BYTES as u32);
        h.u64(0); // 0xB0 name blob
        h.u32(0); // name bytes
        h.u32(0); // 0xBC body-ID rate
        h.u64(0); // 0xC0 body-ID plane
        h.u32(0); // 0xC8 flow rate
        h.u32(0); // flow encoding
        h.u64(0); // 0xD0 flow plane
        h.u32(0); // 0xD8 shore rate
        h.u32(SHORE_QUANTUM as u32);
        h.u64(0); // 0xE0 shore plane
        h.u64(0); // 0xE8 stroke store
        h.u32(0); // stroke bytes
        h.u32(0); // 0xF4 the dye plane's, written by the marking tool
        h.u64(0); // 0xF8 surface plane
    }
    if version >= 4 {
        h.u64(0); // 0x100 sky plane
        h.u32(0); // sky rate
        h.u32(0); // reserved
    }
    if version >= 5 {
        h.u64(0); // 0x110 plugin table, appended last
        h.u32(plugins.len() as u32);
        h.u32(0);
        let named = |form: u32| form == 0 || ((form >> 24) as usize) < plugins.len();
        if let Some(bad) = ltex_forms.iter().chain(&watr_forms).chain(&gcvr_forms).chain([&default_water_type]).find(|&&f| !named(f)) {
            return Err(format!("form {bad:08X} names plugin {} past the {}-entry plugin table", bad >> 24, plugins.len()));
        }
    }
    if h.len() != header_bytes(version) {
        return Err(format!(
            "header assembled to {} bytes, not the {} version {version} declares",
            h.len(),
            header_bytes(version)
        ));
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    }
    let file = File::create(path).map_err(|e| format!("could not open {}: {e}", path.display()))?;
    let mut out = Out { w: BufWriter::with_capacity(1 << 20, file), pos: 0 };
    let short = |e: std::io::Error| format!("short write to {}: {e}", path.display());
    out.put(&h.0).map_err(short)?;

    let table = |out: &mut Out, h: &mut Buf, off: usize, t: Buf| -> Result<u64, String> {
        h.patch64(off, out.pos);
        let start = out.pos;
        out.put(&t.0).map_err(short)?;
        Ok(start)
    };
    let u32s = |v: &[u32]| {
        let mut t = Buf::default();
        v.iter().for_each(|&f| t.u32(f));
        t
    };
    let u16s = |v: &[u16]| {
        let mut t = Buf::default();
        v.iter().for_each(|&f| t.u16(f));
        t
    };
    table(&mut out, &mut h, off_ltex, u32s(&ltex_forms))?;
    table(&mut out, &mut h, off_watr, u32s(&watr_forms))?;
    let mut g = u32s(&gcvr_forms);
    g.0.extend_from_slice(&u16s(&gcvr_slots).0);
    table(&mut out, &mut h, off_gcvr, g)?;
    table(&mut out, &mut h, off_quad, u16s(&quad_slots))?;
    let cell_table = |flags: &[u16], wh: &[f32], wt: &[u16]| {
        let mut t = Buf::default();
        for s in 0..n_cells {
            t.f32(cell_min_h[s]);
            t.f32(cell_max_h[s]);
            t.f32(wh[s]);
            t.u16(wt[s]);
            t.u16(flags[s]);
        }
        t
    };
    let cell_table_at = table(&mut out, &mut h, off_cell, cell_table(&cell_flags, &cell_water_h, &cell_water_t))?;
    table(&mut out, &mut h, off_over, u16s(&overview))?;
    let mut ao = Buf::default();
    if ao_s > 0 {
        ao.0 = compute_ao(ao_grid, (cells_x * ao_s) as usize, (cells_y * ao_s) as usize, ao_s, quantum);
    }
    table(&mut out, &mut h, off_ao, ao)?;

    let be = opts.block_edge.max(1);
    let levels = opts.level_count.max(1);
    let blocks_x = |l: i32| (cells_x + (1 << l) - 1) >> l;
    let blocks_y = |l: i32| (cells_y + (1 << l) - 1) >> l;
    let n_blocks: usize = (0..levels).map(|l| (blocks_x(l) * blocks_y(l)) as usize).sum();
    h.patch64(off_dir, out.pos);
    let dir_start = out.pos;
    out.put(&vec![0u8; n_blocks * 16]).map_err(short)?;
    h.patch64(off_data, out.pos);

    let mut planes = vec![0usize, 1];
    if colour_cells > 0 {
        planes.push(2);
    }
    if !gcvr_forms.is_empty() {
        planes.push(3);
    }
    let mut dir = Buf::default();
    let mut batch: Vec<Vec<u8>> = Vec::with_capacity(256);
    let coarsest = levels - 1;
    for l in (0..levels).rev() {
        let at_l = |plane: usize, x: i32, y: i32| sample_at(plane, x << l, y << l);
        for j in 0..blocks_y(l) {
            for i in 0..blocks_x(l) {
                let (ox, oy) = (i * be, j * be);
                let mut blk = Buf::default();
                for &plane in &planes {
                    if l == coarsest {
                        for y in 0..be {
                            for x in 0..be {
                                blk.u16(at_l(plane, ox + x, oy + y));
                            }
                        }
                    } else {
                        // Only the samples the coarser parent lacks: right, below, below-right.
                        for y in (0..be).step_by(2) {
                            for x in (0..be).step_by(2) {
                                blk.u16(at_l(plane, ox + x + 1, oy + y));
                                blk.u16(at_l(plane, ox + x, oy + y + 1));
                                blk.u16(at_l(plane, ox + x + 1, oy + y + 1));
                            }
                        }
                    }
                }
                batch.push(blk.0);
                if batch.len() >= 256 {
                    flush_batch(&mut batch, &mut dir, &mut out).map_err(short)?;
                }
            }
        }
        flush_batch(&mut batch, &mut dir, &mut out).map_err(short)?;
    }

    if let Some(wopt) = want_water.filter(|_| version >= 3) {
        let mut options = wopt.clone();
        options.sky_vis = wopt.sky_vis && version >= 4;
        let static_tops = if options.sky_vis && wopt.sky_statics { src.static_tops() } else { None };
        let height_row = |gy: i32, row: &mut [u16]| {
            let cy = min_y + gy / spc;
            let ly = (gy % spc) as usize;
            for (lcx, dst) in row.chunks_exact_mut(spc as usize).take(cells_x as usize).enumerate() {
                match cells.planes(min_x + lcx as i32, cy, &quad_slots, &ltex_forms) {
                    Some(cp) if !cp.h.is_empty() => {
                        dst.copy_from_slice(&cp.h[ly * spc as usize..(ly + 1) * spc as usize])
                    }
                    _ => dst.fill(default_word),
                }
            }
        };
        let velocity = |form: u32| src.velocity(form);
        let input = WaterInput {
            cells_x,
            cells_y,
            spc,
            min_x,
            min_y,
            quantum,
            cell_flags: &cell_flags,
            cell_water_h: &cell_water_h,
            cell_water_t: &cell_water_t,
            watr_forms: &watr_forms,
            default_water_type,
            default_water_height,
            height_row: &height_row,
            velocity: &velocity,
            source_flow: src.source_flow(),
            options,
            sloped_water: sloped,
            static_tops,
        };
        let wo = match build(&input, out.pos) {
            Ok(wo) => wo,
            Err(e) => {
                drop(out);
                let _ = std::fs::remove_file(path);
                return Err(format!("{WATER_TAG}{e}"));
            }
        };

        // Version 3's bit 0 means "water over ground". A cell only a sloped mesh wets takes the mesh's height and type;
        // a cell whose water is below its ground everywhere loses the bit (height and type stay).
        let mut sloped_cells = 0;
        for s in 0..n_cells.min(wo.cell_sloped.len()) {
            let m = wo.cell_sloped[s];
            if m < 0 || cell_flags[s] & CELL_HAS_WATER != 0 {
                continue;
            }
            cell_flags[s] |= CELL_HAS_WATER;
            cell_water_h[s] = wo.mesh_ref_h[m as usize];
            cell_water_t[s] = mesh_tq[m as usize];
            sloped_cells += 1;
        }
        let (mut wet_kept, mut wet_cleared) = (0, 0);
        for s in 0..n_cells {
            if cell_flags[s] & CELL_HAS_WATER == 0 {
                continue;
            }
            if wo.wet_cell.get(s).is_some_and(|&w| w != 0) {
                wet_kept += 1;
            } else {
                cell_flags[s] &= !CELL_HAS_WATER;
                wet_cleared += 1;
            }
        }
        if wet_cleared > 0 || sloped_cells > 0 {
            let t = cell_table(&cell_flags, &cell_water_h, &cell_water_t);
            out.put_at(cell_table_at, &t.0).map_err(short)?;
        }
        let mut summary = wo.summary.clone();
        summary += &format!(
            "; has-water bit: {wet_kept} cell(s) with water over ground, {wet_cleared} cleared (dry under their water height)"
        );
        if sloped_cells > 0 {
            summary += &format!(", {sloped_cells} set by sloped water alone");
        }
        let mut sect = base_sect | if water_cells > 0 || sloped_cells > 0 { SECT_WATER } else { 0 };

        h.patch64(0xA0, out.pos);
        h.patch32(0xA8, wo.body_count as u32);
        out.put(&wo.body_table).map_err(short)?;
        // WWE never writes a name blob. The water pass packs its planes after one, so a non-empty blob goes
        // exactly there.
        if !wo.name_blob.is_empty() {
            h.patch64(0xB0, out.pos);
            h.patch32(0xB8, wo.name_blob.len() as u32);
            out.put(&wo.name_blob).map_err(short)?;
        }
        h.patch64(0xE8, out.pos);
        h.patch32(0xF0, wo.stroke_store.len() as u32);
        out.put(&wo.stroke_store).map_err(short)?;
        sect |= SECT_STROKE;
        h.patch32(0xBC, wo.body_samples);
        h.patch64(0xC0, out.pos);
        out.put(&wo.id_plane).map_err(short)?;
        sect |= SECT_BODIES;
        h.patch32(0xC8, wo.flow_samples);
        h.patch32(0xCC, wo.flow_encoding);
        h.patch64(0xD0, out.pos);
        out.put(&wo.flow_plane).map_err(short)?;
        sect |= SECT_FLOW;
        if !wo.shore_plane.is_empty() {
            h.patch32(0xD8, wo.shore_samples);
            h.patch64(0xE0, out.pos);
            out.put(&wo.shore_plane).map_err(short)?;
            sect |= SECT_SHORE;
        }
        h.patch64(0xF8, out.pos);
        out.put(&wo.surface_plane).map_err(short)?;
        sect |= SECT_SURFACE;
        if !wo.sky_plane.is_empty() {
            h.patch32(0x108, wo.sky_samples);
            h.patch64(0x100, out.pos);
            out.put(&wo.sky_plane).map_err(short)?;
            sect |= SECT_SKY;
        }
        h.patch32(off_sect_at, sect);
        notes.insert(0, summary);
    }

    if version >= 5 {
        let mut table = Buf::default();
        for p in &plugins {
            table.u16(p.len() as u16);
            table.0.extend_from_slice(p.as_bytes());
        }
        h.patch64(0x110, out.pos);
        out.put(&table.0).map_err(short)?;
    }
    h.patch64(off_size, out.pos);
    out.put_at(dir_start, &dir.0).map_err(short)?;
    out.put_at(0, &h.0).map_err(short)?;
    out.w.flush().map_err(short)?;

    let placed = src.placed_water_note();
    if !placed.is_empty() {
        notes.push(placed);
    }
    Ok(WriteReport {
        path: path.to_path_buf(),
        version,
        cells_x,
        cells_y,
        land_cells,
        water_cells,
        filled_cells,
        watr_types: watr_forms.len(),
        min_height: world_min,
        max_height: world_max,
        notes,
    })
}

/// Whether a sloped mesh's XY covers a level-0 sample point, as `lodtRasteriseSurface` tests it. A point on a
/// triangle's edge counts; a triangle with no XY area covers nothing.
fn mesh_covers_grid(mesh: &SlopedWater, min_x: i32, min_y: i32, cells_x: i32, cells_y: i32, spc: i32) -> bool {
    let gw = i64::from(cells_x) * i64::from(spc);
    let gh = i64::from(cells_y) * i64::from(spc);
    if gw <= 0 || gh <= 0 || spc <= 0 {
        return false;
    }
    let (ox, oy) = (f64::from(min_x) * 4096.0, f64::from(min_y) * 4096.0);
    let step = 4096.0 / f64::from(spc);
    for t in mesh.tris.chunks_exact(9) {
        let t: Vec<f64> = t.iter().map(|&v| f64::from(v)).collect();
        let (ax, ay, bx, by, cx, cy) = (t[0], t[1], t[3], t[4], t[6], t[7]);
        let area = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
        if area.abs() < 1e-6 {
            continue;
        }
        let eps = 1e-7;
        let gx0 = (((ax.min(bx).min(cx) - ox) / step - 1e-6).ceil() as i64).max(0);
        let gx1 = (((ax.max(bx).max(cx) - ox) / step + 1e-6).floor() as i64).min(gw - 1);
        let gy0 = (((ay.min(by).min(cy) - oy) / step - 1e-6).ceil() as i64).max(0);
        let gy1 = (((ay.max(by).max(cy) - oy) / step + 1e-6).floor() as i64).min(gh - 1);
        for gy in gy0..=gy1 {
            let py = oy + gy as f64 * step;
            for gx in gx0..=gx1 {
                let px = ox + gx as f64 * step;
                let wa = ((bx - px) * (cy - py) - (by - py) * (cx - px)) / area;
                let wb = ((cx - px) * (ay - py) - (cy - py) * (ax - px)) / area;
                if wa >= -eps && wb >= -eps && 1.0 - wa - wb >= -eps {
                    return true;
                }
            }
        }
    }
    false
}

/// The AO plane from a coarse height grid (`lodtComputeAo`): eight directions, steps of 1,2,3,4,7,10 coarse samples,
/// steepest upward slope in each, occlusion summed with saturation. Row 0 south, 255 = open sky.
pub fn compute_ao(grid: &[u16], aw: usize, ah: usize, ao_s: i32, quantum: f32) -> Vec<u8> {
    const DIRS: [(i32, i32); 8] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)];
    let spacing = 4096.0 / f64::from(ao_s);
    let height = |x: i32, y: i32| {
        let x = x.clamp(0, aw as i32 - 1) as usize;
        let y = y.clamp(0, ah as i32 - 1) as usize;
        (f64::from(grid[y * aw + x]) - 32767.0) * f64::from(quantum)
    };
    let mut out = vec![0u8; aw * ah];
    for y in 0..ah as i32 {
        for x in 0..aw as i32 {
            let h0 = height(x, y);
            let mut occl = 0.0;
            for (dx, dy) in DIRS {
                let mut max_slope = 0.0f64;
                let step_length = spacing * if dx != 0 && dy != 0 { std::f64::consts::SQRT_2 } else { 1.0 };
                let mut step = 1;
                while step <= 12 {
                    let dh = height(x + dx * step, y + dy * step) - h0;
                    if dh > 0.0 {
                        max_slope = max_slope.max(dh / (f64::from(step) * step_length));
                    }
                    step += if step < 4 { 1 } else { 3 };
                }
                occl += max_slope / (1.0 + max_slope);
            }
            let vis = (1.0 - occl / 8.0 * 1.6).clamp(0.0, 1.0);
            out[y as usize * aw + x as usize] = (vis * 255.0 + 0.5) as u8;
        }
    }
    out
}
