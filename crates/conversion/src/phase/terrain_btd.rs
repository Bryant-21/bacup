//! Phase `terrain_btd_write`: FO4 LAND -> Starfield `.btd` through `terrain_native::btd_write`.
//! The BTD palette is resolved by the engine against the live load order, so the phase runs after `translate` and
//! remaps source LTEX ids through the run's `FormKeyMapper` ([`remap_ltex_palette`]).

use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};

use bytes::Bytes;
use serde_json::Value as JsonValue;
use smol_str::SmolStr;

use esp_authoring_core::plugin_runtime::{
    ParsedGroup, ParsedItem, ParsedRecord, ParsedSubrecord,
    plugin_handle_collect_worldspace_terrain_ids_json,
    plugin_handle_read_authoring_record_value_json, plugin_handle_store_ref,
};
use terrain_native::btd_write::{BtdWriteCell, BtdWriteInput, BtdWriteReport, write_starfield_btd};
use terrain_native::land_encode::{EncodedVhgt, decode_vhgt_heights};

use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::FormKey;
use crate::phase::progress::ProgressReporter;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use conv_core::converter_ids::{ConverterIds, ConverterKey};
use crate::window_ids::WindowIds;
use conv_legacy_model::sym::Sym;

/// FO4 render units -> metres (Starfield world units). Apply once to heights.
pub const FO4_TO_SF_SPATIAL: f64 = 1.0 / 69.99125;
const SF_CELL_METRES: f64 = 100.0;
const SF_CELL_SAMPLES: usize = 128;
const SF_SAMPLE_SPACING_M: f64 = SF_CELL_METRES / SF_CELL_SAMPLES as f64;
const FO4_CELL_UNITS: f64 = 4096.0;
const FO4_LAND_GRID: usize = 33; // VHGT samples per axis, shared edges
const MAX_LTEX: usize = 255;
const MAX_QUAD_SLOTS: usize = 6; // 1 base + 5 blend
const QUAD_ALPHA_SAMPLES: usize = 17;

#[derive(Debug, thiserror::Error)]
pub enum BtdInputError {
    #[error("VHGT.base missing or not a number")]
    VhgtBaseMissing,
    #[error("VHGT.deltas missing or not an array")]
    VhgtDeltasMissing,
    #[error("VHGT.deltas must have {} rows, got {got}", FO4_LAND_GRID)]
    VhgtRowCount { got: usize },
    #[error("VHGT.deltas[{row}] is not an array")]
    VhgtRowNotArray { row: usize },
    #[error("VHGT.deltas[{row}] must have {} entries, got {got}", FO4_LAND_GRID)]
    VhgtRowLength { row: usize, got: usize },
    #[error("VHGT.deltas[{row}][{col}] is not an integer")]
    VhgtDeltaNotInteger { row: usize, col: usize },
    #[error("VHGT.deltas[{row}][{col}] = {value} outside i8 range")]
    VhgtDeltaOutOfRange { row: usize, col: usize, value: i64 },
    #[error("{0}")]
    VhgtDecode(String),
    #[error("merge_land_cells: no cells supplied")]
    NoCellsToMerge,
    #[error("cell ({cell_x}, {cell_y}) heights.len() = {got}, expected {}", FO4_LAND_GRID * FO4_LAND_GRID)]
    CellHeightCount { cell_x: i32, cell_y: i32, got: usize },
    #[error("missing quadrants array")]
    QuadrantsMissing,
    #[error("quadrants must have 4 entries, got {0}")]
    QuadrantCount(usize),
    #[error("quadrants[{0}].layers[..] missing ltex")]
    QuadrantLtexMissing(usize),
    #[error("quadrants[{0}].layers[..] missing alpha")]
    QuadrantAlphaMissing(usize),
    #[error("quadrants[{quadrant}].layers[..].alpha must have {} entries, got {got}", QUAD_ALPHA_SAMPLES * QUAD_ALPHA_SAMPLES)]
    QuadrantAlphaLength { quadrant: usize, got: usize },
    #[error("build_btd_input: no LAND cells supplied")]
    NoLandCells,
    #[error("cell ({cell_x}, {cell_y}) VHGT: {source}")]
    CellVhgt { cell_x: i32, cell_y: i32, source: Box<BtdInputError> },
    #[error("cell ({cell_x}, {cell_y}) quadrants: {source}")]
    CellQuadrants { cell_x: i32, cell_y: i32, source: Box<BtdInputError> },
    #[error("build_btd_input: internal error -- ltex_table grew to {0} despite the {MAX_LTEX} budget filter")]
    LtexBudget(usize),
}

/// Decodes 33x33 row-major heights (FO4 world units, x8 height step applied) from this phase's VHGT JSON (`{"base": f32, "deltas": [[i8;33];33]}`).
pub fn vhgt_heights_from_authoring(vhgt_json: &JsonValue) -> Result<Vec<f32>, BtdInputError> {
    let base = vhgt_json
        .get("base")
        .and_then(JsonValue::as_f64)
        .ok_or(BtdInputError::VhgtBaseMissing)? as f32;
    let deltas = vhgt_json
        .get("deltas")
        .and_then(JsonValue::as_array)
        .ok_or(BtdInputError::VhgtDeltasMissing)?;
    if deltas.len() != FO4_LAND_GRID {
        return Err(BtdInputError::VhgtRowCount { got: deltas.len() });
    }
    let mut raw = Vec::with_capacity(4 + FO4_LAND_GRID * FO4_LAND_GRID + 3);
    raw.extend_from_slice(&base.to_le_bytes());
    for (r, row) in deltas.iter().enumerate() {
        let row = row
            .as_array()
            .ok_or(BtdInputError::VhgtRowNotArray { row: r })?;
        if row.len() != FO4_LAND_GRID {
            return Err(BtdInputError::VhgtRowLength { row: r, got: row.len() });
        }
        for (c, v) in row.iter().enumerate() {
            let d = v
                .as_i64()
                .ok_or(BtdInputError::VhgtDeltaNotInteger { row: r, col: c })?;
            if !(-128..=127).contains(&d) {
                return Err(BtdInputError::VhgtDeltaOutOfRange { row: r, col: c, value: d });
            }
            raw.push(d as i8 as u8);
        }
    }
    raw.extend_from_slice(&[0, 0, 0]);
    decode_vhgt_heights(&EncodedVhgt { offset: base, raw }).map_err(BtdInputError::VhgtDecode)
}

/// A continuous heightfield merged from FO4 LAND cells. Adjacent cells share edge samples, so the
/// raster is `cells_x*32+1` wide. Values are FO4 world units at 128-unit spacing.
pub struct MergedHeightfield {
    pub min_cell_x: i32,
    pub min_cell_y: i32,
    pub width: usize,
    pub height: usize,
    pub values: Vec<f32>,
}

pub fn merge_land_cells(cells: &[(i32, i32, Vec<f32>)]) -> Result<MergedHeightfield, BtdInputError> {
    if cells.is_empty() {
        return Err(BtdInputError::NoCellsToMerge);
    }
    let min_cell_x = cells.iter().map(|c| c.0).min().unwrap();
    let max_cell_x = cells.iter().map(|c| c.0).max().unwrap();
    let min_cell_y = cells.iter().map(|c| c.1).min().unwrap();
    let max_cell_y = cells.iter().map(|c| c.1).max().unwrap();
    let width = ((max_cell_x - min_cell_x) as usize + 1) * (FO4_LAND_GRID - 1) + 1;
    let height = ((max_cell_y - min_cell_y) as usize + 1) * (FO4_LAND_GRID - 1) + 1;
    let mut values = vec![f32::NAN; width * height];
    for (cx, cy, heights) in cells {
        if heights.len() != FO4_LAND_GRID * FO4_LAND_GRID {
            return Err(BtdInputError::CellHeightCount { cell_x: *cx, cell_y: *cy, got: heights.len() });
        }
        let ox = ((cx - min_cell_x) as usize) * (FO4_LAND_GRID - 1);
        let oy = ((cy - min_cell_y) as usize) * (FO4_LAND_GRID - 1);
        for ly in 0..FO4_LAND_GRID {
            for lx in 0..FO4_LAND_GRID {
                values[(oy + ly) * width + (ox + lx)] = heights[ly * FO4_LAND_GRID + lx];
            }
        }
    }
    Ok(MergedHeightfield {
        min_cell_x,
        min_cell_y,
        width,
        height,
        values,
    })
}

impl MergedHeightfield {
    fn get_clamped(&self, gx: isize, gy: isize) -> f32 {
        let x = gx.clamp(0, self.width as isize - 1) as usize;
        let y = gy.clamp(0, self.height as isize - 1) as usize;
        let v = self.values[y * self.width + x];
        if v.is_nan() { 0.0 } else { v }
    }

    /// `gx`/`gy` are fractional merged-grid units; positions beyond the field clamp to its edge.
    pub fn sample_catmull_rom(&self, gx: f64, gy: f64) -> f32 {
        let x0 = gx.floor();
        let y0 = gy.floor();
        let tx = (gx - x0) as f32;
        let ty = (gy - y0) as f32;
        let ix = x0 as isize;
        let iy = y0 as isize;
        let mut rows = [0f32; 4];
        for (j, row) in rows.iter_mut().enumerate() {
            let jy = iy - 1 + j as isize;
            let p0 = self.get_clamped(ix - 1, jy);
            let p1 = self.get_clamped(ix, jy);
            let p2 = self.get_clamped(ix + 1, jy);
            let p3 = self.get_clamped(ix + 2, jy);
            *row = catmull_rom_1d(p0, p1, p2, p3, tx);
        }
        catmull_rom_1d(rows[0], rows[1], rows[2], rows[3], ty)
    }

    pub fn sample_world(&self, world_x_units: f64, world_y_units: f64) -> f32 {
        let gx = (world_x_units - self.min_cell_x as f64 * FO4_CELL_UNITS) / FO4_LAND_GRID_SPACING;
        let gy = (world_y_units - self.min_cell_y as f64 * FO4_CELL_UNITS) / FO4_LAND_GRID_SPACING;
        self.sample_catmull_rom(gx, gy)
    }
}

const FO4_LAND_GRID_SPACING: f64 = FO4_CELL_UNITS / (FO4_LAND_GRID as f64 - 1.0);

fn catmull_rom_1d(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

/// `(cells_n, resolution)` of the origin-centred BTD grid covering `half_span_m` metres each side.
pub fn compute_grid_extent(half_span_m: f64) -> (u32, u32) {
    let n = ((2.0 * (half_span_m / SF_CELL_METRES).ceil()) as u32).max(2);
    (n, n * SF_CELL_SAMPLES as u32)
}

#[derive(Clone, Debug, PartialEq)]
pub struct LtexCandidate {
    pub ltex_form_id: u32,
    pub weight: f64,
}

/// Returns the top `max_slots` candidates by descending weight, and how many were dropped. `selected[0]` is the base.
pub fn select_top_layers(
    candidates: &[LtexCandidate],
    max_slots: usize,
) -> (Vec<LtexCandidate>, usize) {
    let mut sorted = candidates.to_vec();
    sorted.sort_by(|a, b| {
        b.weight
            .partial_cmp(&a.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let dropped = sorted.len().saturating_sub(max_slots);
    sorted.truncate(max_slots);
    (sorted, dropped)
}

#[derive(Debug, Clone, PartialEq)]
pub struct SfbkFields {
    pub dnam: (u32, u32),
    pub enam: (f32, f32),
    pub fnam_len_bytes: usize,
}

/// `DNAM = (res_x>>7, res_y>>7)`, `ENAM = (height_min, height_max)`, and an `FNAM` of `cells_x*cells_y*2` bytes (only its
/// length matters).
pub fn derive_sfbk_fields(report: &BtdWriteReport) -> SfbkFields {
    let cells_x = report.res_x >> 7;
    let cells_y = report.res_y >> 7;
    SfbkFields {
        dnam: (cells_x, cells_y),
        enam: (report.height_min, report.height_max),
        fnam_len_bytes: (cells_x as usize) * (cells_y as usize) * 2,
    }
}

/// `[min_cell_x, min_cell_y, stride, 0, 0]`: `min = floor(NAM0 / 100)`, `stride` = `ceil(NAM9 / 100) - min` on the longer axis
/// (NAM9 is the exclusive upper edge), rounded up to a multiple of 8. The last two values are FO4's lowest and highest LOD
/// levels, which Starfield writes as zero.
pub fn starfield_lod_settings_bytes(min_cell: (i32, i32), end_cell: (i32, i32)) -> [u8; 20] {
    let span = (end_cell.0 - min_cell.0).max(end_cell.1 - min_cell.1).max(1);
    let stride = (span + 7) / 8 * 8;
    let mut out = [0u8; 20];
    for (i, value) in [min_cell.0, min_cell.1, stride].into_iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    out
}

/// The converted world has no NAM0/NAM9 bounds, so the `.lod` covers the origin-centred BTD grid, the frame placed refs
/// are bucketed into.
pub fn starfield_lod_settings_for_btd(report: &BtdWriteReport) -> [u8; 20] {
    let (cells_x, cells_y) = ((report.res_x >> 7) as i32, (report.res_y >> 7) as i32);
    let min = (-(cells_x >> 1), -(cells_y >> 1));
    starfield_lod_settings_bytes(min, (min.0 + cells_x, min.1 + cells_y))
}

/// Returns `(cell_x, cell_y, quadrant, u, v)` for a world position in FO4 units. `quadrant` is
/// `(y_half << 1) | x_half`; `u`/`v` run 0..1 across that quadrant's 17x17 sample grid.
fn locate_fo4_quadrant(world_x: f64, world_y: f64) -> (i32, i32, usize, f64, f64) {
    let cell_x = (world_x / FO4_CELL_UNITS).floor();
    let cell_y = (world_y / FO4_CELL_UNITS).floor();
    let local_x = world_x - cell_x * FO4_CELL_UNITS;
    let local_y = world_y - cell_y * FO4_CELL_UNITS;
    let half = FO4_CELL_UNITS / 2.0;
    let qx = if local_x >= half { 1 } else { 0 };
    let qy = if local_y >= half { 1 } else { 0 };
    let quadrant = qy * 2 + qx;
    let ox = local_x - (qx as f64) * half;
    let oy = local_y - (qy as f64) * half;
    let u = (ox / half).clamp(0.0, 1.0);
    let v = (oy / half).clamp(0.0, 1.0);
    (cell_x as i32, cell_y as i32, quadrant, u, v)
}

fn bilinear_sample_grid17(grid: &[f32], u: f64, v: f64) -> f32 {
    let last = (QUAD_ALPHA_SAMPLES - 1) as f64;
    let fx = u * last;
    let fy = v * last;
    let x0 = fx.floor().clamp(0.0, last) as usize;
    let y0 = fy.floor().clamp(0.0, last) as usize;
    let x1 = (x0 + 1).min(QUAD_ALPHA_SAMPLES - 1);
    let y1 = (y0 + 1).min(QUAD_ALPHA_SAMPLES - 1);
    let tx = (fx - x0 as f64) as f32;
    let ty = (fy - y0 as f64) as f32;
    let g = |x: usize, y: usize| grid[y * QUAD_ALPHA_SAMPLES + x];
    let top = g(x0, y0) * (1.0 - tx) + g(x1, y0) * tx;
    let bot = g(x0, y1) * (1.0 - tx) + g(x1, y1) * tx;
    top * (1.0 - ty) + bot * ty
}

/// Per-texture coverage at one FO4 quadrant sample, folded onto `slots`: a texture without a slot gives its coverage to
/// the slotted texture most present there (the base when none), so no painted layer vanishes.
fn slot_coverage(q: &ResolvedQuadrant, slots: &[u32], u: f64, v: f64) -> Vec<f64> {
    let mut coverage: Vec<(u32, f64)> = q.base_ltex.map(|base| vec![(base, 1.0)]).unwrap_or_default();
    for (ltex, alpha) in &q.layers {
        let a = bilinear_sample_grid17(alpha, u, v).clamp(0.0, 1.0) as f64;
        coverage.iter_mut().for_each(|(_, c)| *c *= 1.0 - a);
        match coverage.iter_mut().find(|(id, _)| id == ltex) {
            Some((_, c)) => *c += a,
            None => coverage.push((*ltex, a)),
        }
    }
    let mut out = vec![0.0; slots.len()];
    let mut orphan = 0.0;
    for (id, c) in coverage {
        match slots.iter().position(|s| *s == id) {
            Some(j) => out[j] += c,
            None => orphan += c,
        }
    }
    let nearest = (0..out.len()).filter(|&j| out[j] > 0.0).max_by(|&a, &b| out[a].total_cmp(&out[b])).unwrap_or(0);
    out[nearest] += orphan;
    out
}

/// Inverts the base-then-lerp blend: slot `j`'s alpha is its coverage over what the slots above it leave.
fn pack_slot_alphas(coverage: &[f64]) -> u16 {
    let mut word = 0u16;
    let mut remaining = 1.0f64;
    for j in (1..coverage.len()).rev() {
        let alpha = if remaining > 1e-9 { (coverage[j] / remaining).min(1.0) } else { 0.0 };
        remaining -= coverage[j];
        word |= (quantize_alpha_3bit(alpha as f32) as u16) << ((j - 1) * 3);
    }
    word
}

fn quantize_alpha_3bit(alpha: f32) -> u8 {
    (alpha.clamp(0.0, 1.0) * 7.0).round() as u8
}

/// Raw on-disk FormID for a mapped target `FormKey` (the mapper's own version is private).
/// Output-plugin records index at `target_master_names.len()`, master records at their master index.
fn raw_target_formid(
    fk: FormKey,
    interner: &conv_legacy_model::sym::StringInterner,
    output_plugin_name: &str,
    target_master_names: &[String],
) -> Option<u32> {
    let plugin_name = interner.resolve(fk.plugin)?;
    let index = if plugin_name.eq_ignore_ascii_case(output_plugin_name) {
        target_master_names.len()
    } else {
        target_master_names
            .iter()
            .position(|name| name.eq_ignore_ascii_case(plugin_name))?
    };
    (index <= 0xFF).then(|| ((index as u32) << 24) | (fk.local & 0x00FF_FFFF))
}

/// Rewrites the BTD's LTEX palette in place, from source FO4 object ids to the raw on-disk FormIDs of the LTEX records
/// this run wrote. Returns one note per unmapped entry.
///
/// Palette entries are engine-resolved, so unmapped entries are zeroed (FormID 0 = no landscape texture). A `.btd` has no
/// master table: own-plugin entries are right only while the output plugin loads at `target_master_names.len()`.
fn remap_ltex_palette(
    ltex_form_ids: &mut [u32],
    source_plugin: Sym,
    mapper: &FormKeyMapper<'_>,
    output_plugin_name: &str,
    target_master_names: &[String],
) -> Vec<String> {
    let mut notes = Vec::new();
    for slot in ltex_form_ids.iter_mut() {
        let source_fk = FormKey {
            local: *slot & 0x00FF_FFFF,
            plugin: source_plugin,
        };
        let raw = mapper.lookup(source_fk).and_then(|target_fk| {
            raw_target_formid(
                target_fk,
                mapper.interner,
                output_plugin_name,
                target_master_names,
            )
        });
        match raw {
            Some(raw) => *slot = raw,
            None => {
                notes.push(format!(
                    "LTEX {:#08X} has no translated counterpart; palette slot zeroed",
                    *slot
                ));
                *slot = 0;
            }
        }
    }
    notes
}

fn intern_ltex(id: u32, table: &mut Vec<u32>, index: &mut HashMap<u32, usize>) -> usize {
    if let Some(&i) = index.get(&id) {
        return i;
    }
    let i = table.len();
    table.push(id);
    index.insert(id, i);
    i
}

/// One FO4 LAND record in this phase's JSON contract. Each of the four `quadrants` is
/// `{"base_ltex": u32, "layers": [{"ltex": u32, "alpha": [f32; 289]}, ...]}`. A cell that does not fit the adapter
/// degrades to heights-only terrain; texture data is never invented.
pub struct LandRecordJson {
    pub cell_x: i32,
    pub cell_y: i32,
    pub value: JsonValue,
}

pub struct TerrainBtdParams {
    pub worldspace_editor_ids: Vec<String>,
}

#[derive(Debug, Default, Clone)]
pub struct BuildBtdReport {
    pub cells_written: u32,
    pub cells_defaulted: u32,
    pub cells_without_vhgt: u32,
    pub layers_merged: u32,
    pub ltex_merges: u32,
    pub dropped_detail: Vec<String>,
}

#[derive(Default, Clone)]
struct ResolvedQuadrant {
    base_ltex: Option<u32>,
    layers: Vec<(u32, Vec<f32>)>, // (ltex_form_id, 17x17 row-major alpha)
}

struct ResolvedCell {
    cell_x: i32,
    cell_y: i32,
    heights: Option<Vec<f32>>, // 33x33; None when the LAND has no VHGT
    quadrants: [ResolvedQuadrant; 4],
}

fn parse_quadrants(land_json: &JsonValue) -> Result<[ResolvedQuadrant; 4], BtdInputError> {
    let arr = land_json
        .get("quadrants")
        .and_then(JsonValue::as_array)
        .ok_or(BtdInputError::QuadrantsMissing)?;
    if arr.len() != 4 {
        return Err(BtdInputError::QuadrantCount(arr.len()));
    }
    let mut out: [ResolvedQuadrant; 4] = Default::default();
    for (i, q) in arr.iter().enumerate() {
        let base_ltex = q
            .get("base_ltex")
            .and_then(JsonValue::as_u64)
            .map(|v| v as u32)
            .filter(|&v| v != 0);
        let layers_json = q
            .get("layers")
            .and_then(JsonValue::as_array)
            .cloned()
            .unwrap_or_default();
        let mut layers = Vec::with_capacity(layers_json.len());
        for l in &layers_json {
            let ltex = l
                .get("ltex")
                .and_then(JsonValue::as_u64)
                .ok_or(BtdInputError::QuadrantLtexMissing(i))?
                as u32;
            let alpha_json = l
                .get("alpha")
                .and_then(JsonValue::as_array)
                .ok_or(BtdInputError::QuadrantAlphaMissing(i))?;
            let expected = QUAD_ALPHA_SAMPLES * QUAD_ALPHA_SAMPLES;
            if alpha_json.len() != expected {
                return Err(BtdInputError::QuadrantAlphaLength { quadrant: i, got: alpha_json.len() });
            }
            let alpha: Vec<f32> = alpha_json
                .iter()
                .map(|v| v.as_f64().unwrap_or(0.0) as f32)
                .collect();
            layers.push((ltex, alpha));
        }
        out[i] = ResolvedQuadrant { base_ltex, layers };
    }
    Ok(out)
}

fn global_ltex_popularity(resolved: &[ResolvedCell]) -> HashMap<u32, f64> {
    let mut pop: HashMap<u32, f64> = HashMap::new();
    for cell in resolved {
        for q in &cell.quadrants {
            if let Some(base) = q.base_ltex {
                *pop.entry(base).or_insert(0.0) += 1.0;
            }
            for (ltex, alpha) in &q.layers {
                let mean: f64 =
                    alpha.iter().map(|&a| a as f64).sum::<f64>() / (alpha.len().max(1) as f64);
                *pop.entry(*ltex).or_insert(0.0) += mean.max(0.01);
            }
        }
    }
    pop
}

/// Builds a [`BtdWriteInput`] from a worldspace's FO4 LAND records. Pure: no I/O. Resamples the merged field (not per cell)
/// in the unshifted frame, selects layers by coverage weight, sizes the grid and budgets LTEX.
pub fn build_btd_input(
    lands: &[LandRecordJson],
) -> Result<(BtdWriteInput, BuildBtdReport), BtdInputError> {
    if lands.is_empty() {
        return Err(BtdInputError::NoLandCells);
    }
    let mut report = BuildBtdReport::default();

    let mut resolved = Vec::with_capacity(lands.len());
    for land in lands {
        // A LAND with no VHGT has absent heights, like a cell with no LAND; its texture layers still apply.
        let heights = match land.value.get("vhgt").filter(|v| !v.is_null()) {
            Some(vhgt) => Some(vhgt_heights_from_authoring(vhgt).map_err(|e| BtdInputError::CellVhgt {
                cell_x: land.cell_x,
                cell_y: land.cell_y,
                source: Box::new(e),
            })?),
            None => {
                report.cells_without_vhgt += 1;
                report.dropped_detail.push(format!(
                    "cell ({}, {}) LAND has no VHGT; heights default like a missing LAND",
                    land.cell_x, land.cell_y
                ));
                None
            }
        };
        let quadrants = parse_quadrants(&land.value)
            .map_err(|e| BtdInputError::CellQuadrants { cell_x: land.cell_x, cell_y: land.cell_y, source: Box::new(e) })?;
        resolved.push(ResolvedCell {
            cell_x: land.cell_x,
            cell_y: land.cell_y,
            heights,
            quadrants,
        });
    }

    let merge_input: Vec<(i32, i32, Vec<f32>)> = resolved
        .iter()
        .filter_map(|c| Some((c.cell_x, c.cell_y, c.heights.clone()?)))
        .collect();
    let field = merge_land_cells(&merge_input)?;

    let min_cx = resolved.iter().map(|c| c.cell_x).min().unwrap();
    let max_cx = resolved.iter().map(|c| c.cell_x).max().unwrap();
    let min_cy = resolved.iter().map(|c| c.cell_y).min().unwrap();
    let max_cy = resolved.iter().map(|c| c.cell_y).max().unwrap();

    // The grid is origin-centred (unshifted frame), so it must reach the LAND edge farthest from the
    // origin; half the bounds' width under-covers worlds that are not centred on cell (0,0).
    let reach_cells = [-min_cx, max_cx + 1, -min_cy, max_cy + 1].into_iter().max().unwrap().max(1);
    let half_span_m = reach_cells as f64 * FO4_CELL_UNITS * FO4_TO_SF_SPATIAL;
    let (cells_n, _res) = compute_grid_extent(half_span_m);

    let cell_min = -((cells_n as i32) >> 1);
    let cell_max = cell_min + cells_n as i32 - 1;

    let land_min_x = min_cx as f64 * FO4_CELL_UNITS;
    let land_max_x = (max_cx + 1) as f64 * FO4_CELL_UNITS;
    let land_min_y = min_cy as f64 * FO4_CELL_UNITS;
    let land_max_y = (max_cy + 1) as f64 * FO4_CELL_UNITS;

    let by_cell: HashMap<(i32, i32), &ResolvedCell> =
        resolved.iter().map(|c| ((c.cell_x, c.cell_y), c)).collect();

    // LTEX budget: if the palette exceeds 255 textures, the least used are dropped, decided once from source-side usage.
    let popularity = global_ltex_popularity(&resolved);
    let kept_set: Option<HashSet<u32>> = if popularity.len() > MAX_LTEX {
        let mut sorted: Vec<(u32, f64)> = popularity.into_iter().collect();
        sorted.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let dropped: Vec<u32> = sorted[MAX_LTEX..].iter().map(|(id, _)| *id).collect();
        report.ltex_merges = dropped.len() as u32;
        for id in &dropped {
            report.dropped_detail.push(format!(
                "LTEX budget: {id:#010X} merged out ({} unique textures > {MAX_LTEX} cap)",
                sorted.len()
            ));
        }
        Some(sorted[..MAX_LTEX].iter().map(|(id, _)| *id).collect())
    } else {
        None
    };
    let is_kept = |id: u32| kept_set.as_ref().is_none_or(|s| s.contains(&id));

    let mut ltex_table: Vec<u32> = Vec::new();
    let mut ltex_index: HashMap<u32, usize> = HashMap::new();
    let mut cells = Vec::new();

    for cy in cell_min..=cell_max {
        for cx in cell_min..=cell_max {
            let sf_min_x = cx as f64 * SF_CELL_METRES;
            let sf_min_y = cy as f64 * SF_CELL_METRES;
            let fo4_min_x = sf_min_x / FO4_TO_SF_SPATIAL;
            let fo4_min_y = sf_min_y / FO4_TO_SF_SPATIAL;
            let fo4_max_x = (sf_min_x + SF_CELL_METRES) / FO4_TO_SF_SPATIAL;
            let fo4_max_y = (sf_min_y + SF_CELL_METRES) / FO4_TO_SF_SPATIAL;

            let overlaps = fo4_max_x > land_min_x
                && fo4_min_x < land_max_x
                && fo4_max_y > land_min_y
                && fo4_min_y < land_max_y;
            if !overlaps {
                report.cells_defaulted += 1;
                continue;
            }

            let mut heights = vec![0f32; SF_CELL_SAMPLES * SF_CELL_SAMPLES];
            for sy in 0..SF_CELL_SAMPLES {
                let wy = sf_min_y + sy as f64 * SF_SAMPLE_SPACING_M;
                let fy = wy / FO4_TO_SF_SPATIAL;
                for sx in 0..SF_CELL_SAMPLES {
                    let wx = sf_min_x + sx as f64 * SF_SAMPLE_SPACING_M;
                    let fx = wx / FO4_TO_SF_SPATIAL;
                    let h_fo4 = field.sample_world(fx, fy);
                    heights[sy * SF_CELL_SAMPLES + sx] = (h_fo4 as f64 * FO4_TO_SF_SPATIAL) as f32;
                }
            }

            let mut quad_layers = [[0xFFu8; 6]; 4];
            let mut quad_alphas = vec![0u16; SF_CELL_SAMPLES * SF_CELL_SAMPLES];

            for quadrant in 0..4usize {
                let qy0 = if quadrant >= 2 { 64 } else { 0 };
                let qx0 = if quadrant % 2 == 1 { 64 } else { 0 };

                let mut weights: HashMap<u32, f64> = HashMap::new();
                for ly in 0..64usize {
                    let sy = qy0 + ly;
                    let wy = sf_min_y + sy as f64 * SF_SAMPLE_SPACING_M;
                    let fy = wy / FO4_TO_SF_SPATIAL;
                    for lx in 0..64usize {
                        let sx = qx0 + lx;
                        let wx = sf_min_x + sx as f64 * SF_SAMPLE_SPACING_M;
                        let fx = wx / FO4_TO_SF_SPATIAL;
                        let (fcx, fcy, fquad, u, v) = locate_fo4_quadrant(fx, fy);
                        let Some(fo4_cell) = by_cell.get(&(fcx, fcy)) else {
                            continue;
                        };
                        let q = &fo4_cell.quadrants[fquad];
                        if let Some(base) = q.base_ltex {
                            if is_kept(base) {
                                *weights.entry(base).or_insert(0.0) += 1.0;
                            }
                        }
                        for (ltex, alpha) in &q.layers {
                            if is_kept(*ltex) {
                                let a = bilinear_sample_grid17(alpha, u, v) as f64;
                                *weights.entry(*ltex).or_insert(0.0) += a;
                            }
                        }
                    }
                }

                if weights.is_empty() {
                    continue;
                }
                let candidates: Vec<LtexCandidate> = weights
                    .into_iter()
                    .map(|(id, weight)| LtexCandidate {
                        ltex_form_id: id,
                        weight,
                    })
                    .collect();
                let (selected, merged) = select_top_layers(&candidates, MAX_QUAD_SLOTS);
                report.layers_merged += merged as u32;
                let slots: Vec<u32> = selected.iter().map(|c| c.ltex_form_id).collect();
                for (j, ltex) in slots.iter().enumerate() {
                    quad_layers[quadrant][j] = intern_ltex(*ltex, &mut ltex_table, &mut ltex_index) as u8;
                }

                for ly in 0..64usize {
                    let sy = qy0 + ly;
                    let wy = sf_min_y + sy as f64 * SF_SAMPLE_SPACING_M;
                    let fy = wy / FO4_TO_SF_SPATIAL;
                    for lx in 0..64usize {
                        let sx = qx0 + lx;
                        let wx = sf_min_x + sx as f64 * SF_SAMPLE_SPACING_M;
                        let fx = wx / FO4_TO_SF_SPATIAL;
                        let (fcx, fcy, fquad, u, v) = locate_fo4_quadrant(fx, fy);
                        let Some(fo4_cell) = by_cell.get(&(fcx, fcy)) else {
                            continue;
                        };
                        let coverage = slot_coverage(&fo4_cell.quadrants[fquad], &slots, u, v);
                        quad_alphas[sy * SF_CELL_SAMPLES + sx] = pack_slot_alphas(&coverage);
                    }
                }
            }

            cells.push(BtdWriteCell {
                cell_x: cx,
                cell_y: cy,
                heights,
                quad_layers,
                quad_alphas,
            });
            report.cells_written += 1;
        }
    }

    if ltex_table.len() > MAX_LTEX {
        return Err(BtdInputError::LtexBudget(ltex_table.len()));
    }

    let input = BtdWriteInput {
        cells_x: cells_n,
        cells_y: cells_n,
        ltex_form_ids: ltex_table,
        cells,
    };
    Ok((input, report))
}

/// Adapts the live LAND authoring dict (`{"form_id", "form_version", "fields": [{Label: value}, ...]}`, one object per
/// subrecord in file order) into this phase's contract. `custom_codec` fields (VHGT) key by display label without spaces;
/// `parsed` struct fields (BTXT/ATXT) key by subrecord id; VTXT keys by "AlphaLayerData" and follows its ATXT. A
/// `Quadrant`/`Layer` equal to its schema default (0) is omitted, so an absent `Quadrant` means 0. A `formid` sub-field
/// renders as `{"reference": {"plugin": ..., "object_id": "<hex>"}}`.
fn land_record_to_json_contract(
    cell_x: i32,
    cell_y: i32,
    land_value: &JsonValue,
) -> LandRecordJson {
    let fields = land_value
        .get("fields")
        .and_then(JsonValue::as_array)
        .cloned()
        .unwrap_or_default();

    let vhgt = fields
        .iter()
        .find_map(|f| f.as_object().and_then(|o| o.get("VertexHeightMap")))
        .cloned()
        .unwrap_or(JsonValue::Null);

    let mut quadrants = vec![serde_json::json!({"base_ltex": 0, "layers": []}); 4];

    let mut i = 0usize;
    while i < fields.len() {
        let Some(obj) = fields[i].as_object() else {
            i += 1;
            continue;
        };
        if let Some(btxt) = obj.get("BTXT") {
            let q = btxt
                .get("Quadrant")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0) as usize;
            if q < 4 {
                if let Some(ltex) = btxt.get("Texture").and_then(form_id_from_field) {
                    quadrants[q]["base_ltex"] = serde_json::json!(ltex);
                }
            }
        } else if let Some(atxt) = obj.get("ATXT") {
            let q = atxt
                .get("Quadrant")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0) as usize;
            let ltex = atxt.get("Texture").and_then(form_id_from_field);
            let mut alpha = vec![0f32; QUAD_ALPHA_SAMPLES * QUAD_ALPHA_SAMPLES];
            if let Some(next) = fields.get(i + 1).and_then(JsonValue::as_object) {
                if let Some(positions) = next.get("AlphaLayerData").and_then(JsonValue::as_array) {
                    for p in positions {
                        let pos = p.get("AlphaLayerDataPosition").and_then(JsonValue::as_u64);
                        let opacity = p.get("AlphaLayerDataOpacity").and_then(JsonValue::as_f64);
                        if let (Some(pos), Some(opacity)) = (pos, opacity) {
                            if (pos as usize) < alpha.len() {
                                alpha[pos as usize] = opacity as f32;
                            }
                        }
                    }
                }
            }
            if q < 4 {
                if let Some(ltex) = ltex {
                    if let Some(layers) = quadrants[q]
                        .get_mut("layers")
                        .and_then(|v| v.as_array_mut())
                    {
                        layers.push(serde_json::json!({"ltex": ltex, "alpha": alpha}));
                    }
                }
            }
        }
        i += 1;
    }

    LandRecordJson {
        cell_x,
        cell_y,
        value: serde_json::json!({"vhgt": vhgt, "quadrants": quadrants}),
    }
}

/// Pulls a `u32` FormID from a `formid` field: an integer, a `"plugin:objid"` string, or `{"reference": {...}}`.
fn form_id_from_field(value: &JsonValue) -> Option<u32> {
    if let Some(n) = value.as_u64() {
        return Some(n as u32);
    }
    if let Some(s) = value.as_str() {
        let hex_part = s.rsplit(':').next().unwrap_or(s);
        return u32::from_str_radix(
            hex_part.trim_start_matches("0x").trim_start_matches("0X"),
            16,
        )
        .ok();
    }
    let object_id = value
        .get("reference")
        .and_then(|r| r.get("object_id"))
        .and_then(JsonValue::as_str)?;
    u32::from_str_radix(
        object_id.trim_start_matches("0x").trim_start_matches("0X"),
        16,
    )
    .ok()
}

/// Whose land a worldspace shows: its own, or the parent's within its own bounds.
struct LandSource {
    worldspace_editor_id: String,
    /// FO4 cells `(min x, min y, max x, max y)`; `(0, 0, -1, -1)` is the whole world.
    cells: (i32, i32, i32, i32),
}

fn land_source(source_handle_id: u64, worldspace_editor_id: &str) -> Result<LandSource, ConversionError> {
    use conv_rules_starfield::fo4_starfield::world::USE_PARENT_LAND;
    let own = LandSource { worldspace_editor_id: worldspace_editor_id.to_string(), cells: (0, 0, -1, -1) };
    let store = plugin_handle_store_ref().lock().map_err(|_| ConversionError::InvalidData("plugin handle store poisoned".into()))?;
    let slot = store.get(&source_handle_id).ok_or_else(|| ConversionError::Missing(format!("unknown source plugin handle: {source_handle_id}")))?;
    let worlds: Vec<&ParsedRecord> = slot
        .parsed
        .root_items
        .iter()
        .filter_map(|item| match item {
            ParsedItem::Group(g) if g.group_type == TOP_GROUP_TYPE && &g.label == b"WRLD" => Some(&g.children),
            _ => None,
        })
        .flatten()
        .filter_map(|item| match item {
            ParsedItem::Record(r) if r.signature.as_str() == "WRLD" => Some(r),
            _ => None,
        })
        .collect();
    let Some(world) = worlds.iter().find(|r| editor_id_of(r).as_deref() == Some(worldspace_editor_id)) else { return Ok(own) };
    let bytes = |sig: &str| world.subrecords.iter().find(|s| s.signature.as_str() == sig).map(|s| s.data.as_ref());
    let uses_parent = bytes("PNAM").and_then(|d| d.get(..2)).is_some_and(|d| u16::from_le_bytes([d[0], d[1]]) & USE_PARENT_LAND != 0);
    let parent = bytes("WNAM").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
    let parent = parent.filter(|_| uses_parent).and_then(|id| worlds.iter().find(|r| r.form_id == id)).and_then(|r| editor_id_of(r));
    let corner = |sig: &str| {
        let d = bytes(sig).filter(|d| d.len() >= 8)?;
        let cell = |at: usize| f32::from_le_bytes(d[at..at + 4].try_into().unwrap()) / FO4_CELL_UNITS as f32;
        Some((cell(0), cell(4)))
    };
    let (Some(parent), Some(min), Some(max)) = (parent, corner("NAM0"), corner("NAM9")) else { return Ok(own) };
    Ok(LandSource {
        worldspace_editor_id: parent,
        cells: (min.0.floor() as i32, min.1.floor() as i32, max.0.ceil() as i32 - 1, max.1.ceil() as i32 - 1),
    })
}

fn collect_source_land_records(
    source_handle_id: u64,
    worldspace_editor_id: &str,
) -> Result<Vec<LandRecordJson>, ConversionError> {
    let land = land_source(source_handle_id, worldspace_editor_id)?;
    let payload_json = plugin_handle_collect_worldspace_terrain_ids_json(
        source_handle_id,
        &land.worldspace_editor_id,
        land.cells.0,
        land.cells.1,
        land.cells.2,
        land.cells.3,
    ).map_err(ConversionError::external)?;
    let payload: JsonValue = serde_json::from_str(&payload_json).map_err(ConversionError::external)?;
    let cells = payload
        .get("cells")
        .and_then(JsonValue::as_array)
        .cloned()
        .unwrap_or_default();

    // `land_form_id` is a bare object id, but `by_form_key` indexes plugin-qualified FormKeys: resolve the plugin name once.
    let plugin_name =
        crate::source_read::plugin_name_for_handle(source_handle_id).map_err(ConversionError::external)?;

    let mut out = Vec::new();
    for cell in &cells {
        let x = cell.get("x").and_then(JsonValue::as_i64).unwrap_or(0) as i32;
        let y = cell.get("y").and_then(JsonValue::as_i64).unwrap_or(0) as i32;
        let Some(land_form_id) = cell.get("land_form_id").and_then(JsonValue::as_u64) else {
            continue;
        };
        let form_key = format!("{plugin_name}:{:06X}", (land_form_id as u32) & 0x00FF_FFFF);
        let record = plugin_handle_read_authoring_record_value_json(source_handle_id, &form_key).map_err(ConversionError::external)?;
        let Some(land_value) = record else { continue };
        out.push(land_record_to_json_contract(x, y, &land_value));
    }
    Ok(out)
}

fn zstring_bytes(s: &str) -> Vec<u8> {
    let mut b = s.as_bytes().to_vec();
    b.push(0);
    b
}

fn sub(sig: &str, data: Vec<u8>) -> ParsedSubrecord {
    ParsedSubrecord {
        signature: SmolStr::new(sig),
        data: Bytes::from(data),
        semantic_type: None,
    }
}

fn editor_id_of(record: &ParsedRecord) -> Option<String> {
    let subrecord = record
        .subrecords
        .iter()
        .find(|s| s.signature.as_str() == "EDID")?;
    let bytes = subrecord.data.as_ref();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).ok().map(str::to_owned)
}

const TOP_GROUP_TYPE: i32 = 0;

/// Synthesizes one `SFBK` record and appends the WRLD-side `BGSWorldSpaceOverlay_Component` by direct
/// `ParsedItem`/`ParsedRecord` manipulation. Subrecords are raw bytes: the `--authoring` view shows these fields as
/// `raw_hex` and their schema names are scope-ambiguous.
fn synthesize_sfbk_and_wrld_overlay(
    target_handle_id: u64,
    worldspace_editor_id: &str,
    fields: &SfbkFields,
    ids: &mut WindowIds,
    converter_ids: &mut ConverterIds,
) -> Result<u32, ConversionError> {
    let sfbk_eid = format!("OverlayBlock{worldspace_editor_id}");
    let anam = format!("Data\\Terrain\\{worldspace_editor_id}.btd");
    // FNAM content is unknown; only its length matters, so it is zero-filled.
    let fnam = vec![0u8; fields.fnam_len_bytes];

    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|_| ConversionError::InvalidData("plugin handle store poisoned".to_string()))?;
    let slot = store
        .get_mut(&target_handle_id)
        .ok_or_else(|| ConversionError::Missing(format!("unknown target plugin handle: {target_handle_id}")))?;

    let key = ConverterKey::new("SFBK", worldspace_editor_id.to_ascii_lowercase());
    let object_id = ids.take_keyed(converter_ids, &key).map_err(ConversionError::InvalidData)?;
    let local_index = slot.parsed.header.masters.len() as u32;
    let sfbk_form_id = (local_index << 24) | object_id;

    let subrecords = vec![
        sub("EDID", zstring_bytes(&sfbk_eid)),
        sub("ANAM", zstring_bytes(&anam)),
        sub(
            "DNAM",
            [fields.dnam.0.to_le_bytes(), fields.dnam.1.to_le_bytes()].concat(),
        ),
        sub(
            "ENAM",
            [fields.enam.0.to_le_bytes(), fields.enam.1.to_le_bytes()].concat(),
        ),
        sub("FNAM", fnam),
        sub("GNAM", vec![0u8]),
        sub("HNAM", 0i16.to_le_bytes().to_vec()),
        sub("INAM", vec![0u8]),
        sub("JNAM", vec![0u8]),
        sub("KNAM", vec![0u8]),
        sub("WHGT", f32::MIN.to_le_bytes().to_vec()), // -FLT_MAX = "no water"
        sub("NAM1", zstring_bytes("OverlayBlock")),
        sub("NAM2", [0i32.to_le_bytes(), 0i32.to_le_bytes()].concat()),
        sub(
            "NAM3",
            [
                (fields.dnam.0 as i32 - 1).to_le_bytes(),
                (fields.dnam.1 as i32 - 1).to_le_bytes(),
            ]
            .concat(),
        ),
        sub("NAM4", [0f32.to_le_bytes(), 0f32.to_le_bytes()].concat()),
    ];

    let sfbk_record = ParsedRecord {
        signature: SmolStr::new("SFBK"),
        form_id: sfbk_form_id,
        flags: 0,
        version_control: 0,
        form_version: Some(581), // Starfield's uniform record form version
        version2: Some(0),
        subrecords,
        raw_payload: None,
        parse_error: None,
    };

    let sfbk_top_idx = slot.parsed.root_items.iter().position(
        |item| matches!(item, ParsedItem::Group(g) if g.group_type == TOP_GROUP_TYPE && &g.label == b"SFBK"),
    );
    match sfbk_top_idx {
        Some(idx) => {
            if let ParsedItem::Group(g) = &mut slot.parsed.root_items[idx] {
                g.children.push(ParsedItem::Record(sfbk_record));
            }
        }
        None => {
            slot.parsed.root_items.push(ParsedItem::Group(ParsedGroup {
                label: *b"SFBK",
                group_type: TOP_GROUP_TYPE,
                tail: Bytes::new(),
                children: vec![ParsedItem::Record(sfbk_record)],
            }));
        }
    }

    let wrld_top = slot
        .parsed
        .root_items
        .iter_mut()
        .find_map(|item| match item {
            ParsedItem::Group(g) if g.group_type == TOP_GROUP_TYPE && &g.label == b"WRLD" => {
                Some(g)
            }
            _ => None,
        })
        .ok_or_else(|| ConversionError::InvalidData("target plugin has no WRLD top group".to_string()))?;

    let wrld_record = wrld_top
        .children
        .iter_mut()
        .find_map(|item| match item {
            ParsedItem::Record(r)
                if r.signature.as_str() == "WRLD"
                    && editor_id_of(r).as_deref() == Some(worldspace_editor_id) =>
            {
                Some(r)
            }
            _ => None,
        })
        .ok_or_else(|| ConversionError::Missing(format!("target WRLD '{worldspace_editor_id}' not found")))?;

    // Components follow the EditorID; the record's own BNAM comes later.
    let at = wrld_record.subrecords.iter().position(|s| s.signature.as_str() == "EDID").map_or(0, |edid| edid + 1);
    wrld_record.subrecords.splice(
        at..at,
        [
            sub("BFCB", zstring_bytes("BGSWorldSpaceOverlay_Component")),
            sub("SNAM", 0i32.to_le_bytes().to_vec()),
            sub("PNAM", 0i32.to_le_bytes().to_vec()),
            sub("BNAM", sfbk_form_id.to_le_bytes().to_vec()),
            sub("BFCE", Vec::new()),
        ],
    );

    Ok(sfbk_form_id)
}

fn parse_params(params: &JsonValue) -> Result<TerrainBtdParams, PhaseError> {
    let worldspace_editor_ids: Vec<String> = match (params.get("worldspace_editor_ids"), params.get("worldspace_editor_id")) {
        (Some(JsonValue::Array(ids)), _) => ids.iter().filter_map(JsonValue::as_str).map(str::to_string).collect(),
        (_, Some(JsonValue::String(id))) => vec![id.clone()],
        _ => Vec::new(),
    };
    if worldspace_editor_ids.is_empty() {
        return Err(PhaseError::BadParams("missing worldspace_editor_id".into()));
    }
    Ok(TerrainBtdParams { worldspace_editor_ids })
}

pub struct TerrainBtdWritePhase;

impl Phase for TerrainBtdWritePhase {
    fn name(&self) -> &'static str {
        "terrain_btd_write"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        let params = parse_params(ctx.params)?;
        let mut total = PhaseReport::default();
        let mut failed = Vec::new();
        for worldspace_editor_id in &params.worldspace_editor_ids {
            ctx.check_cancel()?;
            let report = match self.write_worldspace(ctx, worldspace_editor_id) {
                Ok(report) => report,
                Err(error) => {
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: self.name(),
                        level: LogLevel::Error,
                        message: format!("terrain_btd_write: worldspace '{worldspace_editor_id}' failed: {error}"),
                    });
                    failed.push(format!("{worldspace_editor_id}: {error}"));
                    continue;
                }
            };
            total.records_added += report.records_added;
            total.records_changed += report.records_changed;
            total.assets_written += report.assets_written;
            total.warnings += report.warnings;
        }
        if !failed.is_empty() {
            return Err(PhaseError::Internal(failed.join("; ")));
        }
        Ok(total)
    }
}

impl TerrainBtdWritePhase {
    fn write_worldspace(&self, ctx: &mut PhaseCtx<'_>, worldspace_editor_id: &str) -> Result<PhaseReport, PhaseError> {
        let source_handle_id = ctx.run.source_handle().ok_or_else(|| {
            PhaseError::Internal("terrain_btd_write requires a source plugin".into())
        })?;

        let lands = collect_source_land_records(source_handle_id, worldspace_editor_id)
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
        if lands.is_empty() {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Warn,
                message: format!(
                    "terrain_btd_write: worldspace '{}' has no LAND records; nothing to write",
                    worldspace_editor_id
                ),
            });
            return Ok(PhaseReport::default());
        }

        let reporter =
            ProgressReporter::new(self.name(), lands.len() as u32, ctx.run.event_tx.clone());
        reporter.set_item(worldspace_editor_id.to_string());

        let (mut input, build_report) =
            build_btd_input(&lands).map_err(|error| PhaseError::Internal(error.to_string()))?;
        reporter.inc(lands.len() as u32);
        reporter.finish();

        for detail in &build_report.dropped_detail {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Warn,
                message: format!("terrain_btd_write: {detail}"),
            });
        }

        let ltex_notes = {
            let source_plugin_name = crate::source_read::plugin_name_for_handle(source_handle_id)
                .map_err(|e| PhaseError::Internal(e.to_string()))?;
            let source_plugin = ctx.run.interner.intern(&source_plugin_name);
            let output_plugin_name = ctx.run.config.output_plugin_name.clone();
            let target_master_names = ctx.run.config.target_master_names.clone();
            let state = ctx.run.mapper_state.as_mut().ok_or_else(|| {
                PhaseError::Internal(
                    "terrain_btd_write: mapper_state not initialized; must run after translate"
                        .into(),
                )
            })?;
            let mapper = FormKeyMapper::from_state(state, &ctx.run.interner);
            remap_ltex_palette(
                &mut input.ltex_form_ids,
                source_plugin,
                &mapper,
                &output_plugin_name,
                &target_master_names,
            )
        };
        for note in &ltex_notes {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Warn,
                message: format!("terrain_btd_write: {note}"),
            });
        }

        let terrain_dir = ctx.mod_path.join("data").join("terrain");
        std::fs::create_dir_all(&terrain_dir).map_err(|e| PhaseError::Internal(e.to_string()))?;
        let out_path = terrain_dir.join(format!("{}.btd", worldspace_editor_id));

        let write_report = write_starfield_btd(&out_path, &input).map_err(PhaseError::Internal)?;
        let btd_bytes = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);

        let lod_dir = ctx.mod_path.join("data").join("lodsettings");
        std::fs::create_dir_all(&lod_dir).map_err(|e| PhaseError::Internal(e.to_string()))?;
        std::fs::write(
            lod_dir.join(format!("{}.lod", worldspace_editor_id)),
            starfield_lod_settings_for_btd(&write_report),
        )
        .map_err(|e| PhaseError::Internal(e.to_string()))?;

        let sfbk_fields = derive_sfbk_fields(&write_report);
        let target_handle_id = ctx.run.target_handle_id;
        let sfbk_result = WindowIds::new(
            target_handle_id,
            ctx.run.mapper_state.as_ref(),
            &ctx.run.config.output_plugin_name,
        )
        .map_err(ConversionError::InvalidData)
        .and_then(|mut ids| {
            let mut unrecorded = ConverterIds::shipped(&ctx.run.config.output_plugin_name);
            let converter_ids = match ctx.run.converter_ids_mut() {
                Some(converter_ids) => converter_ids,
                None => &mut unrecorded,
            };
            let result = synthesize_sfbk_and_wrld_overlay(
                target_handle_id,
                worldspace_editor_id,
                &sfbk_fields,
                &mut ids,
                converter_ids,
            );
            ids.claim_in(ctx.run.mapper_state.as_mut(), &ctx.run.interner);
            result
        });
        let (records_added, records_changed) = match &sfbk_result {
            Ok(_) => (1, 1),
            Err(error) => {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                    phase: self.name(),
                    level: LogLevel::Error,
                    message: format!(
                        "terrain_btd_write: SFBK/WRLD overlay synthesis failed for '{}': {error}",
                        worldspace_editor_id
                    ),
                });
                (0, 0)
            }
        };

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: self.name(),
            level: LogLevel::Info,
            message: format!(
                "terrain_btd_write: cells_written={} cells_defaulted={} layers_merged={} ltex_merges={} res={}x{} btd_bytes={btd_bytes}",
                build_report.cells_written,
                build_report.cells_defaulted,
                build_report.layers_merged,
                build_report.ltex_merges,
                write_report.res_x,
                write_report.res_y,
            ),
        });

        Ok(PhaseReport {
            records_added,
            records_changed,
            assets_written: 2,
            warnings: build_report.ltex_merges + build_report.cells_without_vhgt,
            ..PhaseReport::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vhgt_heights_from_authoring_matches_hand_computed_deltas() {
        let mut deltas = vec![vec![0i64; 33]; 33];
        deltas[0][0] = 3;
        deltas[0][1] = -2;
        deltas[1][0] = 5;
        let vhgt = serde_json::json!({"base": 100.0, "deltas": deltas});

        let heights = vhgt_heights_from_authoring(&vhgt).expect("decode");
        assert_eq!(heights.len(), 33 * 33);

        assert!((heights[0] - (100.0 + 3.0) * 8.0).abs() < 1e-4, "row0 col0");
        assert!((heights[1] - (100.0 + 1.0) * 8.0).abs() < 1e-4, "row0 col1");
        assert!(
            (heights[2] - (100.0 + 1.0) * 8.0).abs() < 1e-4,
            "row0 col2 (delta 0, holds)"
        );
        assert!(
            (heights[33] - (100.0 + 8.0) * 8.0).abs() < 1e-4,
            "row1 col0"
        );

        let deltas: Vec<Vec<i64>> = vec![vec![0i64; 33]; 10];
        let vhgt = serde_json::json!({"base": 0.0, "deltas": deltas});
        let err = vhgt_heights_from_authoring(&vhgt).expect_err("must reject").to_string();
        assert!(err.contains("33 rows"), "{err}");
    }

    #[test]
    fn catmull_rom_resample_has_no_seam_discontinuity_on_a_linear_ramp() {
        const BASE: f32 = 1000.0;
        const STEP: f32 = 8.0;
        let mut cells = Vec::new();
        for cy in 0..=1i32 {
            for cx in 0..=1i32 {
                let mut heights = vec![0f32; 33 * 33];
                for ly in 0..33usize {
                    for lx in 0..33usize {
                        let global_row = cy as usize * 32 + ly;
                        let global_col = cx as usize * 32 + lx;
                        heights[ly * 33 + lx] = BASE + STEP * (global_row + global_col) as f32;
                    }
                }
                cells.push((cx, cy, heights));
            }
        }
        let field = merge_land_cells(&cells).expect("merge");
        assert_eq!(field.width, 65);
        assert_eq!(field.height, 65);

        let analytic = |world_x: f64, world_y: f64| -> f32 {
            let gx = world_x / FO4_LAND_GRID_SPACING;
            let gy = world_y / FO4_LAND_GRID_SPACING;
            BASE + STEP * (gx + gy) as f32
        };

        for offset in [-64.0, -1.0, 0.0, 1.0, 64.0] {
            let wx = 4096.0 + offset;
            let wy = 2000.0;
            let sampled = field.sample_world(wx, wy);
            let expected = analytic(wx, wy);
            assert!(
                (sampled - expected).abs() < 1e-2,
                "seam sample at x={wx}: sampled={sampled} expected={expected}"
            );
        }

        let just_before = field.sample_world(4095.9, 2000.0);
        let just_after = field.sample_world(4096.1, 2000.0);
        assert!(
            (just_before - just_after).abs() < 0.1,
            "discontinuity at seam: {just_before} vs {just_after}"
        );
    }

    #[test]
    fn unslotted_layer_coverage_folds_into_the_nearest_slot() {
        let uniform = |a: f32| vec![a; QUAD_ALPHA_SAMPLES * QUAD_ALPHA_SAMPLES];
        let (a, b, c) = (0xA, 0xB, 0xC);
        let q = ResolvedQuadrant { base_ltex: Some(a), layers: vec![(b, uniform(0.5)), (c, uniform(0.5))] };
        let coverage = slot_coverage(&q, &[a, b], 0.5, 0.5);
        assert!((coverage[0] - 0.25).abs() < 1e-9 && (coverage[1] - 0.75).abs() < 1e-9, "{coverage:?}");
        assert_eq!(pack_slot_alphas(&coverage), 5);
        let base_only = ResolvedQuadrant { base_ltex: Some(a), layers: vec![] };
        assert_eq!(pack_slot_alphas(&slot_coverage(&base_only, &[b, a], 0.5, 0.5)), 7);
        assert_eq!(pack_slot_alphas(&[0.25, 0.25, 0.5]), (4 << 3) | 4);
    }

    #[test]
    fn derive_sfbk_fields_matches_newatlantis_worked_example() {
        let report = BtdWriteReport {
            res_x: 1792,
            res_y: 1792,
            height_min: 0.0,
            height_max: 260.502_04,
            cell_min_max: Vec::new(),
        };
        let fields = derive_sfbk_fields(&report);
        assert_eq!(fields.dnam, (14, 14));
        assert_eq!(fields.enam, (0.0, 260.502_04));
        assert_eq!(fields.fnam_len_bytes, 392);
    }

    #[test]
    fn lod_settings_match_vanilla_starfield_files() {
        let akila = starfield_lod_settings_bytes((-39, -80), (77, 76));
        assert_eq!(
            akila.to_vec(),
            [0xd9, 0xff, 0xff, 0xff, 0xb0, 0xff, 0xff, 0xff, 0xa0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        let fields: Vec<i32> =
            akila.chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(fields, [-39, -80, 160, 0, 0]);
        assert_eq!(starfield_lod_settings_bytes((-4, -3), (4, 4))[8], 8);
        let report = BtdWriteReport {
            res_x: 9 * 128,
            res_y: 9 * 128,
            height_min: 0.0,
            height_max: 1.0,
            cell_min_max: Vec::new(),
        };
        assert_eq!(starfield_lod_settings_for_btd(&report), starfield_lod_settings_bytes((-4, -4), (5, 5)));
        assert_eq!(starfield_lod_settings_for_btd(&report)[8], 16);
    }

    fn load_2x2_fixture() -> Vec<LandRecordJson> {
        let raw = include_str!("../test_fixtures/terrain_btd/land_cells_2x2.json");
        let doc: JsonValue = serde_json::from_str(raw).expect("fixture parses");
        let cells = doc
            .get("cells")
            .and_then(JsonValue::as_array)
            .expect("cells array");
        cells
            .iter()
            .map(|c| LandRecordJson {
                cell_x: c.get("cell_x").and_then(JsonValue::as_i64).unwrap() as i32,
                cell_y: c.get("cell_y").and_then(JsonValue::as_i64).unwrap() as i32,
                value: serde_json::json!({"vhgt": c["vhgt"], "quadrants": c["quadrants"]}),
            })
            .collect()
    }

    #[test]
    fn build_btd_input_ramp_fixture_heights_and_monotone_alpha_and_frame() {
        let lands = load_2x2_fixture();
        let (input, report) = build_btd_input(&lands).expect("build_btd_input");

        assert_eq!(input.cells_x, 4);
        assert_eq!(input.cells_y, 4);
        assert!(report.cells_written > 0);

        let cell00 = input
            .cells
            .iter()
            .find(|c| c.cell_x == 0 && c.cell_y == 0)
            .expect("SF cell (0,0) present");
        let expected_origin_m = 1000.0 * FO4_TO_SF_SPATIAL as f32;
        assert!(
            (cell00.heights[0] - expected_origin_m).abs() < 0.05,
            "origin height: got {} expected {expected_origin_m}",
            cell00.heights[0]
        );

        let far_cell = input.cells.iter().find(|c| c.cell_x == 1 && c.cell_y == 1);
        let far_cell = far_cell.expect("SF cell (1,1) present in the [-2,1] grid");
        let world_fo4_units = 100.0 / FO4_TO_SF_SPATIAL;
        let g = world_fo4_units / FO4_LAND_GRID_SPACING;
        let expected_far_world = 1000.0 + 8.0 * (g + g);
        let expected_far_m = (expected_far_world * FO4_TO_SF_SPATIAL) as f32;
        assert!(
            (far_cell.heights[0] - expected_far_m).abs() < 0.05,
            "far cell (1,1) sample(0,0) height: got {} expected {expected_far_m}",
            far_cell.heights[0]
        );

        // Sample only inside the source quadrant's footprint: past it an SF quadrant crosses into a neighbouring FO4 quadrant with no layer.
        let fo4_quadrant_span_samples =
            (2048.0 * FO4_TO_SF_SPATIAL / SF_SAMPLE_SPACING_M).floor() as usize;
        let mut prev = -1i32;
        let mut saw_increase = false;
        for sx in 0..fo4_quadrant_span_samples.min(64) {
            let word = cell00.quad_alphas[10 * SF_CELL_SAMPLES + sx];
            let group0 = (word & 0x7) as i32;
            if group0 < prev {
                panic!("alpha group0 decreased at sx={sx}: {group0} < {prev}");
            }
            if group0 > prev && prev >= 0 {
                saw_increase = true;
            }
            prev = group0;
        }
        assert!(
            saw_increase,
            "expected a monotone increase across the gradient"
        );

        let err = match build_btd_input(&[]) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("must reject empty input"),
        };
        assert!(err.contains("no LAND cells"), "{err}");
    }

    #[test]
    fn land_without_vhgt_keeps_its_layers_and_counts_a_warning() {
        let mut lands = load_2x2_fixture();
        let no_vhgt = serde_json::json!({
            "form_id": "263FE0",
            "fields": [
                {"Flags": ["HasLayers", "Unknown4"]},
                {"ATXT": {"Texture": {"reference": {"plugin": "Fallout4_SF.esm", "object_id": "14D270"}}}},
                {"AlphaLayerData": [{"AlphaLayerDataOpacity": 1.0}, {"AlphaLayerDataPosition": 1, "AlphaLayerDataOpacity": 1.0}]}
            ]
        });
        lands.push(land_record_to_json_contract(2, 0, &no_vhgt));

        let (input, report) = build_btd_input(&lands).expect("a LAND without VHGT must not abort the worldspace");
        assert_eq!(report.cells_without_vhgt, 1);
        assert!(report.dropped_detail.iter().any(|d| d.contains("cell (2, 0) LAND has no VHGT")), "{:?}", report.dropped_detail);
        assert!(input.ltex_form_ids.contains(&0x14D270), "the VHGT-less cell's ATXT layer is kept");

        let malformed = LandRecordJson { cell_x: 3, cell_y: 0, value: serde_json::json!({"vhgt": {"deltas": []}, "quadrants": []}) };
        lands.push(malformed);
        let err = build_btd_input(&lands).err().expect("a present but malformed VHGT still fails").to_string();
        assert!(err.contains("cell (3, 0) VHGT: VHGT.base missing"), "{err}");
    }

    #[test]
    fn remap_ltex_palette_resolves_mapped_ids_and_zeroes_the_rest() {
        use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions, MapperState};
        use conv_legacy_model::sym::StringInterner;

        let interner = StringInterner::new();
        let source_plugin = interner.intern("Fallout4.esm");
        let output_plugin_name = "Fallout4_SF.esm".to_string();
        let target_master_names = vec!["Starfield.esm".to_string()];

        let mut state = MapperState::new(
            std::iter::empty(),
            MapperOptions {
                output_plugin_name: output_plugin_name.clone(),
                target_master_names: target_master_names.clone(),
                ..Default::default()
            },
        );
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        mapper.add_mapping(
            FormKey {
                local: 0x00_2000,
                plugin: source_plugin,
            },
            FormKey {
                local: 0x00_0801,
                plugin: interner.intern(&output_plugin_name),
            },
        );
        mapper.add_mapping(
            FormKey {
                local: 0x00_3000,
                plugin: source_plugin,
            },
            FormKey {
                local: 0x01_1EAB,
                plugin: interner.intern("Starfield.esm"),
            },
        );

        let mut palette = vec![0x00_2000u32, 0x00_3000, 0x00_9999];
        let notes = remap_ltex_palette(
            &mut palette,
            source_plugin,
            &mapper,
            &output_plugin_name,
            &target_master_names,
        );

        assert_eq!(palette, vec![0x0100_0801, 0x0001_1EAB, 0]);
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].contains("0X009999") || notes[0].contains("0x009999"),
            "{notes:?}"
        );
    }

    #[test]
    fn land_record_to_json_contract_parses_live_btxt_atxt_vtxt_shape() {
        let record = serde_json::json!({
            "form_id": "000500",
            "form_version": 131,
            "fields": [
                {"BTXT": {"Texture": {"reference": {"plugin": "Fallout4.esm", "object_id": "002000"}}, "Layer": -1}},
                {"ATXT": {"Texture": {"reference": {"plugin": "Fallout4.esm", "object_id": "003000"}}}},
                {"AlphaLayerData": [{"AlphaLayerDataPosition": 5, "AlphaLayerDataOpacity": 0.5}]}
            ]
        });
        let land = land_record_to_json_contract(0, 0, &record);
        let quadrants = land
            .value
            .get("quadrants")
            .and_then(JsonValue::as_array)
            .unwrap();
        assert_eq!(quadrants[0]["base_ltex"], serde_json::json!(0x2000));
        let layers = quadrants[0]["layers"].as_array().unwrap();
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0]["ltex"], serde_json::json!(0x3000));
        let alpha = layers[0]["alpha"].as_array().unwrap();
        assert_eq!(alpha.len(), QUAD_ALPHA_SAMPLES * QUAD_ALPHA_SAMPLES);
        assert!((alpha[5].as_f64().unwrap() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn phase_run_writes_btd_and_reports_cells_written() {
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_close_native, plugin_handle_new_native,
        };
        use std::sync::atomic::AtomicBool;

        let source = plugin_handle_new_native("Fallout4.esm", Some("fo4")).unwrap();
        let target = plugin_handle_new_native("Fallout4_SF.esm", Some("starfield")).unwrap();

        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&source).unwrap();
            let mut cell_children = Vec::new();
            for (cell_x, cell_y, ltex_hex) in [
                (0i32, 0i32, "00001000"),
                (1, 0, "00001000"),
                (0, 1, "00001000"),
                (1, 1, "00001000"),
            ] {
                let form_id = 0x0000_0100u32 + ((cell_x + 1) as u32) * 0x10 + (cell_y + 1) as u32;
                let land_form_id = form_id + 0x1000;
                let xclc = [cell_x.to_le_bytes(), cell_y.to_le_bytes()].concat();
                let cell_record = ParsedItem::Record(ParsedRecord {
                    signature: SmolStr::new("CELL"),
                    form_id,
                    flags: 0,
                    version_control: 0,
                    form_version: Some(131),
                    version2: Some(0),
                    subrecords: vec![sub("XCLC", xclc)],
                    raw_payload: None,
                    parse_error: None,
                });
                let mut deltas = vec![vec![0i64; 33]; 33];
                deltas[0][0] = 1;
                let vhgt_bytes = {
                    let mut raw = Vec::new();
                    raw.extend_from_slice(&100.0f32.to_le_bytes());
                    for row in &deltas {
                        for v in row {
                            raw.push(*v as i8 as u8);
                        }
                    }
                    raw.extend_from_slice(&[0, 0, 0]);
                    raw
                };
                let land_record = ParsedItem::Record(ParsedRecord {
                    signature: SmolStr::new("LAND"),
                    form_id: land_form_id,
                    flags: 0,
                    version_control: 0,
                    form_version: Some(131),
                    version2: Some(0),
                    subrecords: vec![sub("VHGT", vhgt_bytes)],
                    raw_payload: None,
                    parse_error: None,
                });
                let cell_child_group = ParsedItem::Group(ParsedGroup {
                    label: form_id.to_le_bytes(),
                    group_type: 6, // cell children
                    tail: Bytes::new(),
                    children: vec![land_record],
                });
                let _ = ltex_hex;
                // Exterior cells must not be direct children of the world-children group: `direct_world_persistent_cell_id` treats the
                // first direct CELL as the persistent cell and excludes it from terrain collection.
                let exterior_block = ParsedItem::Group(ParsedGroup {
                    label: [0, 0, 0, 0],
                    group_type: 4,
                    tail: Bytes::new(),
                    children: vec![cell_record, cell_child_group],
                });
                cell_children.push(exterior_block);
            }
            let wrld_record = ParsedItem::Record(ParsedRecord {
                signature: SmolStr::new("WRLD"),
                form_id: 0x0000_0050,
                flags: 0,
                version_control: 0,
                form_version: Some(131),
                version2: Some(0),
                subrecords: vec![sub("EDID", zstring_bytes("TestWorld"))],
                raw_payload: None,
                parse_error: None,
            });
            let world_children = ParsedItem::Group(ParsedGroup {
                label: 0x0000_0050u32.to_le_bytes(),
                group_type: 1, // world children
                tail: Bytes::new(),
                children: cell_children,
            });
            slot.parsed.root_items = vec![ParsedItem::Group(ParsedGroup {
                label: *b"WRLD",
                group_type: TOP_GROUP_TYPE,
                tail: Bytes::new(),
                children: vec![wrld_record, world_children],
            })];
        }
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&target).unwrap();
            let wrld_record = ParsedItem::Record(ParsedRecord {
                signature: SmolStr::new("WRLD"),
                form_id: 0x0000_0050,
                flags: 0,
                version_control: 0,
                form_version: Some(581),
                version2: Some(0),
                subrecords: vec![sub("EDID", zstring_bytes("TestWorld"))],
                raw_payload: None,
                parse_error: None,
            });
            slot.parsed.root_items = vec![ParsedItem::Group(ParsedGroup {
                label: *b"WRLD",
                group_type: TOP_GROUP_TYPE,
                tail: Bytes::new(),
                children: vec![wrld_record],
            })];
        }

        let owned = create_run(RunParams {
            source: Game::Fo4,
            target: Game::Starfield,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Fallout4_SF.esm".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let tmp = tempfile::tempdir().unwrap();
        let mod_path = tmp.path().to_path_buf();
        let params =
            serde_json::json!({"worldspace_editor_id": "TestWorld"});

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            // The phase resolves its LTEX palette through the mapper, so it only runs after `translate` has seeded `mapper_state`.
            run.mapper_state = Some(conv_legacy_model::formkey_mapper::MapperState::new(
                std::iter::empty(),
                conv_legacy_model::formkey_mapper::MapperOptions {
                    output_plugin_name: "Fallout4_SF.esm".into(),
                    target_master_names: vec!["Starfield.esm".into()],
                    ..Default::default()
                },
            ));
            let cancel = AtomicBool::new(false);
            let source_dir = mod_path.clone();
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_path,
                source_extracted_dir: &source_dir,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            TerrainBtdWritePhase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 2);
        assert!(mod_path.join("data/terrain/TestWorld.btd").is_file());
        assert_eq!(source_vfs::read(mod_path.join("data/lodsettings/TestWorld.lod")).unwrap().len(), 20);

        drop(owned);
        plugin_handle_close_native(source);
        plugin_handle_close_native(target);
    }
}
