//! The Fallout 76 adapter: a converted worldspace's `LodlSource` from the FO76 `.btd` (terrain), the converted
//! plugin (water, LTEX, placed water) and FO76's flowmaps.
//!
//! Frame: converted FO4 cell (x, y) is world cell (x, y), but a BTD cell sits half a cell off
//! (`terrain_native::fo4_frame`), so FO4 quadrant (qx, qy) is BTD cell (x+qx, y+qy) quadrant (1-qx, 1-qy), and every
//! per-sample plane is stitched from those four quadrants.

pub mod plugin;
pub mod water;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use terrain_native::btd::BtdFile;
use terrain_native::fo4_frame::{CELL_SAMPLES, HALF_CELL_SAMPLES, assemble_cell_grid, source_quadrant};

use crate::format::height_word;
use crate::source::{CellPlanes, LodlSource, SourceFlowFn};
use crate::water::SlopedWater;

pub struct Fo76Inputs<'a> {
    pub plugin: &'a str,
    pub btd: &'a str,
    pub flowmaps: &'a Path,
    pub data: &'a [PathBuf],
    pub worldspace: &'a str,
}

struct BtdCell {
    /// The .btd's normalised heights (0..65535 over the world's height range).
    h: Vec<u16>,
    /// Alpha words, fields in the order the quadrant's slots pair with (libfo76utils' reorder).
    a: Vec<u16>,
    /// LOD-2 colour, 32x32 A1R5G5B5.
    c: Vec<u16>,
    /// Per quadrant: five layer forms then the base, local ids (0 = unused).
    quads: [[u32; 6]; 4],
}

pub struct Fo76Source {
    world: plugin::World,
    btd: Mutex<BtdFile>,
    btd_bounds: (i32, i32, i32, i32),
    bounds: (i32, i32, i32, i32),
    h_min: f64,
    h_max: f64,
    /// BTD LTEX table index -> local form (0 = the plugin has no such LTEX).
    ltex: Vec<u32>,
    cache: Mutex<(HashMap<(i32, i32), Arc<BtdCell>>, VecDeque<(i32, i32)>)>,
    cache_cap: usize,
    sloped: Vec<SlopedWater>,
    placed_note: String,
    flow: Box<SourceFlowFn>,
    pub notes: Vec<String>,
}

/// The finest quantum the fixed 32767 bias allows (WWE's `lodtWriteBtd`).
pub fn btd_quantum(h_min: f32, h_max: f32) -> f32 {
    (h_min.abs().max(h_max.abs()) / 32767.0).max(1.0 / 4096.0)
}

/// FO4 cell (cx, cy) quadrant q (= qy*2 + qx) reads this BTD cell and quadrant index.
pub fn source_quad(cx: i32, cy: i32, q: usize) -> ((i32, i32), usize) {
    let ((dx, dy), (sqx, sqy)) = source_quadrant(q & 1, q >> 1);
    ((cx + dx, cy + dy), (sqy << 1) | sqx)
}

/// A1R5G5B5 -> the file's 5-5-5 (R at 11, G at 6, B at 0).
pub fn repack_colour(v: u16) -> u16 {
    let (r, g, b) = ((v >> 10) & 0x1F, (v >> 5) & 0x1F, v & 0x1F);
    (r << 11) | (g << 6) | b
}

fn colour_128(c32: &[u16]) -> Vec<u16> {
    (0..CELL_SAMPLES * CELL_SAMPLES).map(|k| repack_colour(c32[(k / CELL_SAMPLES >> 2) * 32 + (k % CELL_SAMPLES >> 2)])).collect()
}

/// The local form of a BTD LTEX: the converted plugin keeps FO76's object ids.
pub fn local_ltex(fo76_form: u32, own: u32, has: impl Fn(u32) -> bool) -> u32 {
    let oid = fo76_form & 0xFF_FFFF;
    if has(oid) { (own << 24) | oid } else { 0 }
}

impl Fo76Source {
    pub fn open(inp: &Fo76Inputs<'_>) -> Result<Self, String> {
        let world = plugin::read(inp.plugin, inp.worldspace)?;
        let btd = BtdFile::open(inp.btd).map_err(|e| format!("cannot open {}: {e}", inp.btd))?;
        let hd = btd.header().clone();
        if !(hd.world_height_max > hd.world_height_min) {
            return Err(".btd reports an empty height range".into());
        }
        let btd_bounds = (hd.cell_min_x, hd.cell_min_y, hd.cell_max_x, hd.cell_max_y);
        // An FO4 cell reads BTD cells x and x+1: one more column and row to the south-west still has data.
        let reach = (hd.cell_min_x - 1, hd.cell_min_y - 1, hd.cell_max_x, hd.cell_max_y);
        let wb = world.cell_bounds().ok_or("the worldspace has no cells")?;
        let bounds = (wb.0.max(reach.0), wb.1.max(reach.1), wb.2.min(reach.2), wb.3.min(reach.3));
        let mut notes = vec![format!(
            "btd: cells {}..{} x {}..{}, heights {}..{}; worldspace cells {}..{} x {}..{}; bounds {}..{} x {}..{}",
            btd_bounds.0, btd_bounds.2, btd_bounds.1, btd_bounds.3, hd.world_height_min, hd.world_height_max,
            wb.0, wb.2, wb.1, wb.3, bounds.0, bounds.2, bounds.1, bounds.3
        )];

        let ltex: Vec<u32> = (0..hd.ltex_count)
            .map(|i| local_ltex(btd.land_texture_form_id(i).unwrap_or(0), world.own, |o| world.ltex.contains(&o)))
            .collect();
        let missing = ltex.iter().filter(|&&f| f == 0).count();
        notes.push(format!("ltex: {} of {} BTD land textures found in the plugin, {missing} unused (slot 0)", ltex.len() - missing, ltex.len()));
        notes.push(if world.gcvr_records == 0 {
            "ground cover: not written (the converted plugin carries no GCVR records; FO4 has no GCVR type)".into()
        } else {
            // shortcut: GCVR records exist but ground cover is not mapped; add quad_gcvr + the mask plane when wanted.
            format!("ground cover: not written ({} GCVR records present, mapping not implemented)", world.gcvr_records)
        });
        notes.push(format!(
            "water: {} cell(s) with the has-water bit, {} flow cop(ies) collapsed to their base form, {} WATR with NAM0",
            world.cells.values().filter(|w| w.is_some()).count(),
            world.collapsed,
            world.velocity.len()
        ));

        let mut assets = water::Assets::new(inp.data);
        let (sloped, placed_note) = water::sloped(&world.placed, &mut assets);
        drop(assets);

        let maps = water::load_flowmaps(inp.flowmaps);
        notes.push(format!("flowmaps: {} decoded from {}", maps.len(), inp.flowmaps.display()));
        let (ox, oy) = (f64::from(bounds.0) * water::CELL_UNITS, f64::from(bounds.1) * water::CELL_UNITS);
        let step = water::CELL_UNITS / CELL_SAMPLES as f64;
        let flow: Box<SourceFlowFn> =
            Box::new(move |gx, gy| water::flow_at(&maps, ox + gx as f64 * step, oy + gy as f64 * step));

        let cells_x = (bounds.2 - bounds.0 + 1).max(1) as usize;
        Ok(Self {
            world,
            btd: Mutex::new(btd),
            btd_bounds,
            bounds,
            h_min: f64::from(hd.world_height_min),
            h_max: f64::from(hd.world_height_max),
            ltex,
            cache: Mutex::new((HashMap::new(), VecDeque::new())),
            // three BTD rows: the two an FO4 row reads, and the next
            cache_cap: (cells_x + 2) * 3,
            sloped,
            placed_note,
            flow,
            notes,
        })
    }

    pub fn quantum(&self) -> f32 {
        btd_quantum(self.h_min as f32, self.h_max as f32)
    }

    fn to_world(&self, v: u16) -> f64 {
        self.h_min + f64::from(v) / 65535.0 * (self.h_max - self.h_min)
    }

    /// Whether any of the four BTD cells an FO4 cell reads exists (the rest are clamped to the edge).
    fn has_land(&self, cx: i32, cy: i32) -> bool {
        let (x0, y0, x1, y1) = self.btd_bounds;
        cx + 1 >= x0 && cx <= x1 && cy + 1 >= y0 && cy <= y1
    }

    fn btd_cell(&self, bx: i32, by: i32) -> Arc<BtdCell> {
        let (x0, y0, x1, y1) = self.btd_bounds;
        let key = (bx.clamp(x0, x1), by.clamp(y0, y1));
        if let Some(c) = self.cache.lock().unwrap().0.get(&key) {
            return c.clone();
        }
        let cell = {
            let mut btd = self.btd.lock().unwrap();
            let (x, y) = key;
            let n = CELL_SAMPLES * CELL_SAMPLES;
            let h = btd.cell_height_map_u16(x, y, 0).unwrap_or_else(|_| vec![0; n]);
            let a = btd.cell_land_alpha_u16(x, y, 0).unwrap_or_else(|_| vec![0; n]);
            let c = btd.cell_terrain_color_u16(x, y, 2).unwrap_or_else(|_| vec![0xFFFF; 32 * 32]);
            let mut quads = [[0u32; 6]; 4];
            if let Ok(ts) = btd.cell_texture_set(x, y) {
                let form = |i: Option<u8>| i.and_then(|i| self.ltex.get(usize::from(i))).copied().unwrap_or(0);
                for (q, t) in ts.quadrants.iter().enumerate().take(4) {
                    for k in 0..5 {
                        quads[q][k] = form(t.additional[k]);
                    }
                    quads[q][5] = form(t.base);
                }
            }
            Arc::new(BtdCell { h, a, c, quads })
        };
        let mut g = self.cache.lock().unwrap();
        let (map, order) = &mut *g;
        if order.len() >= self.cache_cap
            && let Some(old) = order.pop_front()
        {
            map.remove(&old);
        }
        if map.insert(key, cell.clone()).is_none() {
            order.push_back(key);
        }
        cell
    }

    fn stitch<T: Copy + Default>(&self, cx: i32, cy: i32, plane: impl Fn(&BtdCell) -> Vec<T>) -> Vec<T> {
        assemble_cell_grid(|x, y| Ok(plane(&self.btd_cell(x, y))), cx, cy, None).expect("the fetch never fails")
    }
}

impl LodlSource for Fo76Source {
    fn edid(&self) -> &str {
        &self.world.edid
    }
    fn bounds(&self) -> (i32, i32, i32, i32) {
        self.bounds
    }
    fn spc(&self) -> i32 {
        CELL_SAMPLES as i32
    }
    fn default_land(&self) -> f32 {
        self.world.default_land
    }
    fn default_water(&self) -> (u32, f32) {
        (self.world.default_water_type, self.world.default_water_height)
    }
    fn plugins(&self) -> Vec<String> {
        self.world.plugins.clone()
    }
    fn range(&self, cx: i32, cy: i32) -> Option<(f32, f32)> {
        if !self.has_land(cx, cy) {
            return None;
        }
        let h = self.stitch(cx, cy, |c| c.h.clone());
        let (lo, hi) = h.iter().fold((u16::MAX, 0), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        Some((self.to_world(lo) as f32, self.to_world(hi) as f32))
    }
    fn has_colour(&self, cx: i32, cy: i32) -> bool {
        (0..4).any(|q| {
            let ((bx, by), _) = source_quad(cx, cy, q);
            self.btd_cell(bx, by).c.iter().any(|&v| v != 0xFFFF)
        })
    }
    fn quad_forms(&self, cx: i32, cy: i32, q: i32) -> [u32; 6] {
        let ((bx, by), sq) = source_quad(cx, cy, q as usize);
        self.btd_cell(bx, by).quads[sq]
    }
    fn planes(&self, cx: i32, cy: i32, _slot_forms: &[u32; 24], quantum: f32) -> Option<CellPlanes> {
        if !self.has_land(cx, cy) {
            return None;
        }
        let q = f64::from(quantum);
        let h = self.stitch(cx, cy, |c| c.h.iter().map(|&v| height_word(self.to_world(v), q)).collect());
        let a = self.stitch(cx, cy, |c| c.a.clone());
        let c = self.stitch(cx, cy, |c| colour_128(&c.c));
        Some(CellPlanes { h, a, c, g: Vec::new() })
    }
    fn water(&self, cx: i32, cy: i32) -> Option<(f32, u32)> {
        *self.world.cells.get(&(cx, cy))?
    }
    fn sloped_water(&self) -> &[SlopedWater] {
        &self.sloped
    }
    fn placed_water_note(&self) -> String {
        self.placed_note.clone()
    }
    fn velocity(&self, form: u32) -> Option<(f32, f32)> {
        self.world.velocity.get(&form).copied()
    }
    fn source_flow(&self) -> Option<&SourceFlowFn> {
        Some(&*self.flow)
    }
    fn static_tops(&self) -> Option<&crate::source::StaticTopsFn> {
        // shortcut: terrain-only sky, statics need the object-LOD height field
        None
    }
}

/// FO4 local sample `i` (0..128) of a cell is BTD sample `i + 64` counted from the same-numbered BTD cell: (cell
/// delta, BTD local sample).
pub fn source_sample(i: usize) -> (i32, usize) {
    let g = i + HALF_CELL_SAMPLES;
    ((g / CELL_SAMPLES) as i32, g % CELL_SAMPLES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fo4_quadrants_read_the_opposite_quadrant_of_the_next_btd_cell() {
        assert_eq!(source_quad(5, 7, 0), ((5, 7), 3));
        assert_eq!(source_quad(5, 7, 1), ((6, 7), 2));
        assert_eq!(source_quad(5, 7, 2), ((5, 8), 1));
        assert_eq!(source_quad(5, 7, 3), ((6, 8), 0));
        assert_eq!(source_sample(0), (0, 64));
        assert_eq!(source_sample(63), (0, 127));
        assert_eq!(source_sample(64), (1, 0));
        assert_eq!(source_sample(127), (1, 63));
    }

    #[test]
    fn stitched_samples_are_the_btd_samples_shifted_by_half_a_cell() {
        // every BTD sample carries its own global coordinates; the stitched FO4 cell must read global + 64
        let global = |bx: i32, by: i32| -> Vec<u32> {
            (0..CELL_SAMPLES * CELL_SAMPLES)
                .map(|k| {
                    let gx = bx * 128 + (k % CELL_SAMPLES) as i32 + 1000;
                    let gy = by * 128 + (k / CELL_SAMPLES) as i32 + 1000;
                    (gx as u32) << 16 | gy as u32
                })
                .collect()
        };
        let (cx, cy) = (-3, 2);
        let out = assemble_cell_grid(|x, y| Ok(global(x, y)), cx, cy, None).unwrap();
        for (j, i) in [(0, 0), (0, 127), (63, 64), (64, 63), (127, 127), (100, 5)] {
            let want = ((cx * 128 + i as i32 + 64 + 1000) as u32) << 16 | (cy * 128 + j as i32 + 64 + 1000) as u32;
            assert_eq!(out[j * CELL_SAMPLES + i], want, "sample ({i}, {j})");
            let (dx, sx) = source_sample(i);
            let (dy, sy) = source_sample(j);
            assert_eq!(global(cx + dx, cy + dy)[sy * CELL_SAMPLES + sx], want);
        }
    }
}
