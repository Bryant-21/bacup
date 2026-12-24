//! An independent reader (`LodtFile`) used as the writer's gate. It applies WWE's refusals at open, then reads
//! samples through the progressive pyramid, the cell and quadrant tables, AO, the overview and the water plane stores.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use crate::format::*;

fn rd<const N: usize>(b: &[u8], at: u64) -> [u8; N] {
    let at = at as usize;
    b.get(at..at + N).map_or([0; N], |s| s.try_into().unwrap())
}
fn rd16(b: &[u8], at: u64) -> u16 {
    u16::from_le_bytes(rd(b, at))
}
fn rd32(b: &[u8], at: u64) -> u32 {
    u32::from_le_bytes(rd(b, at))
}
fn rd64(b: &[u8], at: u64) -> u64 {
    u64::from_le_bytes(rd(b, at))
}
fn rdf(b: &[u8], at: u64) -> f32 {
    f32::from_le_bytes(rd(b, at))
}

fn inflate(z: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut raw = Vec::with_capacity(size);
    flate2::read::ZlibDecoder::new(z).read_to_end(&mut raw).ok()?;
    (raw.len() == size).then_some(raw)
}

/// A tiled plane's head and directory (`PlaneStore`).
#[derive(Clone, Debug, Default)]
pub struct PlaneStore {
    pub tiles_x: i32,
    pub tiles_y: i32,
    pub tile_edge: i32,
    pub bytes_per_sample: i32,
    pub dir_offset: u64,
    pub data_offset: u64,
    pub dir: Vec<u8>,
}

impl PlaneStore {
    /// Tile (tx, ty)'s one sample when it is stored uniform.
    pub fn uniform(&self, tx: i32, ty: i32) -> Option<u32> {
        let e = (ty as u64 * self.tiles_x as u64 + tx as u64) * 16;
        (rd32(&self.dir, e + 8) == 0).then(|| rd32(&self.dir, e + 12))
    }
}

/// Port of WWE's `LodtFile`.
// shortcut: the whole file is read into memory and every inflated block is kept; fine for tests and gates, switch
// to seek-reads and a bounded block cache before pointing it at a GB-sized worldspace.
pub struct LodlFile {
    data: Vec<u8>,
    pub version: u32,
    pub min_x: i32,
    pub min_y: i32,
    pub max_x: i32,
    pub max_y: i32,
    pub spc: i32,
    pub block_edge: i32,
    pub levels: i32,
    pub min_height: f32,
    pub max_height: f32,
    pub quantum: f32,
    pub ao_samples: i32,
    pub overview_samples: i32,
    pub sections: u32,
    pub default_water_height: f32,
    pub default_water_type: u32,
    pub ltex: Vec<u32>,
    pub watr: Vec<u32>,
    pub gcvr: Vec<u32>,
    /// Version 5: the plugin table every stored form id indexes with its top byte.
    pub plugins: Vec<String>,
    o_gcvr: u64,
    o_quad: u64,
    o_cell: u64,
    o_over: u64,
    pub o_ao: u64,
    o_dir: u64,
    pub block_count: usize,
    pub body_count: u32,
    pub body_samples: i32,
    pub flow_samples: i32,
    pub flow_encoding: u32,
    pub shore_samples: i32,
    pub shore_quantum: f32,
    pub stroke_count: u32,
    pub id_store: Option<PlaneStore>,
    pub flow_store: Option<PlaneStore>,
    pub shore_store: Option<PlaneStore>,
    pub dye_store: Option<PlaneStore>,
    pub surface_store: Option<PlaneStore>,
    pub sky_store: Option<PlaneStore>,
    blocks: RefCell<HashMap<usize, Vec<u8>>>,
}

impl LodlFile {
    pub fn open(path: &Path) -> Result<Self, String> {
        let data = std::fs::read(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        Self::parse(data)
    }

    pub fn parse(data: Vec<u8>) -> Result<Self, String> {
        if data.len() < HEADER_V1 {
            return Err("too short to be a .lodl landscape file".into());
        }
        if data[..4] == LODTEX_MAGIC {
            return Err("refused: a terrain TEXTURE file (.lodt, magic LDTX), not a .lodl landscape file".into());
        }
        if data[..4] != MAGIC {
            return Err("not a .lodl landscape file (bad magic)".into());
        }
        let b = &data[..];
        let size = data.len() as u64;
        let version = rd32(b, 4);
        let hdr_bytes = header_bytes(version);
        if hdr_bytes == 0 || !(VERSION_MIN..=VERSION_MAX).contains(&version) {
            return Err(format!("unsupported version {version} (this reader knows {VERSION_MIN}..{VERSION_MAX})"));
        }
        let data_at = rd64(b, 0x88);
        let total = rd64(b, 0x90);
        let floor = if version == 3 { HEADER_V3_OLD } else { hdr_bytes } as u64;
        if data_at < floor || data_at > total || total != size {
            return Err("header offsets do not fit the file".into());
        }
        let (min_x, min_y, max_x, max_y) = (rd32(b, 8) as i32, rd32(b, 12) as i32, rd32(b, 16) as i32, rd32(b, 20) as i32);
        let (spc, block_edge, levels) = (rd32(b, 0x18) as i32, rd32(b, 0x1C) as i32, rd32(b, 0x20) as i32);
        let quantum = rdf(b, 0x2C);
        let sections = rd32(b, 0x44);
        let o_dir = rd64(b, 0x80);
        if min_x > max_x || min_y > max_y {
            return Err("empty cell bounds".into());
        }
        if spc <= 0 || block_edge <= 0 || levels <= 0 {
            return Err("degenerate rate/block/level count".into());
        }
        if !(quantum > 0.0) {
            return Err("height quantum must be positive".into());
        }
        if data_at < o_dir {
            return Err("block directory does not precede its data".into());
        }
        if sections & !SECT_KNOWN != 0 {
            return Err(format!(
                "unknown section bit(s) 0x{:x}; this reader knows 0x{SECT_KNOWN:x}",
                sections & !SECT_KNOWN
            ));
        }
        if sections & SECT_SKY != 0 && version < 4 {
            return Err(format!("section sky is declared in a version {version} file; it needs version 4"));
        }
        let table = |at: u64, n: u32| (0..u64::from(n)).map(|i| rd32(b, at + i * 4)).collect::<Vec<_>>();
        let mut f = LodlFile {
            version,
            min_x,
            min_y,
            max_x,
            max_y,
            spc,
            block_edge,
            levels,
            min_height: rdf(b, 0x24),
            max_height: rdf(b, 0x28),
            quantum,
            ao_samples: rd32(b, 0x3C) as i32,
            overview_samples: rd32(b, 0x40) as i32,
            sections,
            default_water_height: if version >= 2 { rdf(b, 0x98) } else { 0.0 },
            default_water_type: if version >= 2 { rd32(b, 0x9C) } else { 0 },
            ltex: table(rd64(b, 0x48), rd32(b, 0x30)),
            watr: table(rd64(b, 0x50), rd32(b, 0x34)),
            gcvr: table(rd64(b, 0x58), rd32(b, 0x38)),
            plugins: Vec::new(),
            o_gcvr: rd64(b, 0x58),
            o_quad: rd64(b, 0x60),
            o_cell: rd64(b, 0x68),
            o_over: rd64(b, 0x70),
            o_ao: rd64(b, 0x78),
            o_dir,
            block_count: ((data_at - o_dir) / 16) as usize,
            body_count: 0,
            body_samples: 0,
            flow_samples: 0,
            flow_encoding: 0,
            shore_samples: 0,
            shore_quantum: SHORE_QUANTUM,
            stroke_count: 0,
            id_store: None,
            flow_store: None,
            shore_store: None,
            dye_store: None,
            surface_store: None,
            sky_store: None,
            blocks: RefCell::default(),
            data: Vec::new(),
        };
        if version >= 3 && sections & SECT_BODIES != 0 {
            let o_body = rd64(b, 0xA0);
            let count = rd32(b, 0xA8);
            let stride = rd32(b, 0xAC);
            f.body_samples = rd32(b, 0xBC) as i32;
            let o_id = rd64(b, 0xC0);
            if o_body == 0 || count == 0 {
                return Err("section bodies is declared present but its offset or count is empty".into());
            }
            if f.body_samples == 0 || o_id == 0 {
                return Err("section bodies is declared present but the body-ID plane's rate or offset is empty".into());
            }
            if (stride as usize) < BODY_RECORD_BYTES {
                return Err(format!("the body table's records are {stride} bytes; this reader knows {BODY_RECORD_BYTES}"));
            }
            if o_body + u64::from(count) * u64::from(stride) > size {
                return Err("the body table runs past the end of the file".into());
            }
            // shortcut: only each record's id is checked, the other fields are not decoded; add them with a census.
            for i in 0..count {
                let id = rd16(b, o_body + u64::from(i) * u64::from(stride));
                if u32::from(id) != i + 1 {
                    return Err(format!("body table record {i} says it is body {id}; record i is body i + 1"));
                }
            }
            let s = f.plane_store(b, o_id, 2)?;
            for t in 0..s.tiles_y {
                for tx in 0..s.tiles_x {
                    if let Some(v) = s.uniform(tx, t).filter(|&v| v > count) {
                        return Err(format!("the body-ID plane names body {v} and the table holds {count}"));
                    }
                }
            }
            f.body_count = count;
            f.id_store = Some(s);
        }
        if version >= 3 && sections & SECT_FLOW != 0 {
            f.flow_samples = rd32(b, 0xC8) as i32;
            f.flow_encoding = rd32(b, 0xCC);
            let o = rd64(b, 0xD0);
            if f.flow_samples == 0 || o == 0 {
                return Err("section flow is declared present but its rate or offset is empty".into());
            }
            f.flow_store = Some(f.plane_store(b, o, 2)?);
        }
        if version >= 3 && sections & SECT_SHORE != 0 {
            f.shore_samples = rd32(b, 0xD8) as i32;
            f.shore_quantum = rd32(b, 0xDC) as f32;
            let o = rd64(b, 0xE0);
            if f.shore_samples == 0 || o == 0 {
                return Err("section shore is declared present but its rate or offset is empty".into());
            }
            if !(f.shore_quantum > 0.0) {
                return Err("the shore quantum must be positive".into());
            }
            f.shore_store = Some(f.plane_store(b, o, 1)?);
        }
        if version >= 3 && sections & SECT_STROKE != 0 {
            let o = rd64(b, 0xE8);
            let len = rd32(b, 0xF0);
            if o == 0 || len < 4 {
                return Err("section strokes is declared present but its offset or length is empty".into());
            }
            if o + u64::from(len) > size {
                return Err("short read of the stroke store".into());
            }
            f.stroke_count = rd32(b, o);
        }
        if version >= 3 && sections & SECT_DYE != 0 {
            let o = u64::from(rd32(b, 0xF4));
            if o == 0 {
                return Err("section dye is declared present but its offset is empty".into());
            }
            f.dye_store = Some(f.plane_store(b, o, 4)?);
        }
        if version >= 3 && sections & SECT_SURFACE != 0 {
            if data_at < HEADER_V3 as u64 {
                return Err("section surface is declared present but the header is too short for its offset".into());
            }
            let o = rd64(b, 0xF8);
            if o == 0 {
                return Err("section surface is declared present but its offset is empty".into());
            }
            if f.id_store.is_none() {
                return Err("section surface is declared present without a body-ID plane to measure it from".into());
            }
            let s = f.plane_store(b, o, 4)?;
            if s.tile_edge != f.body_samples {
                return Err(format!(
                    "the surface plane declares {} samples a cell where the body-ID plane has {}; they must match",
                    s.tile_edge, f.body_samples
                ));
            }
            f.surface_store = Some(s);
        }
        if version >= 4 && sections & SECT_SKY != 0 {
            let o = rd64(b, 0x100);
            if o == 0 || f.id_store.is_none() {
                return Err("section sky is declared present without its offset or a body-ID plane".into());
            }
            let s = f.plane_store(b, o, 1)?;
            if s.tile_edge != f.body_samples || rd32(b, 0x108) as i32 != f.body_samples {
                return Err(format!(
                    "the sky plane declares {} samples a cell where the body-ID plane has {}",
                    s.tile_edge, f.body_samples
                ));
            }
            f.sky_store = Some(s);
        }
        if version >= 5 {
            f.plugins = plugin_table(b, rd64(b, 0x110), rd32(b, 0x118))?;
            let named = |form: u32| form == 0 || ((form >> 24) as usize) < f.plugins.len();
            if let Some(bad) = f.ltex.iter().chain(&f.watr).chain(&f.gcvr).chain([&f.default_water_type]).find(|&&x| !named(x)) {
                return Err(format!("form {bad:08X} names a plugin past the {}-entry plugin table", f.plugins.len()));
            }
        }
        f.data = data;
        Ok(f)
    }

    fn plane_store(&self, b: &[u8], at: u64, bps: i32) -> Result<PlaneStore, String> {
        if at + 32 > b.len() as u64 {
            return Err("short read of a plane store header".into());
        }
        let s = PlaneStore {
            tiles_x: rd32(b, at) as i32,
            tiles_y: rd32(b, at + 4) as i32,
            tile_edge: rd32(b, at + 8) as i32,
            bytes_per_sample: rd32(b, at + 12) as i32,
            dir_offset: rd64(b, at + 16),
            data_offset: rd64(b, at + 24),
            dir: Vec::new(),
        };
        if s.tiles_x != self.cells_x() || s.tiles_y != self.cells_y() {
            return Err(format!(
                "a plane store tiles {}x{} where the worldspace is {}x{} cells",
                s.tiles_x,
                s.tiles_y,
                self.cells_x(),
                self.cells_y()
            ));
        }
        if s.tile_edge <= 0 || s.bytes_per_sample != bps {
            return Err(format!("a plane store declares {} bytes a sample where this plane is {bps}", s.bytes_per_sample));
        }
        let dir_bytes = s.tiles_x as u64 * s.tiles_y as u64 * 16;
        if s.dir_offset + dir_bytes > b.len() as u64 || s.data_offset < s.dir_offset + dir_bytes {
            return Err("a plane store's directory does not fit the file".into());
        }
        Ok(PlaneStore { dir: b[s.dir_offset as usize..(s.dir_offset + dir_bytes) as usize].to_vec(), ..s })
    }

    pub fn cells_x(&self) -> i32 {
        self.max_x - self.min_x + 1
    }
    pub fn cells_y(&self) -> i32 {
        self.max_y - self.min_y + 1
    }

    /// One sample of a water plane store; `absent` outside it.
    // shortcut: a mixed tile is inflated on every call; add a tile cache before sweeping whole planes.
    pub fn plane_sample(&self, s: &PlaneStore, x: i32, y: i32, absent: u32) -> u32 {
        let (tx, ty) = (x / s.tile_edge, y / s.tile_edge);
        if x < 0 || y < 0 || tx >= s.tiles_x || ty >= s.tiles_y {
            return absent;
        }
        let e = (ty as u64 * s.tiles_x as u64 + tx as u64) * 16;
        let (off, csz, usz) = (rd64(&s.dir, e), rd32(&s.dir, e + 8), rd32(&s.dir, e + 12));
        if csz == 0 {
            return usz;
        }
        let Some(raw) = self.data.get(off as usize..(off + u64::from(csz)) as usize).and_then(|z| inflate(z, usz as usize))
        else {
            return absent;
        };
        let bps = s.bytes_per_sample as usize;
        let k = ((y % s.tile_edge) as usize * s.tile_edge as usize + (x % s.tile_edge) as usize) * bps;
        raw.get(k..k + bps).map_or(absent, |v| v.iter().rev().fold(0, |a, &c| a << 8 | u32::from(c)))
    }

    /// (min, max, water height, water type, flags).
    pub fn cell(&self, cx: i32, cy: i32) -> Option<(f32, f32, f32, u16, u16)> {
        if cx < self.min_x || cx > self.max_x || cy < self.min_y || cy > self.max_y {
            return None;
        }
        let at = self.o_cell + ((cy - self.min_y) as u64 * self.cells_x() as u64 + (cx - self.min_x) as u64) * 16;
        let b = &self.data;
        Some((rdf(b, at), rdf(b, at + 4), rdf(b, at + 8), rd16(b, at + 12), rd16(b, at + 14)))
    }

    /// The five LTEX slots of a quadrant plus its base at [5].
    pub fn quadrant_slots(&self, cx: i32, cy: i32, quad: i32) -> [u16; 6] {
        self.slots(self.o_quad, cx, cy, quad)
    }

    /// The eight ground cover slots of a quadrant; all unused when the file has no GCVR table.
    pub fn gcvr_slots(&self, cx: i32, cy: i32, quad: i32) -> [u16; 8] {
        if self.gcvr.is_empty() {
            return [0xFFFF; 8];
        }
        self.slots(self.o_gcvr + self.gcvr.len() as u64 * 4, cx, cy, quad)
    }

    fn slots<const N: usize>(&self, base: u64, cx: i32, cy: i32, quad: i32) -> [u16; N] {
        let mut out = [0xFFFF; N];
        if cx < self.min_x || cx > self.max_x || cy < self.min_y || cy > self.max_y || !(0..4).contains(&quad) {
            return out;
        }
        let qx = ((cx - self.min_x) * 2 + (quad & 1)) as u64;
        let qy = ((cy - self.min_y) * 2 + (quad >> 1)) as u64;
        let at = base + (qy * self.cells_x() as u64 * 2 + qx) * N as u64 * 2;
        for (i, o) in out.iter_mut().enumerate() {
            *o = rd16(&self.data, at + i as u64 * 2);
        }
        out
    }

    /// Plane 0 is heights, 1 alphas, 2.. colour and ground cover as the flags place them.
    fn plane_word(&self, gx: i32, gy: i32, plane: usize) -> u16 {
        let coarsest = self.levels - 1;
        let mut l = 0;
        while l < coarsest && gx % (1 << (l + 1)) == 0 && gy % (1 << (l + 1)) == 0 {
            l += 1;
        }
        let (lx, ly) = (gx >> l, gy >> l);
        let be = self.block_edge;
        let across = |cells: i32, j: i32| (cells + (1 << j) - 1) >> j;
        let first: i32 = (l + 1..=coarsest).map(|j| across(self.cells_x(), j) * across(self.cells_y(), j)).sum();
        let idx = first + (ly / be) * across(self.cells_x(), l) + lx / be;
        if idx < 0 || idx as usize >= self.block_count {
            return 32767;
        }
        let idx = idx as usize;
        let mut blocks = self.blocks.borrow_mut();
        if !blocks.contains_key(&idx) {
            let e = self.o_dir + idx as u64 * 16;
            let (off, csz, usz) = (rd64(&self.data, e), rd32(&self.data, e + 8), rd32(&self.data, e + 12));
            let Some(raw) =
                self.data.get(off as usize..(off + u64::from(csz)) as usize).and_then(|z| inflate(z, usz as usize))
            else {
                return 32767;
            };
            blocks.insert(idx, raw);
        }
        let raw = &blocks[&idx];
        let (wx, wy) = (lx % be, ly % be);
        let (n, k) = if l == coarsest {
            (be * be, wy * be + wx)
        } else {
            let sub = if wx & 1 != 0 && wy & 1 == 0 {
                0
            } else if wx & 1 == 0 && wy & 1 != 0 {
                1
            } else {
                2
            };
            ((be / 2) * (be / 2) * 3, ((wy / 2) * (be / 2) + wx / 2) * 3 + sub)
        };
        rd16(raw, (plane as u64 * n as u64 + k as u64) * 2)
    }

    pub fn height_word(&self, gx: i32, gy: i32) -> u16 {
        self.plane_word(gx, gy, 0)
    }
    pub fn height(&self, gx: i32, gy: i32) -> f32 {
        (f32::from(self.height_word(gx, gy)) - 32767.0) * self.quantum
    }
    pub fn alpha_word(&self, gx: i32, gy: i32) -> u16 {
        self.plane_word(gx, gy, 1)
    }
    /// 0xFFFF when the file has no colour.
    pub fn colour_word(&self, gx: i32, gy: i32) -> u16 {
        if self.sections & SECT_COLOUR == 0 { 0xFFFF } else { self.plane_word(gx, gy, 2) }
    }
    /// 0 when the file has no ground cover; plane 3 with colour, plane 2 without.
    pub fn ground_cover(&self, gx: i32, gy: i32) -> u16 {
        if self.sections & SECT_GROUNDCOVER == 0 {
            return 0;
        }
        self.plane_word(gx, gy, if self.sections & SECT_COLOUR != 0 { 3 } else { 2 })
    }

    /// 255 (nothing occludes) when the file has no AO or the texel leaves it.
    pub fn ao_sample(&self, ax: i32, ay: i32) -> u8 {
        let aw = self.cells_x() * self.ao_samples;
        let ah = self.cells_y() * self.ao_samples;
        if self.sections & SECT_AO == 0 || self.ao_samples <= 0 || ax < 0 || ay < 0 || ax >= aw || ay >= ah {
            return 255;
        }
        self.data.get((self.o_ao + ay as u64 * aw as u64 + ax as u64) as usize).copied().unwrap_or(255)
    }

    /// 32767 (height zero) when there is no overview or the sample leaves it.
    pub fn overview_word(&self, ox: i32, oy: i32) -> u16 {
        let ow = self.cells_x() * self.overview_samples;
        let oh = self.cells_y() * self.overview_samples;
        if self.overview_samples <= 0 || self.o_over == 0 || ox < 0 || oy < 0 || ox >= ow || oy >= oh {
            return 32767;
        }
        let at = self.o_over + (oy as u64 * ow as u64 + ox as u64) * 2;
        if at + 2 > self.data.len() as u64 { 32767 } else { rd16(&self.data, at) }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data
    }
}

fn plugin_table(b: &[u8], at: u64, count: u32) -> Result<Vec<String>, String> {
    if at == 0 || count == 0 || count > 255 {
        return Err(format!("the plugin table is declared at {at:#x} with {count} entries; version 5 needs 1..255"));
    }
    let mut at = at as usize;
    (0..count)
        .map(|_| {
            let len = b.get(at..at + 2).map(|l| u16::from_le_bytes([l[0], l[1]]) as usize).ok_or("short read of the plugin table")?;
            let name = b.get(at + 2..at + 2 + len).ok_or("short read of the plugin table")?;
            at += 2 + len;
            String::from_utf8(name.to_vec()).map_err(|_| "a plugin name is not UTF-8".to_string())
        })
        .collect()
}
