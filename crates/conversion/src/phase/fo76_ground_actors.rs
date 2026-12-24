//! FO76 terrain has a height sample every 32 units; the converted LAND has one every 128, smoothed, so it cannot follow small dips.
//! An actor FO76 placed on the ground in one ends up under the LAND surface and falls through the world. This pass lifts every such
//! exterior actor onto the LAND and keeps its height above the ground.

use bytes::Bytes;
use rustc_hash::FxHashMap;
use serde::Deserialize;

use esp_authoring_core::plugin_runtime::{
    ParsedItem, ParsedRecord, ParsedSubrecord, effective_subrecords_for_record, plugin_handle_store_ref,
};
use terrain_native::btd::BtdFile;
use terrain_native::land_encode::{EncodedVhgt, decode_vhgt_heights};

use crate::game::Game;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

const CELL_UNITS: f32 = 4096.0;
const LAND_SPACING: f32 = 128.0;
const LAND_SIDE: usize = 33;
const BTD_SIDE: usize = 128;
const BTD_SPACING: f32 = 32.0;
/// An actor this close to the FO76 ground, above or below, stood on it.
const GROUND_TOLERANCE: f32 = 16.0;

#[derive(Deserialize)]
struct WorldParams {
    world: String,
    btd_path: String,
}

#[derive(Deserialize)]
struct Params {
    #[serde(default)]
    worlds: Vec<WorldParams>,
}

pub struct Fo76GroundActorsPhase;

impl Phase for Fo76GroundActorsPhase {
    fn name(&self) -> &'static str {
        "fo76_ground_actors"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        if ctx.run.source != Game::Fo76 || ctx.run.target != Game::Fo4 {
            return Ok(PhaseReport::default());
        }
        let params: Params = serde_json::from_value(ctx.params.clone())
            .map_err(|e| PhaseError::BadParams(format!("fo76_ground_actors params: {e}")))?;
        let started = std::time::Instant::now();
        let mut changed = 0u32;
        for world in &params.worlds {
            ctx.check_cancel()?;
            let message = lift_world(ctx.run.target_handle_id, world, &mut changed)?;
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: self.name(), level: LogLevel::Info, message });
        }
        Ok(PhaseReport {
            records_changed: changed,
            elapsed_ms: started.elapsed().as_millis() as u64,
            ..PhaseReport::default()
        })
    }
}

fn lift_world(target_handle_id: u64, world: &WorldParams, changed: &mut u32) -> Result<String, PhaseError> {
    let scan = {
        let store = plugin_handle_store_ref()
            .lock()
            .map_err(|_| PhaseError::Internal("plugin handle store poisoned".into()))?;
        let target = store
            .get(&target_handle_id)
            .ok_or_else(|| PhaseError::BadParams(format!("unknown target handle: {target_handle_id}")))?;
        scan_world(&target.parsed.root_items, &world.world)
    };
    let mut btd = BtdGround::open(&world.btd_path)?;
    let (lifts, buried) = plan_lifts(&scan, |x, y| btd.ground_z(x, y));
    let summary = format!(
        "fo76_ground_actors: {}: lifted {} of {} actors buried under the LAND ({} exterior actors){}",
        world.world,
        lifts.len(),
        buried,
        scan.actors.len(),
        lifts
            .iter()
            .max_by(|a, b| (a.2 - a.1).total_cmp(&(b.2 - b.1)))
            .map(|(id, old, new)| format!(", largest {id:08X} +{:.1}", new - old))
            .unwrap_or_default()
    );
    if lifts.is_empty() {
        return Ok(summary);
    }
    let patches: FxHashMap<u32, f32> = lifts.iter().map(|&(id, _, new)| (id, new)).collect();

    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|_| PhaseError::Internal("plugin handle store poisoned".into()))?;
    let target = store
        .get_mut(&target_handle_id)
        .ok_or_else(|| PhaseError::BadParams(format!("unknown target handle: {target_handle_id}")))?;
    walk_all_mut(&mut target.parsed.root_items, &mut |record| {
        let Some(&z) = patches.get(&record.form_id) else { return };
        if record.signature.as_str() != "ACHR" {
            return;
        }
        if record.subrecords.is_empty() {
            record.subrecords = effective_subrecords_for_record(record).into_owned();
        }
        record.raw_payload = None;
        if let Some(data) = record.subrecords.iter_mut().find(|s| s.signature.as_str() == "DATA") {
            let mut bytes = data.data.to_vec();
            bytes[8..12].copy_from_slice(&z.to_le_bytes());
            data.data = Bytes::from(bytes);
            *changed += 1;
        }
    });
    target.clear_record_count_cache();
    target.invalidate_sections();
    Ok(summary)
}

#[derive(Default)]
struct WorldScan {
    /// VHGT of each exterior cell, by grid.
    lands: FxHashMap<(i32, i32), Bytes>,
    actors: Vec<(u32, [f32; 3])>,
}

fn sub<'a>(subrecords: &'a [ParsedSubrecord], sig: &str) -> Option<&'a Bytes> {
    subrecords.iter().find(|s| s.signature.as_str() == sig).map(|s| &s.data)
}

fn le_i32(data: &[u8], offset: usize) -> Option<i32> {
    Some(i32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?))
}

fn le_f32(data: &[u8], offset: usize) -> Option<f32> {
    Some(f32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?))
}

fn scan_world(items: &[ParsedItem], world: &str) -> WorldScan {
    let mut scan = WorldScan::default();
    for item in items {
        let ParsedItem::Group(top) = item else { continue };
        if top.group_type != 0 || &top.label != b"WRLD" {
            continue;
        }
        let mut world_id = None;
        for child in &top.children {
            match child {
                ParsedItem::Record(record) => {
                    let subs = effective_subrecords_for_record(record);
                    let eid = sub(&subs, "EDID").map(|d| d.split(|&b| b == 0).next().unwrap_or_default());
                    if eid.is_some_and(|eid| eid.eq_ignore_ascii_case(world.as_bytes())) {
                        world_id = Some(record.form_id);
                    }
                }
                ParsedItem::Group(children)
                    if children.group_type == 1 && Some(u32::from_le_bytes(children.label)) == world_id =>
                {
                    let mut grids = FxHashMap::default();
                    scan_cells(&children.children, None, &mut grids, &mut scan);
                }
                ParsedItem::Group(_) => {}
            }
        }
    }
    scan
}

/// `cell` is the cell whose children group (type 6, 8 or 9: the label is the cell's form id) holds `items`.
fn scan_cells(items: &[ParsedItem], cell: Option<u32>, grids: &mut FxHashMap<u32, (i32, i32)>, scan: &mut WorldScan) {
    for item in items {
        match item {
            ParsedItem::Group(group) => {
                let cell = if matches!(group.group_type, 6 | 8 | 9) { Some(u32::from_le_bytes(group.label)) } else { cell };
                scan_cells(&group.children, cell, grids, scan);
            }
            ParsedItem::Record(record) => {
                let subs = effective_subrecords_for_record(record);
                match record.signature.as_str() {
                    "CELL" => {
                        if let Some(xclc) = sub(&subs, "XCLC")
                            && let (Some(x), Some(y)) = (le_i32(xclc, 0), le_i32(xclc, 4))
                        {
                            grids.insert(record.form_id, (x, y));
                        }
                    }
                    "LAND" => {
                        if let (Some(grid), Some(vhgt)) = (cell.and_then(|id| grids.get(&id)), sub(&subs, "VHGT")) {
                            scan.lands.entry(*grid).or_insert_with(|| vhgt.clone());
                        }
                    }
                    "ACHR" => {
                        if let Some(data) = sub(&subs, "DATA")
                            && let (Some(x), Some(y), Some(z)) = (le_f32(data, 0), le_f32(data, 4), le_f32(data, 8))
                        {
                            scan.actors.push((record.form_id, [x, y, z]));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn walk_all_mut(items: &mut [ParsedItem], f: &mut impl FnMut(&mut ParsedRecord)) {
    for item in items {
        match item {
            ParsedItem::Record(r) => f(r),
            ParsedItem::Group(g) => walk_all_mut(&mut g.children, f),
        }
    }
}

/// `(form id, old z, new z)` of every buried actor that stood on the FO76 ground, and how many actors are
/// buried. `ground_z` is asked in BTD-cell order so it only has to decode each BTD cell once.
fn plan_lifts(scan: &WorldScan, mut ground_z: impl FnMut(f32, f32) -> Option<f32>) -> (Vec<(u32, f32, f32)>, usize) {
    let mut buried: Vec<(u32, [f32; 3], f32)> = scan
        .actors
        .iter()
        .filter_map(|&(id, [x, y, z])| {
            let grid = ((x / CELL_UNITS).floor() as i32, (y / CELL_UNITS).floor() as i32);
            let raw = scan.lands.get(&grid)?.to_vec();
            let heights = decode_vhgt_heights(&EncodedVhgt { offset: 0.0, raw }).ok()?;
            let land = land_surface_z(&heights, x - grid.0 as f32 * CELL_UNITS, y - grid.1 as f32 * CELL_UNITS);
            (z < land).then_some((id, [x, y, z], land))
        })
        .collect();
    buried.sort_by_key(|&(id, [x, y, _], _)| (btd_cell_and_sample(x, y).0, id));
    let count = buried.len();
    let mut lifts = Vec::new();
    for (id, [x, y, z], land) in buried {
        if let Some(new_z) = ground_z(x, y).and_then(|ground| lifted_z(z, ground, land)) {
            lifts.push((id, z, new_z));
        }
    }
    (lifts, count)
}

/// The new Z of an actor at `actor_z` that is under the LAND, if it stood on the FO76 ground: on the LAND,
/// as high above it as it was above the ground.
fn lifted_z(actor_z: f32, ground_z: f32, land_z: f32) -> Option<f32> {
    let clearance = actor_z - ground_z;
    (actor_z < land_z && clearance.abs() <= GROUND_TOLERANCE).then(|| land_z + clearance.max(0.0))
}

/// LAND height at a point of its cell. The engine splits each 128-unit quad along one of its diagonals;
/// the higher of the two splits is never under the real surface.
fn land_surface_z(heights: &[f32], local_x: f32, local_y: f32) -> f32 {
    let (fx, fy) = (local_x / LAND_SPACING, local_y / LAND_SPACING);
    let (c, r) = ((fx.max(0.0) as usize).min(LAND_SIDE - 2), (fy.max(0.0) as usize).min(LAND_SIDE - 2));
    let (tx, ty) = ((fx - c as f32).clamp(0.0, 1.0), (fy - r as f32).clamp(0.0, 1.0));
    let h = |dc: usize, dr: usize| heights[(r + dr) * LAND_SIDE + c + dc];
    let (h00, h10, h01, h11) = (h(0, 0), h(1, 0), h(0, 1), h(1, 1));
    let rising = if tx >= ty {
        h00 + tx * (h10 - h00) + ty * (h11 - h10)
    } else {
        h00 + ty * (h01 - h00) + tx * (h11 - h01)
    };
    let falling = if tx + ty <= 1.0 {
        h00 + tx * (h10 - h00) + ty * (h01 - h00)
    } else {
        h11 + (1.0 - tx) * (h01 - h11) + (1.0 - ty) * (h10 - h11)
    };
    rising.max(falling)
}

/// BTD cell (x, y) covers world [x*4096-2048, x*4096+2048) per axis; the sample position is in 32-unit steps.
fn btd_cell_and_sample(x: f32, y: f32) -> ((i32, i32), f32, f32) {
    let half = CELL_UNITS / 2.0;
    let (cx, cy) = (((x + half) / CELL_UNITS).floor() as i32, ((y + half) / CELL_UNITS).floor() as i32);
    let origin = |c: i32| c as f32 * CELL_UNITS - half;
    ((cx, cy), (x - origin(cx)) / BTD_SPACING, (y - origin(cy)) / BTD_SPACING)
}

struct BtdGround {
    btd: BtdFile,
    height_min: f32,
    height_scale: f32,
    cell: Option<((i32, i32), Option<Vec<u16>>)>,
}

impl BtdGround {
    fn open(path: &str) -> Result<Self, PhaseError> {
        let btd = BtdFile::open(path).map_err(|e| PhaseError::Internal(format!("fo76_ground_actors: open {path}: {e}")))?;
        let header = btd.header();
        let (height_min, height_scale) =
            (header.world_height_min, (header.world_height_max - header.world_height_min) / f32::from(u16::MAX));
        Ok(Self { btd, height_min, height_scale, cell: None })
    }

    /// FO76 ground height at a world point, bilinear over the BTD's full-detail samples.
    fn ground_z(&mut self, x: f32, y: f32) -> Option<f32> {
        let (cell, fx, fy) = btd_cell_and_sample(x, y);
        if self.cell.as_ref().is_none_or(|(cached, _)| *cached != cell) {
            let samples = self.btd.cell_height_map_u16(cell.0, cell.1, 0).ok().filter(|s| s.len() == BTD_SIDE * BTD_SIDE);
            self.cell = Some((cell, samples));
        }
        let samples = self.cell.as_ref()?.1.as_ref()?;
        Some(self.height_min + bilinear(samples, fx, fy) * self.height_scale)
    }
}

fn bilinear(samples: &[u16], fx: f32, fy: f32) -> f32 {
    let (c, r) = ((fx.max(0.0) as usize).min(BTD_SIDE - 2), (fy.max(0.0) as usize).min(BTD_SIDE - 2));
    let (tx, ty) = ((fx - c as f32).clamp(0.0, 1.0), (fy - r as f32).clamp(0.0, 1.0));
    let s = |dc: usize, dr: usize| f32::from(samples[(r + dr) * BTD_SIDE + c + dc]);
    (s(0, 0) * (1.0 - tx) + s(1, 0) * tx) * (1.0 - ty) + (s(0, 1) * (1.0 - tx) + s(1, 1) * tx) * ty
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_authoring_core::plugin_runtime::ParsedGroup;

    #[test]
    fn actors_above_the_land_or_off_the_fo76_ground_stay() {
        assert_eq!(lifted_z(4560.0, 4539.2, 4554.2), None);
        assert_eq!(lifted_z(4400.0, 4539.2, 4554.2), None);
        assert_eq!(lifted_z(4540.0, 4500.0, 4554.2), None);
    }

    fn heights(f: impl Fn(usize, usize) -> f32) -> Vec<f32> {
        (0..LAND_SIDE * LAND_SIDE).map(|i| f(i % LAND_SIDE, i / LAND_SIDE)).collect()
    }

    #[test]
    fn land_surface_follows_a_plane_and_rows_run_north() {
        let plane = heights(|col, row| 1000.0 + 8.0 * col as f32 + 16.0 * row as f32);
        let z = land_surface_z(&plane, 2177.8, 1697.1);
        assert!((z - (1000.0 + 8.0 * 2177.8 / 128.0 + 16.0 * 1697.1 / 128.0)).abs() < 1e-2, "{z}");
        assert_eq!(land_surface_z(&plane, 4096.0, 4096.0), 1000.0 + 8.0 * 32.0 + 16.0 * 32.0);
    }

    #[test]
    fn land_surface_takes_the_higher_diagonal_split() {
        let ridge = heights(|col, row| if (col, row) == (1, 1) { 64.0 } else { 0.0 });
        assert_eq!(land_surface_z(&ridge, 64.0, 64.0), 32.0);
        assert_eq!(land_surface_z(&ridge, 128.0, 128.0), 64.0);
        assert_eq!(land_surface_z(&ridge, 32.0, 96.0), 16.0);
        assert_eq!(land_surface_z(&ridge, 96.0, 96.0), 48.0);
    }

    fn record(signature: &str, form_id: u32, subs: &[(&str, Vec<u8>)]) -> ParsedItem {
        ParsedItem::Record(ParsedRecord {
            signature: signature.into(),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: None,
            subrecords: subs
                .iter()
                .map(|(sig, data)| ParsedSubrecord { signature: (*sig).into(), data: Bytes::from(data.clone()), semantic_type: None })
                .collect(),
            raw_payload: None,
            parse_error: None,
        })
    }

    fn group(group_type: i32, label: [u8; 4], children: Vec<ParsedItem>) -> ParsedItem {
        ParsedItem::Group(ParsedGroup { label, group_type, tail: Bytes::new(), children })
    }

    fn position(x: f32, y: f32, z: f32) -> Vec<u8> {
        [x, y, z, 0.0, 0.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn flat_vhgt(height: f32) -> Vec<u8> {
        let mut raw = (height / 8.0).to_le_bytes().to_vec();
        raw.resize(4 + LAND_SIDE * LAND_SIDE + 3, 0);
        raw
    }

    #[test]
    fn scan_reads_the_named_world_and_plan_lifts_only_buried_ground_actors() {
        let cell = 0x0800_0010u32;
        let grid: Vec<u8> = [-24i32, 14].iter().flat_map(|v| v.to_le_bytes()).chain([0, 0, 0, 0]).collect();
        let persistent = 0x0800_0001u32;
        let world_children = vec![
            record("CELL", persistent, &[]),
            group(6, persistent.to_le_bytes(), vec![group(8, persistent.to_le_bytes(), vec![
                record("ACHR", 0x0800_0100, &[("DATA", position(-96126.2, 59041.1, 4540.7))]),
            ])]),
            group(4, [0; 4], vec![group(5, [0; 4], vec![
                record("CELL", cell, &[("XCLC", grid)]),
                group(6, cell.to_le_bytes(), vec![group(9, cell.to_le_bytes(), vec![
                    record("LAND", 0x0800_0011, &[("VHGT", flat_vhgt(4552.0))]),
                    record("ACHR", 0x0800_0101, &[("DATA", position(-95709.9, 58588.7, 4400.0))]),
                    record("ACHR", 0x0800_0102, &[("DATA", position(-95000.0, 58000.0, 4560.0))]),
                ])]),
            ])]),
        ];
        let world = 0x0800_0002u32;
        let other = 0x0800_0003u32;
        let items = vec![group(0, *b"WRLD", vec![
            record("WRLD", world, &[("EDID", b"Appalachia\0".to_vec())]),
            group(1, world.to_le_bytes(), world_children.clone()),
            record("WRLD", other, &[("EDID", b"Other\0".to_vec())]),
            group(1, other.to_le_bytes(), world_children),
        ])];

        let scan = scan_world(&items, "appalachia");
        assert_eq!(scan.actors.len(), 3);
        assert_eq!(scan.lands.len(), 1);
        let (lifts, buried) = plan_lifts(&scan, |_, _| Some(4539.2));
        assert_eq!((lifts.len(), buried), (1, 2));
        let (id, old, new) = lifts[0];
        assert_eq!((id, old), (0x0800_0100, 4540.7));
        assert!((new - 4553.5).abs() < 1e-3, "{new}");
    }
}
