//! FO76 rivers scroll along per-cell flowmaps (`textures/water/flowmaps/<plugin>/<world>/flow.X.Y.dds`); FO4 scrolls a water type's noise layers along
//! its WATR wind directions. This pass gives each flowing cell and placed water plane a copy of its water type turned to the FO76 flow direction
//! (16 buckets), and points wet cells at the converted FO76 water type instead of the FO4 lake water.

use std::collections::BTreeMap;

use bytes::Bytes;
use rustc_hash::FxHashMap;

use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::FormKey;
use esp_authoring_core::plugin_runtime::{
    ParsedItem, ParsedRecord, ParsedSubrecord, effective_subrecords_for_record,
    insert_parsed_record_in_slot, plugin_handle_store_ref,
};

use crate::game::Game;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

const BUCKETS: u32 = 16;
const DNAM_WIND_DIRECTIONS: [usize; 3] = [128, 132, 136];
const CELL_UNITS: f32 = 4096.0;
const MIN_PIXEL_FLOW: f32 = 0.1;
const MIN_TILT_RADIANS: f32 = 0.03;
// shortcut: FO4's wind angle convention (0 = east, counter-clockwise, noise travels toward angle + 180)
// comes from one in-game screenshot, not the binary; if converted rivers run backwards, set this to 0.0.
const WIND_TO_TRAVEL_DEGREES: f32 = 180.0;

pub struct Fo76WaterFlowPhase;

impl Phase for Fo76WaterFlowPhase {
    fn name(&self) -> &'static str {
        "fo76_water_flow"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        if ctx.run.source != Game::Fo76 || ctx.run.target != Game::Fo4 {
            return Ok(PhaseReport::default());
        }
        let started = std::time::Instant::now();
        let report = run(ctx)?;
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: self.name(),
            level: LogLevel::Info,
            message: format!(
                "fo76_water_flow: {} water copies, {} activator copies, {} cells and {} placed planes repointed, {} flowmaps read",
                report.water_copies, report.activator_copies, report.cells, report.refs, report.flowmaps
            ),
        });
        Ok(PhaseReport {
            records_added: report.water_copies + report.activator_copies,
            records_changed: report.cells + report.refs,
            elapsed_ms: started.elapsed().as_millis() as u64,
            ..PhaseReport::default()
        })
    }
}

#[derive(Default)]
struct Report {
    water_copies: u32,
    activator_copies: u32,
    cells: u32,
    refs: u32,
    flowmaps: u32,
}

struct Flowmap {
    width: usize,
    height: usize,
    /// (east, north) per pixel; row 0 is the cell's north edge.
    flow: Vec<[f32; 2]>,
}

/// FO76 flowmaps are 32-bit BGRA: blue = east, green = north, 128 = still.
fn decode_flowmap(bytes: &[u8]) -> Option<Flowmap> {
    if bytes.len() < 128 || &bytes[..4] != b"DDS " {
        return None;
    }
    let u32_at = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let (height, width) = (u32_at(12) as usize, u32_at(16) as usize);
    let dx10 = &bytes[84..88] == b"DX10";
    if dx10 || u32_at(88) != 32 || u32_at(100) != 0x0000_FF00 || u32_at(104) != 0x0000_00FF {
        return None;
    }
    let pixels = bytes.get(128..128 + width * height * 4)?;
    let flow = pixels
        .chunks_exact(4)
        .map(|px| [f32::from(px[0]) / 127.5 - 1.0, f32::from(px[1]) / 127.5 - 1.0])
        .collect();
    Some(Flowmap { width, height, flow })
}

impl Flowmap {
    /// The cell's main flow direction (radians, 0 = east, counter-clockwise), when its moving pixels agree.
    fn cell_direction(&self) -> Option<f32> {
        let (mut sum, mut moving) = ([0.0f32; 2], 0usize);
        for v in &self.flow {
            if v[0].hypot(v[1]) >= MIN_PIXEL_FLOW {
                sum[0] += v[0];
                sum[1] += v[1];
                moving += 1;
            }
        }
        let coherent = moving > 0 && sum[0].hypot(sum[1]) / moving as f32 >= 0.25;
        (moving * 16 >= self.flow.len() && coherent).then(|| sum[1].atan2(sum[0]))
    }

    /// Flow at a point of the cell (`east`, `north` in 0..1), averaged over the 3x3 pixels around it.
    fn direction_at(&self, east: f32, north: f32) -> Option<f32> {
        let px = ((east * self.width as f32) as isize).clamp(0, self.width as isize - 1);
        let row = (((1.0 - north) * self.height as f32) as isize).clamp(0, self.height as isize - 1);
        let mut sum = [0.0f32; 2];
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (x, y) = (px + dx, row + dy);
                if x < 0 || y < 0 || x >= self.width as isize || y >= self.height as isize {
                    continue;
                }
                let v = self.flow[y as usize * self.width + x as usize];
                sum[0] += v[0];
                sum[1] += v[1];
            }
        }
        (sum[0].hypot(sum[1]) / 9.0 >= MIN_PIXEL_FLOW).then(|| sum[1].atan2(sum[0]))
    }
}

fn bucket(radians: f32) -> u32 {
    let step = 360.0 / BUCKETS as f32;
    ((radians.to_degrees() / step).round() as i32).rem_euclid(BUCKETS as i32) as u32
}

fn bucket_degrees(bucket: u32) -> f32 {
    bucket as f32 * 360.0 / BUCKETS as f32
}

/// Downhill direction of a plane placed with FO4 reference angles. The X/Y tilt is applied about world axes, so yaw does not move it.
fn downhill(rotation: [f32; 3]) -> Option<f32> {
    let [rx, ry, _] = rotation;
    if rx.abs().max(ry.abs()) < MIN_TILT_RADIANS {
        return None;
    }
    Some((ry.cos() * rx.sin()).atan2(-ry.sin()))
}

fn read_f32(data: &[u8], offset: usize) -> Option<f32> {
    Some(f32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?))
}

fn write_f32(data: &mut [u8], offset: usize, value: f32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// Turn a WATR's noise layers (keeping their spread) and its push current to travel toward `travel_degrees`.
fn turn_water(subrecords: &mut [ParsedSubrecord], travel_degrees: f32) {
    for sub in subrecords {
        let mut data = sub.data.to_vec();
        match sub.signature.as_str() {
            "DNAM" => {
                let Some(dirs) = DNAM_WIND_DIRECTIONS
                    .iter()
                    .map(|&o| read_f32(&data, o))
                    .collect::<Option<Vec<f32>>>()
                else {
                    continue;
                };
                let (s, c) = dirs.iter().fold((0.0f32, 0.0f32), |(s, c), d| {
                    (s + d.to_radians().sin(), c + d.to_radians().cos())
                });
                let mean = s.atan2(c).to_degrees();
                let wind = travel_degrees + WIND_TO_TRAVEL_DEGREES;
                for (&offset, dir) in DNAM_WIND_DIRECTIONS.iter().zip(dirs) {
                    write_f32(&mut data, offset, (dir - mean + wind).rem_euclid(360.0));
                }
            }
            "NAM0" => {
                let (Some(x), Some(y)) = (read_f32(&data, 0), read_f32(&data, 4)) else {
                    continue;
                };
                let speed = x.hypot(y);
                write_f32(&mut data, 0, speed * travel_degrees.to_radians().cos());
                write_f32(&mut data, 4, speed * travel_degrees.to_radians().sin());
            }
            _ => continue,
        }
        sub.data = Bytes::from(data);
    }
}

fn zstring(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

fn sub<'a>(subrecords: &'a [ParsedSubrecord], sig: &str) -> Option<&'a [u8]> {
    subrecords.iter().find(|s| s.signature.as_str() == sig).map(|s| &s.data[..])
}

fn form_id_of(data: Option<&[u8]>) -> Option<u32> {
    Some(u32::from_le_bytes(data?.get(..4)?.try_into().ok()?))
}

fn grid(subrecords: &[ParsedSubrecord]) -> Option<(i32, i32)> {
    let data = sub(subrecords, "XCLC")?;
    Some((
        i32::from_le_bytes(data.get(..4)?.try_into().ok()?),
        i32::from_le_bytes(data.get(4..8)?.try_into().ok()?),
    ))
}

/// Calls `f(world_editor_id, record)` for every record under a worldspace's children group.
fn walk_worlds<'a>(items: &'a [ParsedItem], f: &mut impl FnMut(&str, &'a ParsedRecord)) {
    for item in items {
        let ParsedItem::Group(top) = item else { continue };
        if top.group_type != 0 || &top.label != b"WRLD" {
            continue;
        }
        let mut worlds: FxHashMap<u32, String> = FxHashMap::default();
        for child in &top.children {
            match child {
                ParsedItem::Record(world) => {
                    let subs = effective_subrecords_for_record(world);
                    worlds.insert(world.form_id, sub(&subs, "EDID").map(zstring).unwrap_or_default());
                }
                ParsedItem::Group(children) if children.group_type == 1 => {
                    let world = worlds
                        .get(&u32::from_le_bytes(children.label))
                        .cloned()
                        .unwrap_or_default();
                    walk_all(&children.children, &mut |record| f(&world, record));
                }
                ParsedItem::Group(_) => {}
            }
        }
    }
}

fn walk_all<'a>(items: &'a [ParsedItem], f: &mut impl FnMut(&'a ParsedRecord)) {
    for item in items {
        match item {
            ParsedItem::Record(r) => f(r),
            ParsedItem::Group(g) => walk_all(&g.children, f),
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

fn world_defaults(items: &[ParsedItem]) -> FxHashMap<String, u32> {
    let mut defaults = FxHashMap::default();
    walk_all(items, &mut |record| {
        if record.signature.as_str() != "WRLD" {
            return;
        }
        let subs = effective_subrecords_for_record(record);
        if let (Some(eid), Some(water)) = (sub(&subs, "EDID"), form_id_of(sub(&subs, "NAM2"))) {
            defaults.insert(zstring(eid), water & 0x00FF_FFFF);
        }
    });
    defaults
}

struct PlacedWater {
    form_id: u32,
    activator: u32,
    world: String,
    position: [f32; 3],
    rotation: [f32; 3],
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Flowing {
    Water(u32),
    Activator(u32),
}

fn run(ctx: &mut PhaseCtx<'_>) -> Result<Report, PhaseError> {
    let target_handle_id = ctx.run.target_handle_id;
    let source_handle_id = ctx.run.source_handle_id;
    let extracted = ctx.source_extracted_dir.to_path_buf();
    let mut report = Report::default();
    if extracted.as_os_str().is_empty() {
        return Ok(report);
    }

    let store = plugin_handle_store_ref()
        .lock()
        .map_err(|_| PhaseError::Internal("plugin handle store poisoned".into()))?;
    let source = store
        .get(&source_handle_id)
        .ok_or_else(|| PhaseError::BadParams(format!("unknown source handle: {source_handle_id}")))?;
    let target = store
        .get(&target_handle_id)
        .ok_or_else(|| PhaseError::BadParams(format!("unknown target handle: {target_handle_id}")))?;
    let own_index = (target.parsed.header.masters.len() & 0xFF) as u32;
    let flowmap_dir = extracted
        .join("textures/water/flowmaps")
        .join(source.parsed.plugin_name.to_ascii_lowercase());

    let source_defaults = world_defaults(&source.parsed.root_items);
    let mut source_cell_water: FxHashMap<(String, i32, i32), u32> = FxHashMap::default();
    walk_worlds(&source.parsed.root_items, &mut |world, record| {
        if record.signature.as_str() != "CELL" {
            return;
        }
        let subs = effective_subrecords_for_record(record);
        let Some((x, y)) = grid(&subs) else { return };
        let water = form_id_of(sub(&subs, "XCWT"))
            .map(|id| id & 0x00FF_FFFF)
            .or_else(|| source_defaults.get(world).copied());
        if let Some(water) = water {
            source_cell_water.insert((world.to_owned(), x, y), water);
        }
    });

    let mut waters: FxHashMap<u32, ParsedRecord> = FxHashMap::default();
    let mut activators: FxHashMap<u32, (ParsedRecord, u32)> = FxHashMap::default();
    walk_all(&target.parsed.root_items, &mut |record| {
        if record.form_id >> 24 != own_index {
            return;
        }
        let object_id = record.form_id & 0x00FF_FFFF;
        match record.signature.as_str() {
            "WATR" => {
                let mut copy = record.clone();
                copy.subrecords = effective_subrecords_for_record(record).into_owned();
                copy.raw_payload = None;
                waters.insert(object_id, copy);
            }
            "ACTI" => {
                let subs = effective_subrecords_for_record(record);
                if let Some(water) = form_id_of(sub(&subs, "WNAM")).filter(|id| id >> 24 == own_index) {
                    let mut copy = record.clone();
                    copy.subrecords = subs.into_owned();
                    copy.raw_payload = None;
                    activators.insert(object_id, (copy, water & 0x00FF_FFFF));
                }
            }
            _ => {}
        }
    });
    activators.retain(|_, (_, water)| waters.contains_key(water));

    let mut cells: Vec<(u32, String, i32, i32)> = Vec::new();
    let mut planes: Vec<PlacedWater> = Vec::new();
    walk_worlds(&target.parsed.root_items, &mut |world, record| match record.signature.as_str() {
        "CELL" => {
            let subs = effective_subrecords_for_record(record);
            if let (Some((x, y)), Some(_)) = (grid(&subs), sub(&subs, "XCWT")) {
                cells.push((record.form_id, world.to_owned(), x, y));
            }
        }
        "REFR" => {
            let subs = effective_subrecords_for_record(record);
            let Some(base) = form_id_of(sub(&subs, "NAME")) else { return };
            if base >> 24 != own_index || !activators.contains_key(&(base & 0x00FF_FFFF)) {
                return;
            }
            let Some(data) = sub(&subs, "DATA") else { return };
            let floats: Option<Vec<f32>> = (0..6).map(|i| read_f32(data, i * 4)).collect();
            let Some(f) = floats else { return };
            planes.push(PlacedWater {
                form_id: record.form_id,
                activator: base & 0x00FF_FFFF,
                world: world.to_owned(),
                position: [f[0], f[1], f[2]],
                rotation: [f[3], f[4], f[5]],
            });
        }
        _ => {}
    });
    drop(store);
    ctx.check_cancel()?;

    let plane_cell = |plane: &PlacedWater| {
        let (x, y) = (plane.position[0] / CELL_UNITS, plane.position[1] / CELL_UNITS);
        let (cx, cy) = (x.floor() as i32, y.floor() as i32);
        ((plane.world.clone(), cx, cy), x - cx as f32, y - cy as f32)
    };
    let mut flowmaps: FxHashMap<(String, i32, i32), Flowmap> = FxHashMap::default();
    let tiles = cells
        .iter()
        .map(|(_, world, x, y)| (world.clone(), *x, *y))
        .chain(planes.iter().map(|plane| plane_cell(plane).0));
    for key in tiles {
        if flowmaps.contains_key(&key) {
            continue;
        }
        let path = flowmap_dir
            .join(key.0.to_ascii_lowercase())
            .join(format!("flow.{}.{}.dds", key.1, key.2));
        if let Some(map) = source_vfs::read(&path).ok().and_then(|bytes| decode_flowmap(&bytes)) {
            flowmaps.insert(key, map);
        }
    }
    report.flowmaps = flowmaps.len() as u32;

    let mut cell_patches: FxHashMap<u32, (u32, Option<u32>)> = FxHashMap::default();
    for (form_id, world, x, y) in cells {
        let key = (world, x, y);
        let Some(&water) = source_cell_water.get(&key) else { continue };
        if waters.contains_key(&water) {
            let direction = flowmaps.get(&key).and_then(Flowmap::cell_direction);
            cell_patches.insert(form_id, (water, direction.map(bucket)));
        }
    }
    let mut ref_patches: FxHashMap<u32, (u32, u32)> = FxHashMap::default();
    for plane in &planes {
        let (key, east, north) = plane_cell(plane);
        let direction = flowmaps
            .get(&key)
            .and_then(|map| map.direction_at(east, north))
            .or_else(|| downhill(plane.rotation));
        if let Some(direction) = direction {
            ref_patches.insert(plane.form_id, (plane.activator, bucket(direction)));
        }
    }

    let mut wanted: BTreeMap<(Flowing, u32), u32> = BTreeMap::new();
    for &(water, b) in cell_patches.values() {
        if let Some(b) = b {
            wanted.insert((Flowing::Water(water), b), 0);
        }
    }
    for &(activator, b) in ref_patches.values() {
        wanted.insert((Flowing::Water(activators[&activator].1), b), 0);
        wanted.insert((Flowing::Activator(activator), b), 0);
    }
    if cell_patches.is_empty() && wanted.is_empty() {
        return Ok(report);
    }
    {
        let state = ctx.run.mapper_state.as_mut().ok_or_else(|| {
            PhaseError::Internal("fo76_water_flow: mapper_state not initialized; must run after translate".into())
        })?;
        let mut mapper = FormKeyMapper::from_state(state, &ctx.run.interner);
        let own = mapper.output_plugin_sym();
        let identities = crate::fixups::SourceIdentities::new(&mut mapper);
        for (&(flowing, b), id) in wanted.iter_mut() {
            let (kind, object_id) = match flowing {
                Flowing::Water(water) => ("WATR.flow", water),
                Flowing::Activator(activator) => ("ACTI.flow", activator),
            };
            let source = identities.of(FormKey { local: object_id, plugin: own });
            let identity = format!("{source}|{:03}", bucket_degrees(b).round() as u32);
            let copy = crate::fixups::allocate_keyed(&mut mapper, kind, identity).map_err(|e| PhaseError::Internal(e.to_string()))?;
            *id = copy.local & 0x00FF_FFFF;
        }
    }
    let full = |object_id: u32| (own_index << 24) | object_id;

    let mut additions = Vec::with_capacity(wanted.len());
    for (&(flowing, b), &object_id) in &wanted {
        let degrees = bucket_degrees(b);
        let (mut record, extra) = match flowing {
            Flowing::Water(water) => (waters[&water].clone(), None),
            Flowing::Activator(activator) => {
                let water_copy = wanted[&(Flowing::Water(activators[&activator].1), b)];
                (activators[&activator].0.clone(), Some(full(water_copy)))
            }
        };
        record.form_id = full(object_id);
        let eid = sub(&record.subrecords, "EDID").map(zstring).unwrap_or_default();
        for s in &mut record.subrecords {
            match (s.signature.as_str(), extra) {
                ("EDID", _) => {
                    let mut name = format!("B21_FO76_Flow{:03}_{eid}", degrees.round() as u32).into_bytes();
                    name.push(0);
                    s.data = Bytes::from(name);
                }
                ("WNAM", Some(water)) => s.data = Bytes::from(water.to_le_bytes().to_vec()),
                _ => {}
            }
        }
        if extra.is_none() {
            turn_water(&mut record.subrecords, degrees);
        }
        additions.push(record);
    }
    report.water_copies = wanted.keys().filter(|(f, _)| matches!(f, Flowing::Water(_))).count() as u32;
    report.activator_copies = wanted.len() as u32 - report.water_copies;
    ctx.check_cancel()?;

    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|_| PhaseError::Internal("plugin handle store poisoned".into()))?;
    let target = store
        .get_mut(&target_handle_id)
        .ok_or_else(|| PhaseError::BadParams(format!("unknown target handle: {target_handle_id}")))?;
    for record in additions {
        insert_parsed_record_in_slot(target, record);
    }
    let (mut cells_done, mut refs_done) = (0u32, 0u32);
    walk_all_mut(&mut target.parsed.root_items, &mut |record| {
        let (sig, value) = if let Some(&(water, b)) = cell_patches.get(&record.form_id) {
            let id = b.map_or(water, |b| wanted[&(Flowing::Water(water), b)]);
            cells_done += 1;
            ("XCWT", full(id))
        } else if let Some(&(activator, b)) = ref_patches.get(&record.form_id) {
            refs_done += 1;
            ("NAME", full(wanted[&(Flowing::Activator(activator), b)]))
        } else {
            return;
        };
        if record.subrecords.is_empty() {
            record.subrecords = effective_subrecords_for_record(record).into_owned();
        }
        record.raw_payload = None;
        if let Some(s) = record.subrecords.iter_mut().find(|s| s.signature.as_str() == sig) {
            s.data = Bytes::from(value.to_le_bytes().to_vec());
        }
    });
    target.clear_record_count_cache();
    target.invalidate_sections();
    report.cells = cells_done;
    report.refs = refs_done;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dds(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut out = vec![0u8; 128];
        out[..4].copy_from_slice(b"DDS ");
        out[12..16].copy_from_slice(&height.to_le_bytes());
        out[16..20].copy_from_slice(&width.to_le_bytes());
        out[88..92].copy_from_slice(&32u32.to_le_bytes());
        out[96..100].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        out[100..104].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        out[104..108].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        for row in 0..height {
            for x in 0..width {
                out.extend_from_slice(&pixel(x, row));
            }
        }
        out
    }

    #[test]
    fn flowmap_blue_is_east_and_green_is_north_with_still_pixels_ignored() {
        let east = decode_flowmap(&dds(8, 8, |_, _| [255, 128, 255, 255])).unwrap();
        assert_eq!(bucket(east.cell_direction().unwrap()), 0);
        let north = decode_flowmap(&dds(8, 8, |x, _| if x < 2 { [128, 128, 0, 0] } else { [128, 255, 0, 0] })).unwrap();
        assert_eq!(bucket(north.cell_direction().unwrap()), 4);
        let still = decode_flowmap(&dds(8, 8, |_, _| [128, 128, 0, 0])).unwrap();
        assert_eq!(still.cell_direction(), None);
    }

    #[test]
    fn flowmap_rows_run_north_to_south() {
        let map = decode_flowmap(&dds(8, 8, |_, row| if row < 4 { [0, 128, 0, 0] } else { [255, 128, 0, 0] })).unwrap();
        assert_eq!(bucket(map.direction_at(0.5, 0.95).unwrap()), 8);
        assert_eq!(bucket(map.direction_at(0.5, 0.05).unwrap()), 0);
    }

    #[test]
    fn turned_water_keeps_layer_spread_and_current_speed() {
        let mut dnam = vec![0u8; 201];
        for (offset, dir) in DNAM_WIND_DIRECTIONS.iter().zip([350.0f32, 0.0, 10.0]) {
            write_f32(&mut dnam, *offset, dir);
        }
        let mut nam0 = vec![0u8; 12];
        write_f32(&mut nam0, 0, 3.0);
        write_f32(&mut nam0, 4, 4.0);
        let mut subs = vec![
            ParsedSubrecord { signature: "DNAM".into(), data: Bytes::from(dnam), semantic_type: None },
            ParsedSubrecord { signature: "NAM0".into(), data: Bytes::from(nam0), semantic_type: None },
        ];
        turn_water(&mut subs, 90.0);
        let wind = 90.0 + WIND_TO_TRAVEL_DEGREES;
        let dirs: Vec<f32> = DNAM_WIND_DIRECTIONS.iter().map(|&o| read_f32(&subs[0].data, o).unwrap()).collect();
        for (got, want) in dirs.iter().zip([wind - 10.0, wind, wind + 10.0]) {
            assert!((got - want.rem_euclid(360.0)).abs() < 1e-3, "{dirs:?}");
        }
        assert!(read_f32(&subs[1].data, 0).unwrap().abs() < 1e-4);
        assert!((read_f32(&subs[1].data, 4).unwrap() - 5.0).abs() < 1e-4);
    }
}
