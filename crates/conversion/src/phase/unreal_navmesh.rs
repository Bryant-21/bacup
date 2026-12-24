use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::engine::RunContext;
use conv_core::error::ConversionError;
use conv_core::plugin::{FLAG_COMPRESSED, Plugin, Rec, Sub};
use conv_core::world::{FormKey, World};
use conv_core::world_state::ProjectedNavmeshes;
use conv_world::unreal_navigation::{DoorMarker, Geometry, Parent, PathGrid};
use esp_authoring_core::nvnm::{NvnmParent, write_nvnm};
use mk_core::unreal_source::{ExportPool, UnrealSource};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Phase, PhaseCtx, PhaseError, PhaseReport};

/// How far a teleport marker may lie from the navmesh its door binds to.
const DOOR_REACH: f64 = 128.0;
/// Each export worker is a reader process holding the mounted archives.
const EXPORT_WORKERS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ParentKind { Interior, Exterior }

/// The cooked navigation of one source CELL or WRLD: its map, then a partitioned world's generated chunks.
#[derive(Clone, Debug, PartialEq)]
pub struct NavigationImport {
    pub source_parent: u32,
    pub parent_kind: ParentKind,
    pub map: String,
    pub chunks: Vec<String>,
}

/// The remaster names a cell's or worldspace's map `L_<EditorID>`.
pub fn plan(maps: &[String], source: &Plugin) -> Vec<NavigationImport> {
    let mut parents = HashMap::new();
    for (sig, kind) in [(b"CELL", ParentKind::Interior), (b"WRLD", ParentKind::Exterior)] {
        for &id in source.form_ids(sig) {
            let Some(record) = source.read(id).filter(|r| r.flags & 0x20 == 0) else { continue };
            if kind == ParentKind::Interior && record.first(b"XCLC").is_some() { continue; }
            let Some(edid) = record.first(b"EDID") else { continue };
            parents.insert(String::from_utf8_lossy(edid).trim_end_matches('\0').to_ascii_lowercase(), (id, kind));
        }
    }
    let mut imports = BTreeMap::new();
    let mut chunks: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for path in maps {
        if let Some((map, _)) = path.split_once("/_Generated_/") { chunks.entry(map).or_default().push(path.clone()); continue; }
        let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
        let Some(&(source_parent, parent_kind)) = name.strip_prefix("l_").and_then(|name| parents.get(name)) else { continue };
        imports.entry(path.as_str()).or_insert(NavigationImport { source_parent, parent_kind, map: path.clone(), chunks: Vec::new() });
    }
    for (map, packages) in chunks {
        if let Some(import) = imports.get_mut(map) { import.chunks = packages; }
    }
    imports.into_values().collect()
}

/// The humanoid agent's owner name in a map's export and its Recast areas as FO4 triangle flags (preferred, water).
fn owner(export: &Value) -> Option<(String, BTreeMap<u8, u16>)> {
    // A few maps cook a second humanoid agent (`Humanoids_R34_H180`), and a few only that one.
    let name = |o: &Value| o["name"].as_str().unwrap_or_default().to_string();
    let owners = export["payload"]["owners"].as_array()?;
    let owner = owners.iter().find(|o| name(o).ends_with("Humanoids")).or_else(|| owners.iter().find(|o| name(o).contains("Humanoids")))?;
    let mut areas = BTreeMap::from([(63, 0)]);
    for area in owner["properties"]["SupportedAreas"].as_array().into_iter().flatten() {
        let (Some(id), Some(class)) = (area["AreaID"].as_u64().and_then(|id| u8::try_from(id).ok()), area["AreaClassName"].as_str()) else { continue };
        areas.insert(id, match class { "NavArea_MainPath_C" => 0x0040, "NavArea_Water_C" | "NavArea_River_C" => 0x0200, _ => 0 });
    }
    Some((name(owner), areas))
}

/// `import`'s geometry in the target's frame; its parent ids stay the source's until [`install`] builds it.
fn read(import: &NavigationImport, transform: [[f64; 4]; 3], export: impl Fn(&str) -> Result<Value, String> + Sync) -> Result<Geometry, String> {
    let parent = match import.parent_kind { ParentKind::Interior => Parent::Interior(import.source_parent), ParentKind::Exterior => Parent::Exterior(import.source_parent) };
    let map = export(&import.map)?;
    let Some((name, areas)) = owner(&map) else { return Ok(Geometry::default()) };
    let append = |export: &Value| -> Result<Geometry, String> {
        let mut geometry = Geometry::default();
        if export["payload"]["chunks"].as_array().is_some_and(|chunks| chunks.iter().any(|c| c["navigation_data"] == name.as_str())) {
            geometry.append(export, &name, transform, parent, &areas)?;
        }
        Ok(geometry)
    };
    let mut geometry = append(&map)?;
    drop(map);
    for part in import.chunks.par_iter().map(|package| append(&export(package)?)).collect::<Result<Vec<_>, _>>()? { geometry.merge(part); }
    Ok(geometry)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnrealNavmeshParams {
    pub source: UnrealSource,
}

pub struct UnrealNavmeshPhase;

impl Phase for UnrealNavmeshPhase {
    fn name(&self) -> &'static str { "convert_unreal_navmesh" }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let params: UnrealNavmeshParams = serde_json::from_value(ctx.params.clone()).map_err(|e| PhaseError::BadParams(e.to_string()))?;
        if ctx.run.target != crate::game::Game::Fo4 { return Err(PhaseError::BadParams("Cooked navigation requires a FO4 target".into())); }
        let fail = |e: String| if ctx.cancel.load(Ordering::Relaxed) { PhaseError::Cancelled } else { PhaseError::Internal(e) };
        let debug = ctx.mod_path.join("debug/unreal/navigation");
        std::fs::create_dir_all(&debug).map_err(|e| fail(e.to_string()))?;
        let stage = tempfile::tempdir_in(&debug).map_err(|e| fail(e.to_string()))?;
        let exports = ExportPool::new(&params.source, stage.path()).map_err(fail)?;
        let cancel: &AtomicBool = ctx.cancel;
        let export = |operation: &str, package: &str| -> Result<Value, String> {
            let (value, directory) = exports.export(operation, package, cancel)?;
            std::fs::remove_dir_all(directory).map_err(|e| e.to_string())?;
            Ok(value)
        };
        let maps: Vec<String> = serde_json::from_value(export("maps", "").map_err(fail)?["payload"].take()).map_err(|e| fail(e.to_string()))?;
        let scale = crate::unreal_plan::remaster_object_transform().scale;
        let transform = [[scale[0], 0., 0., 0.], [0., scale[1], 0., 0.], [0., 0., scale[2], 0.]];
        let receipt = super::creature_worlds::with_output_world(ctx.run, &[*b"WRLD", *b"CELL", *b"NAVM", *b"NAVI", *b"REFR", *b"DOOR"], |world| {
            let imports = plan(&maps, world.source.as_ref().ok_or_else(|| ConversionError::InvalidData("Navigation requires the legacy source plugin".into()))?);
            let pool = rayon::ThreadPoolBuilder::new().num_threads(EXPORT_WORKERS).build().map_err(ConversionError::external)?;
            let read = pool.install(|| imports.par_iter().map(|import| read(import, transform, |package| export("navigation", package))).collect::<Vec<_>>());
            if cancel.load(Ordering::Relaxed) { return Err(ConversionError::InvalidData("cancelled".into())); }
            install(world, imports.into_iter().zip(read).collect())
        }).map_err(|e| fail(e.to_string()))?;
        drop(exports);
        ctx.run.rebuild_projected_navi().map_err(|e| fail(e.to_string()))?;
        std::fs::write(debug.join("conversion.json"), serde_json::to_vec_pretty(&receipt).map_err(|e| fail(e.to_string()))?).map_err(|e| fail(e.to_string()))?;
        Ok(PhaseReport { records_added: receipt.navmeshes as u32, warnings: receipt.issues.len() as u32, ..PhaseReport::default() })
    }
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct Receipt {
    pub interiors: usize,
    pub worlds: usize,
    pub exterior_cells: usize,
    pub navmeshes: usize,
    pub source_triangles: usize,
    pub triangles: usize,
    pub dropped_triangles: usize,
    /// Navmeshes whose grid the target worldspace has no cell for.
    pub unplaced_navmeshes: usize,
    pub doorway_links: usize,
    /// Walkways laid along Oblivion's path grid between parts the navigation leaves apart.
    pub path_grid_walkways: usize,
    pub unbridged_traversals: usize,
    pub doors: usize,
    pub bound_doors: usize,
    pub detail_repairs: usize,
    pub issues: Vec<String>,
}

pub(crate) fn install(world: &mut World<'_>, groups: Vec<(NavigationImport, Result<Geometry, String>)>) -> Result<Receipt, ConversionError> {
    let fail = |message: String| ConversionError::InvalidData(message);
    if !world.target_form_ids(b"NAVM").is_empty() {
        return Err(fail("Cooked navigation import requires an empty target NAVM set".into()));
    }
    let mut receipt = Receipt::default();
    let mut meshes = Vec::new();
    let grids = world.source.as_ref().map(|source| path_grids(source)).unwrap_or_default();
    for (import, geometry) in groups {
        let (source, kind) = (import.source_parent, import.parent_kind);
        let geometry = match geometry {
            Ok(geometry) => geometry,
            Err(error) => { receipt.issues.push(format!("{}: {error}", import.map)); continue; }
        };
        receipt.source_triangles += geometry.source_triangles;
        receipt.doorway_links += geometry.doorways.values().map(Vec::len).sum::<usize>();
        receipt.unbridged_traversals += geometry.unbridged_traversals;
        receipt.detail_repairs += geometry.detail_repairs.len();
        receipt.issues.extend(geometry.rejected_tiles.iter().map(|issue| format!("{}: {issue}", import.map)));
        let sig = match kind { ParentKind::Interior => *b"CELL", ParentKind::Exterior => *b"WRLD" };
        let source_key = world.source_key(source);
        let mapped = world.map_source(source_key).and_then(|key| world.target_raw(key)).filter(|&id| world.target_record(id).is_some_and(|r| r.sig == sig));
        let Some(mapped) = mapped else { receipt.issues.push(format!("{}: {source:08X} is not in the target", import.map)); continue; };
        let parent = match kind { ParentKind::Interior => Parent::Interior(mapped), ParentKind::Exterior => Parent::Exterior(mapped) };
        let source_parent = form(world.name(source_key), source_key.local).to_string();
        let (mut built, dropped) = geometry.build(parent);
        if let ([mesh], ParentKind::Interior, Some(grid)) = (built.as_mut_slice(), kind, grids.get(&source)) {
            receipt.path_grid_walkways += conv_world::unreal_navigation::join_along(mesh, grid);
        }
        drop(geometry);
        receipt.dropped_triangles += dropped;
        if !built.is_empty() { match kind { ParentKind::Interior => receipt.interiors += 1, ParentKind::Exterior => receipt.worlds += 1 } }
        let mut parts: HashMap<String, u32> = HashMap::new();
        for mesh in built {
            receipt.triangles += mesh.triangles.len();
            let tile = match mesh.parent { NvnmParent::Exterior { grid_x, grid_y, .. } => format!("{grid_x},{grid_y}"), NvnmParent::Interior { .. } => "interior".into() };
            let part = *parts.entry(tile.clone()).and_modify(|part| *part += 1).or_insert(0);
            let key = ConverterKey::new("NAVM.unreal", format_args!("{source_parent}|{tile}|{part}"));
            let synthetic = FormKey { plugin: world.intern(key.as_str()), local: 0 };
            let target = world.allocate_keyed(synthetic, &key)?;
            meshes.push((world.target_raw(target).ok_or_else(|| fail("Navigation id outside the target".into()))?, mesh));
        }
        if kind == ParentKind::Exterior { receipt.exterior_cells += parts.len(); }
    }
    let markers = door_markers(world);
    let door_links = conv_world::unreal_navigation::bind_doors(&mut meshes, &markers, DOOR_REACH);
    receipt.doors = markers.iter().map(|marker| marker.door_ref).collect::<std::collections::HashSet<_>>().len();
    let mut cells: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (id, mesh) in meshes {
        let cell = match mesh.parent { NvnmParent::Interior { cell } => (0, cell, 0), NvnmParent::Exterior { world, grid_x, grid_y } => (world, grid_x as u16 as u32, grid_y as u16 as u32) };
        cells.entry(cell).or_default().push((id, mesh));
    }
    // Links between navmeshes and triangles come from the NAVI rebuild that follows.
    let records = cells.into_values().collect::<Vec<_>>().into_par_iter().flat_map_iter(|meshes| {
        let mut data: HashMap<u32, Vec<u8>> = meshes.into_iter().map(|(id, mut mesh)| {
            mesh.grid = super::starfield_navmesh::build_grid(&mesh.vertices, &mesh.triangles);
            (id, write_nvnm(&mesh))
        }).collect();
        esp_authoring_core::nvnm::fill_headroom(&mut data);
        let mut data: Vec<_> = data.into_iter().collect();
        data.sort_unstable_by_key(|&(id, _)| id);
        data.into_iter().map(|(form_id, data)| Rec {
            sig: *b"NAVM", form_id, flags: FLAG_COMPRESSED, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"NVNM", data }],
        })
    }).collect();
    world.state.projected_navmeshes = Some(ProjectedNavmeshes { records, outcomes: Vec::new() });
    let placement = (conv_world::projected::navmeshes::FACTORY.build)(&RunContext::default())?.ok_or_else(|| fail("Missing NAVM placement rule".into()))?;
    let report = placement.run(world);
    if let Some(error) = report.error() { return Err(fail(error)); }
    let outcome = world.state.projected_navmeshes.take().ok_or_else(|| fail("Missing navigation placement results".into()))?;
    receipt.navmeshes = outcome.outcomes.iter().filter(|o| matches!(o, Ok(true))).count();
    receipt.unplaced_navmeshes = outcome.outcomes.len() - receipt.navmeshes;
    let mut doors = Vec::new();
    for (door, navmesh, triangle) in door_links {
        if world.target_record(navmesh).is_none() { continue; }
        let Some(mut record) = world.target_record(door) else { continue };
        let data = [navmesh.to_le_bytes().as_slice(),triangle.to_le_bytes().as_slice(),&[0,0]].concat();
        record.set_or_insert_before(*b"XNDP",&data,&[*b"DATA"]);
        doors.push(record);
    }
    receipt.bound_doors = doors.len();
    world.commit(doors);
    Ok(receipt)
}

/// Each source cell's path grid: PGRP points (x, y, z, connection count, padding) and PGRR, their connections in order.
fn path_grids(source: &Plugin) -> HashMap<u32, PathGrid> {
    let mut grids = HashMap::new();
    for &id in source.form_ids(b"PGRD") {
        let Some(cell) = source.group_path(id).iter().rev().find(|g| matches!(g.kind, 6 | 8 | 9)).map(|g| u32::from_le_bytes(g.label)) else { continue };
        let Some(record) = source.read(id) else { continue };
        let (Some(points), Some(links)) = (record.first(b"PGRP"), record.first(b"PGRR")) else { continue };
        let float = |b: &[u8]| f32::from_le_bytes(b.try_into().unwrap()) as f64;
        let mut grid = PathGrid::default();
        let mut links = links.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
        for (index, point) in points.chunks_exact(16).enumerate() {
            grid.points.push([float(&point[0..4]), float(&point[4..8]), float(&point[8..12])]);
            grid.edges.extend(links.by_ref().take(point[12] as usize).filter(|&other| other > index).map(|other| [index, other]));
        }
        grids.insert(cell, grid);
    }
    grids
}

/// Where each teleport lands: the marker in front of its destination door.
fn door_markers(world: &World<'_>) -> Vec<DoorMarker> {
    let mut markers = Vec::new();
    for id in world.target_form_ids(b"REFR") {
        let Some(teleport) = world.with_target_subrecords(id, |mut subs| subs.find(|(sig, data)| sig == b"XTEL" && data.len() == 36).map(|(_, data)| data.to_vec())).flatten() else { continue };
        let destination = u32::from_le_bytes(teleport[..4].try_into().unwrap());
        let Some(door) = world.target_record(destination) else { continue };
        let Some(base) = door.first(b"NAME").and_then(|d| d.try_into().ok()).map(u32::from_le_bytes) else { continue };
        if world.record(world.target_key(base)).is_none_or(|r|r.sig!=*b"DOOR") { continue; }
        let path = world.group_path(destination);
        let label = |kind| path.iter().find(|g|g.kind==kind).map(|g|u32::from_le_bytes(g.label));
        let Some(parent) = label(1).map(Parent::Exterior).or_else(|| label(6).map(Parent::Interior)) else { continue };
        let position: [f64; 3] = std::array::from_fn(|i| f32::from_le_bytes(teleport[4+i*4..8+i*4].try_into().unwrap()) as f64);
        if position.iter().all(|v| v.is_finite()) { markers.push(DoorMarker { door_ref:destination,parent,position }); }
    }
    markers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(sig: &[u8; 4], form_id: u32, edid: &str, flags: u32, grid: bool) -> Rec {
        let mut subs = vec![Sub { sig: *b"EDID", data: [edid.as_bytes(), &[0]].concat() }];
        if grid { subs.push(Sub { sig: *b"XCLC", data: vec![0; 8] }); }
        Rec { sig: *sig, form_id, flags, version_control: 0, form_version: 0, version2: 0, subs }
    }

    #[test]
    fn maps_bind_to_interiors_and_worlds_by_editor_id() {
        let source = Plugin::from_records("Source.esm", &[], &[
            record(b"CELL", 0x800, "Anga", 0, false), record(b"CELL", 0x801, "Gone", 0x20, false),
            record(b"CELL", 0x802, "Wilderness", 0, true), record(b"WRLD", 0x803, "Tamriel", 0, false),
        ]).unwrap();
        let maps = ["/Game/Maps/Interiors/Anga/L_anga", "/Game/Maps/Interiors/Anga/L_Anga_Li", "/Game/Maps/Interiors/L_Gone",
            "/Game/Maps/Interiors/L_Wilderness", "/Game/Maps/World/L_Tamriel", "/Game/Maps/World/L_Tamriel/_Generated_/A",
            "/Game/Maps/World/L_Other/_Generated_/B"].map(String::from);
        assert_eq!(plan(&maps, &source), [
            NavigationImport { source_parent: 0x800, parent_kind: ParentKind::Interior, map: maps[0].clone(), chunks: vec![] },
            NavigationImport { source_parent: 0x803, parent_kind: ParentKind::Exterior, map: maps[4].clone(), chunks: vec![maps[5].clone()] },
        ]);
    }

    #[test]
    fn recast_areas_become_fo4_flags_per_map() {
        let export = serde_json::json!({"payload":{"owners":[
            {"name":"RecastNavMesh-Humanoids_R34_H180","properties":{}},
            {"name":"RecastNavMesh-Humanoids","properties":{"SupportedAreas":[
                {"AreaID":2,"AreaClassName":"NavArea_Water_C"},{"AreaID":3,"AreaClassName":"NavArea_MainPath_C"},{"AreaID":4,"AreaClassName":"NavArea_ShallowWater_C"}]}}]}});
        let (name, areas) = owner(&export).unwrap();
        assert_eq!(name, "RecastNavMesh-Humanoids");
        assert_eq!(areas, BTreeMap::from([(2, 0x200), (3, 0x40), (4, 0), (63, 0)]));
    }
}
