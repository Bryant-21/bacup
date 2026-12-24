//! NAVM portal finalization: internal triangle links from shared edges, cross-navmesh boundary links,
//! triangle winding, and the regenerated cover, waypoint, grid and door sections.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, HashMap, HashSet};

use esp_authoring_core::nvnm::{
    NvnmDoorRef, NvnmEdgeLink, NvnmParent, NvnmPayload, NvnmTriangle, NvnmVertex, parse_nvnm, write_nvnm,
};
use smallvec::SmallVec;

const NVNM_TRIANGLE_EDGE_EXTRA_INFO_FLAGS: [u16; 3] = [0x0001, 0x0002, 0x0004];
const NVNM_EDGE_POINT_SCALE: f32 = 1024.0;
const NVNM_WORLDSPACE_CELL_SIZE: f32 = 4096.0;
const NVNM_MAX_FO4_EDGE_ROWS: usize = 255;
const NVNM_CELL_EDGE_POINTS: i64 = 4096 * 1024;
/// The Creation Kit's `fCellPortalDistance` (doubled, as it applies it), `fCellPortalXYVertDistance` and
/// `fCellPortalZVertDistance` defaults, in edge-point units.
const NVNM_PORTAL_BORDER_DISTANCE: i64 = 8 * 1024;
const NVNM_PORTAL_XY_DISTANCE: i64 = 16 * 1024;
const NVNM_PORTAL_Z_DISTANCE: i64 = 64 * 1024;

#[derive(Debug, Clone)]
pub struct NvnmPortalSnapshot {
    parent: NvnmPortalParent,
    exterior_cell: Option<(i16, i16)>,
    worldspace_xy: bool,
    vertices: Vec<NvnmVertex>,
    triangles: Vec<NvnmFinalizedTriangle>,
    edge_links: Vec<NvnmEdgeLink>,
}

/// Edge-graph key; the exterior variant drops the grid coordinates (see `NvnmPortalSnapshot::exterior_cell`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum NvnmPortalParent {
    Exterior { world: u32 },
    Interior { cell: u32 },
}

impl NvnmPortalParent {
    fn from_payload(parent: NvnmParent) -> Self {
        match parent {
            NvnmParent::Interior { cell } => NvnmPortalParent::Interior { cell },
            NvnmParent::Exterior { world, .. } => NvnmPortalParent::Exterior { world },
        }
    }
}

fn portal_snapshot_from_payload(payload: NvnmPayload) -> NvnmPortalSnapshot {
    let exterior_cell = match payload.parent {
        NvnmParent::Exterior { grid_x, grid_y, .. } => Some((grid_x, grid_y)),
        NvnmParent::Interior { .. } => None,
    };
    NvnmPortalSnapshot {
        parent: NvnmPortalParent::from_payload(payload.parent),
        exterior_cell,
        worldspace_xy: false,
        vertices: payload.vertices,
        triangles: payload.triangles.iter().map(|t| NvnmFinalizedTriangle {
            vertices: t.vertices, links: t.links, flags: t.flags,
        }).collect(),
        edge_links: payload.edge_links,
    }
}

fn parse_portal_snapshot(data: &[u8]) -> Result<NvnmPortalSnapshot, ConversionError> {
    parse_nvnm(data).map(portal_snapshot_from_payload).map_err(|e| ConversionError::context(format!("NVNM parse: {e}"), e))
}

/// Triangle topology and edge link rows after winding finalization, before serialization.
#[derive(Debug, Clone)]
pub struct NvnmFinalizedPayload {
    triangles: Vec<NvnmFinalizedTriangle>,
    edge_rows: Vec<[u8; 11]>,
}

impl NvnmFinalizedPayload {
    pub fn edge_link_count(&self) -> usize {
        self.edge_rows.len()
    }
}

impl NvnmPortalSnapshot {
    pub fn edge_link_count(&self) -> usize {
        self.edge_links.len()
    }
}

#[derive(Debug, Clone, Copy)]
struct NvnmFinalizedTriangle {
    vertices: [u16; 3],
    links: [i16; 3],
    flags: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct NvnmEdgePoint {
    x: i64,
    y: i64,
    z: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct NvnmGlobalEdgeKey {
    parent: NvnmPortalParent,
    a: NvnmEdgePoint,
    b: NvnmEdgePoint,
}

#[derive(Debug, Clone, Copy)]
struct NvnmFinalEdgeRef {
    form_id: u32,
    triangle: usize,
    slot: usize,
    oriented: [NvnmEdgePoint; 2],
}

type NvnmBoundaryEdges = BTreeMap<NvnmGlobalEdgeKey, SmallVec<[NvnmFinalEdgeRef; 3]>>;

#[derive(Debug, Clone, Copy)]
struct NvnmLocalEdgeRef {
    triangle: usize,
    slot: usize,
    oriented: [u16; 2],
}

struct NvnmWindingSolution {
    flips_by_form: HashMap<u32, Vec<bool>>,
    conflicts: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NavmeshFinalizeStats {
    pub navmeshes_seen: u32,
    pub navmeshes_touched: u32,
    pub bad_internal_links: u32,
    pub linked_edge_vertex_mismatches: u32,
    pub opposite_normal_linked_pairs: u32,
    pub missing_internal_links: u32,
    pub same_direction_internal_edges: u32,
    pub ambiguous_local_edges: u32,
    pub external_links_added: u32,
    pub missing_external_links: u32,
    pub ambiguous_external_edges: u32,
    pub external_link_caps_hit: u32,
    pub winding_conflicts: u32,
}

impl NavmeshFinalizeStats {
    pub fn residual_warning_count(self) -> u32 {
        self.bad_internal_links
            + self.linked_edge_vertex_mismatches
            + self.opposite_normal_linked_pairs
            + self.missing_internal_links
            + self.same_direction_internal_edges
            + self.ambiguous_local_edges
            + self.missing_external_links
            + self.ambiguous_external_edges
            + self.external_link_caps_hit
            + self.winding_conflicts
    }
}


/// Parses `payloads` (NAVM FormID, non-empty NVNM), in parallel; the first error in input order wins.
pub fn collect_portal_snapshots(payloads: &[(u32, &[u8])]) -> Result<HashMap<u32, NvnmPortalSnapshot>, ConversionError> {
    use rayon::prelude::*;
    let parsed: Vec<(u32, Result<NvnmPortalSnapshot, ConversionError>)> = payloads
        .par_iter()
        .map(|(form_id, data)| {
            (*form_id, parse_portal_snapshot(data))
        })
        .collect();
    let mut out = HashMap::new();
    for (form_id, result) in parsed {
        out.insert(form_id, result?);
    }
    Ok(out)
}

pub fn collect_worldspace_portal_snapshots(payloads: &[(u32, &[u8])]) -> Result<HashMap<u32, NvnmPortalSnapshot>, ConversionError> {
    let mut snapshots = collect_portal_snapshots(payloads)?;
    for snapshot in snapshots.values_mut() { snapshot.worldspace_xy = true; }
    Ok(snapshots)
}

pub(super) fn target_worldspace_portal_snapshots(
    world: &conv_core::world::World<'_>,
    ids: &[u32],
) -> Result<HashMap<u32, NvnmPortalSnapshot>, ConversionError> {
    use rayon::prelude::*;
    // The indexed collect keeps the first parse error in target order.
    let parsed: Vec<_> = ids.par_iter().map(|&id| {
        world.with_target_subrecords(id, |mut subs| {
            let (_, data) = subs.find(|(sig, _)| sig == b"NVNM")?;
            if data.is_empty() { return None; }
            Some(parse_portal_snapshot(data).map(|mut snapshot| {
                // Converted vertices are in world coordinates even beside a world axis.
                snapshot.worldspace_xy = true;
                (id, snapshot)
            }))
        }).flatten()
    }).collect();
    parsed.into_iter().flatten().collect()
}

#[cfg(test)]
fn diagnose_navmesh_links(
    snapshots: &HashMap<u32, NvnmPortalSnapshot>,
) -> Result<NavmeshFinalizeStats, ConversionError> {
    let mut form_ids: Vec<u32> = snapshots.keys().copied().collect();
    form_ids.sort_unstable();
    let winding_solution = solve_global_triangle_winding_flips(snapshots, &form_ids)?;
    let finalized = finalize_all_navmesh_links(snapshots, &winding_solution, &form_ids)?;
    let mut stats = diagnose_source_navmesh_links(snapshots, &form_ids)?;
    for column in collect_boundary_columns(snapshots, &finalized, &form_ids)?.into_values() {
        let edges = collect_external_boundary_edges(snapshots, &finalized, column)?;
        diagnose_external_boundary_links(&edges, &mut stats);
    }
    Ok(stats)
}

fn diagnose_source_navmesh_links(
    snapshots: &HashMap<u32, NvnmPortalSnapshot>,
    form_ids: &[u32],
) -> Result<NavmeshFinalizeStats, ConversionError> {
    let mut stats = NavmeshFinalizeStats {
        navmeshes_seen: snapshots.len() as u32,
        ..NavmeshFinalizeStats::default()
    };

    for form_id in form_ids {
        let snapshot = snapshots
            .get(form_id)
            .ok_or_else(|| ConversionError::Missing(format!("missing NAVM snapshot {form_id:08X}")))?;
        diagnose_local_navmesh_links(snapshot, &mut stats)?;
    }

    Ok(stats)
}

fn finalize_all_navmesh_links(
    snapshots: &HashMap<u32, NvnmPortalSnapshot>,
    winding_solution: &NvnmWindingSolution,
    form_ids: &[u32],
) -> Result<HashMap<u32, NvnmFinalizedPayload>, ConversionError> {
    use rayon::prelude::*;
    let finalized_vec: Vec<(u32, NvnmFinalizedPayload)> = form_ids
        .par_iter()
        .map(|form_id| -> Result<(u32, NvnmFinalizedPayload), ConversionError> {
            let snapshot = snapshots
                .get(form_id)
                .ok_or_else(|| ConversionError::Missing(format!("missing NAVM snapshot {form_id:08X}")))?;
            let flips = winding_solution
                .flips_by_form
                .get(form_id)
                .ok_or_else(|| ConversionError::Missing(format!("missing NAVM winding solution {form_id:08X}")))?;
            Ok((*form_id, finalize_local_navmesh_links(snapshot, flips)?))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(finalized_vec.into_iter().collect())
}

fn diagnose_local_navmesh_links(
    snapshot: &NvnmPortalSnapshot,
    stats: &mut NavmeshFinalizeStats,
) -> Result<(), ConversionError> {
    let mut edge_map = BTreeMap::<[u16; 2], SmallVec<[NvnmLocalEdgeRef; 3]>>::new();
    for (triangle_index, triangle) in snapshot.triangles.iter().enumerate() {
        for slot in 0..3 {
            let oriented = triangle_edge_vertices_target(triangle.vertices, slot);
            edge_map
                .entry(normalized_local_edge(oriented))
                .or_default()
                .push(NvnmLocalEdgeRef {
                    triangle: triangle_index,
                    slot,
                    oriented,
                });
            diagnose_internal_link(snapshot, triangle_index, slot, stats)?;
        }
    }

    for entries in edge_map.values() {
        match entries.len() {
            2 => {
                let left = entries[0];
                let right = entries[1];
                if opposite_local_edges(left.oriented, right.oriented) {
                    if !local_edge_is_linked(snapshot, left, right) {
                        stats.missing_internal_links += 2;
                    }
                } else {
                    stats.same_direction_internal_edges += 2;
                }
            }
            len if len > 2 => stats.ambiguous_local_edges += len as u32,
            _ => {}
        }
    }
    Ok(())
}

fn diagnose_internal_link(
    snapshot: &NvnmPortalSnapshot,
    triangle_index: usize,
    slot: usize,
    stats: &mut NavmeshFinalizeStats,
) -> Result<(), ConversionError> {
    let triangle = snapshot
        .triangles
        .get(triangle_index)
        .ok_or_else(|| ConversionError::Missing(format!("missing NAVM triangle {triangle_index}")))?;
    if triangle.flags & nvnm_edge_extra_info_flag(slot) != 0 || triangle.links[slot] < 0 {
        return Ok(());
    }

    let target_index = triangle.links[slot] as usize;
    let Some(target) = snapshot.triangles.get(target_index) else {
        stats.bad_internal_links += 1;
        stats.linked_edge_vertex_mismatches += 1;
        return Ok(());
    };

    let source_edge = triangle_edge_vertices_target(triangle.vertices, slot);
    let Some(target_edge) = matching_triangle_edge(target.vertices, source_edge) else {
        stats.bad_internal_links += 1;
        stats.linked_edge_vertex_mismatches += 1;
        return Ok(());
    };
    if !opposite_local_edges(source_edge, target_edge) {
        stats.opposite_normal_linked_pairs += 1;
    }
    Ok(())
}

fn matching_triangle_edge(vertices: [u16; 3], source_edge: [u16; 2]) -> Option<[u16; 2]> {
    (0..3)
        .map(|slot| triangle_edge_vertices_target(vertices, slot))
        .find(|edge| normalized_local_edge(*edge) == normalized_local_edge(source_edge))
}

fn local_edge_is_linked(
    snapshot: &NvnmPortalSnapshot,
    left: NvnmLocalEdgeRef,
    right: NvnmLocalEdgeRef,
) -> bool {
    let left_triangle = snapshot.triangles[left.triangle];
    let right_triangle = snapshot.triangles[right.triangle];
    left_triangle.flags & nvnm_edge_extra_info_flag(left.slot) == 0
        && right_triangle.flags & nvnm_edge_extra_info_flag(right.slot) == 0
        && left_triangle.links[left.slot] == right.triangle as i16
        && right_triangle.links[right.slot] == left.triangle as i16
}

struct BoundarySlot {
    form_id: u32,
    triangle: usize,
    slot: u8,
}

type BoundaryColumns = BTreeMap<(NvnmPortalParent, i64), Vec<BoundarySlot>>;

fn collect_boundary_columns(
    snapshots: &HashMap<u32, NvnmPortalSnapshot>,
    finalized: &HashMap<u32, NvnmFinalizedPayload>,
    form_ids: &[u32],
) -> Result<BoundaryColumns, ConversionError> {
    let mut columns = BoundaryColumns::new();
    for form_id in form_ids {
        let snapshot = snapshots
            .get(form_id)
            .ok_or_else(|| ConversionError::Missing(format!("missing NAVM snapshot {form_id:08X}")))?;
        let payload = finalized
            .get(form_id)
            .ok_or_else(|| ConversionError::Missing(format!("missing finalized NAVM {form_id:08X}")))?;
        for (triangle_index, triangle) in payload.triangles.iter().enumerate() {
            for slot in 0..3 {
                if triangle.links[slot] >= 0 {
                    continue;
                }
                let oriented = global_triangle_edge(snapshot, triangle.vertices, slot)?;
                // (parent, lesser endpoint's X column) is a prefix of the global edge order.
                let x = oriented[0].x.min(oriented[1].x).div_euclid(NVNM_CELL_EDGE_POINTS);
                columns.entry((snapshot.parent, x)).or_default().push(BoundarySlot {
                    form_id: *form_id, triangle: triangle_index, slot: slot as u8,
                });
            }
        }
    }

    Ok(columns)
}

fn collect_external_boundary_edges(
    snapshots: &HashMap<u32, NvnmPortalSnapshot>,
    finalized: &HashMap<u32, NvnmFinalizedPayload>,
    column: Vec<BoundarySlot>,
) -> Result<NvnmBoundaryEdges, ConversionError> {
    let mut edges = NvnmBoundaryEdges::new();
    for BoundarySlot { form_id, triangle, slot } in column {
        let snapshot = &snapshots[&form_id];
        let slot = usize::from(slot);
        let oriented = global_triangle_edge(snapshot, finalized[&form_id].triangles[triangle].vertices, slot)?;
        let key = normalized_global_edge_key(snapshot.parent, oriented);
        edges.entry(key).or_default().push(NvnmFinalEdgeRef { form_id, triangle, slot, oriented });
    }
    Ok(edges)
}

fn diagnose_external_boundary_links(boundary_edges: &NvnmBoundaryEdges, stats: &mut NavmeshFinalizeStats) {
    for entries in boundary_edges.values() {
        match entries.len() {
            2 => {
                let left = entries[0];
                let right = entries[1];
                if left.form_id != right.form_id
                    && opposite_global_edges(left.oriented, right.oriented)
                {
                    stats.missing_external_links += 2;
                }
            }
            len if len > 2 => stats.ambiguous_external_edges += len as u32,
            _ => {}
        }
    }
}

pub fn finalize_navmesh_links_with_stats(
    snapshots: &HashMap<u32, NvnmPortalSnapshot>,
) -> Result<(HashMap<u32, NvnmFinalizedPayload>, NavmeshFinalizeStats), ConversionError> {
    let mut form_ids: Vec<u32> = snapshots.keys().copied().collect();
    form_ids.sort_unstable();
    let winding_solution = solve_global_triangle_winding_flips(snapshots, &form_ids)?;
    let mut finalized = finalize_all_navmesh_links(snapshots, &winding_solution, &form_ids)?;
    let mut stats = diagnose_source_navmesh_links(snapshots, &form_ids)?;
    stats.winding_conflicts += winding_solution.conflicts;
    drop(winding_solution);

    let before_external_links: usize = finalized
        .values()
        .map(|payload| payload.edge_rows.len())
        .sum();
    for column in collect_boundary_columns(snapshots, &finalized, &form_ids)?.into_values() {
        let edges = collect_external_boundary_edges(snapshots, &finalized, column)?;
        diagnose_external_boundary_links(&edges, &mut stats);
        add_exact_external_final_links(edges, &mut finalized, &mut stats)?;
    }
    add_near_border_final_links(snapshots, &mut finalized, &form_ids, &mut stats)?;
    let after_external_links: usize = finalized
        .values()
        .map(|payload| payload.edge_rows.len())
        .sum();
    stats.external_links_added +=
        u32::try_from(after_external_links.saturating_sub(before_external_links))
            .map_err(|_| ConversionError::InvalidData("NAVM external link count exceeds u32".to_string()))?;

    stats.navmeshes_touched = finalized
        .iter()
        .filter(|(form_id, payload)| {
            snapshots
                .get(form_id)
                .map(|snapshot| finalized_payload_differs(snapshot, payload))
                .unwrap_or(false)
        })
        .count() as u32;

    Ok((finalized, stats))
}

fn finalize_local_navmesh_links(
    snapshot: &NvnmPortalSnapshot,
    flips: &[bool],
) -> Result<NvnmFinalizedPayload, ConversionError> {
    if flips.len() != snapshot.triangles.len() {
        return Err(ConversionError::InvalidData(format!(
            "NVNM winding solution triangle count {} does not match payload triangle count {}",
            flips.len(),
            snapshot.triangles.len()
        )));
    }
    let mut triangles: Vec<NvnmFinalizedTriangle> = snapshot
        .triangles
        .iter()
        .enumerate()
        .map(|(index, triangle)| {
            let mut vertices = triangle.vertices;
            if flips[index] {
                vertices.swap(1, 2);
            }
            NvnmFinalizedTriangle {
                vertices,
                links: [-1; 3],
                flags: triangle.flags & !0x0007,
            }
        })
        .collect();

    let mut edge_map = BTreeMap::<[u16; 2], SmallVec<[NvnmLocalEdgeRef; 2]>>::new();
    for (triangle_index, triangle) in triangles.iter().enumerate() {
        for slot in 0..3 {
            let oriented = triangle_edge_vertices_target(triangle.vertices, slot);
            edge_map
                .entry(normalized_local_edge(oriented))
                .or_default()
                .push(NvnmLocalEdgeRef {
                    triangle: triangle_index,
                    slot,
                    oriented,
                });
        }
    }

    for entries in edge_map.values() {
        if entries.len() != 2 {
            continue;
        }
        let left = entries[0];
        let right = entries[1];
        // A degenerate triangle can contribute the same edge twice; never self-link. Same-direction pairs are
        // overlapping upfacing triangles (FO76 sliver fans); linking them makes the CK log "opposite normals but
        // linked", so they stay unlinked.
        if left.triangle == right.triangle {
            continue;
        }
        if !opposite_local_edges(left.oriented, right.oriented) {
            continue;
        }
        let left_index = checked_i16_target(right.triangle, "NVNM internal triangle link")?;
        let right_index = checked_i16_target(left.triangle, "NVNM internal triangle link")?;
        triangles[left.triangle].links[left.slot] = left_index;
        triangles[right.triangle].links[right.slot] = right_index;
    }

    Ok(NvnmFinalizedPayload {
        triangles,
        edge_rows: Vec::new(),
    })
}

fn finalized_payload_differs(
    snapshot: &NvnmPortalSnapshot,
    finalized: &NvnmFinalizedPayload,
) -> bool {
    if snapshot.triangles.len() != finalized.triangles.len()
        || snapshot.edge_links.len() != finalized.edge_rows.len()
    {
        return true;
    }
    if snapshot
        .triangles
        .iter()
        .zip(&finalized.triangles)
        .any(|(old, new)| {
            old.vertices != new.vertices || old.links != new.links || old.flags != new.flags
        })
    {
        return true;
    }
    snapshot
        .edge_links
        .iter()
        .zip(&finalized.edge_rows)
        .any(|(old, new)| old.row != *new)
}

fn add_exact_external_final_links(
    boundary_edges: NvnmBoundaryEdges,
    finalized: &mut HashMap<u32, NvnmFinalizedPayload>,
    stats: &mut NavmeshFinalizeStats,
) -> Result<(), ConversionError> {
    for entries in boundary_edges.into_values() {
        match entries.len() {
            2 => {
                let left = entries[0];
                let right = entries[1];
                if left.form_id == right.form_id
                    || !opposite_global_edges(left.oriented, right.oriented)
                {
                    continue;
                }
                add_external_final_link_pair_with_stats(finalized, left, right, stats)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// A cell border: (world, axis, border line, row along it).
type NvnmCellBorder = (u32, usize, i64, i64);

/// The cell borders `edge` runs along, and whether its navmesh's cell is below (0) or above (1) each.
fn cell_borders_of_edge(snapshot: &NvnmPortalSnapshot, edge: [NvnmEdgePoint; 2]) -> SmallVec<[(NvnmCellBorder, usize); 2]> {
    let mut out = SmallVec::new();
    let (NvnmPortalParent::Exterior { world }, Some((cell_x, cell_y))) = (snapshot.parent, snapshot.exterior_cell) else { return out };
    let cell = [cell_x as i64, cell_y as i64];
    for axis in 0..2 {
        for side in 0..2 {
            let line = cell[axis] + 1 - side as i64;
            if edge.iter().all(|p| ([p.x, p.y][axis] - line * NVNM_CELL_EDGE_POINTS).abs() < NVNM_PORTAL_BORDER_DISTANCE) {
                out.push(((world, axis, line, cell[1 - axis]), side));
            }
        }
    }
    out
}

/// How far apart the reversed ends of two edges are (squared, summed), when both are inside the Creation
/// Kit's portal vertex distances.
fn portal_edge_gap(left: [NvnmEdgePoint; 2], right: [NvnmEdgePoint; 2]) -> Option<i64> {
    let gap = |a: NvnmEdgePoint, b: NvnmEdgePoint| {
        let across = (a.x - b.x).pow(2) + (a.y - b.y).pow(2);
        (across < NVNM_PORTAL_XY_DISTANCE.pow(2) && (a.z - b.z).abs() < NVNM_PORTAL_Z_DISTANCE).then_some(across)
    };
    Some(gap(left[0], right[1])? + gap(left[1], right[0])?)
}

/// Links what the exact pass left open on cell borders, by the Creation Kit's Finalize rule (`sub_10E1A00`):
/// an unlinked edge in each of two navmeshes of neighbouring cells, both along the shared border, with
/// reversed ends inside the portal vertex distances. The CK reports such a pair left unlinked as "have at
/// least one edge in common but are not connected". The closest pairs link first.
fn add_near_border_final_links(
    snapshots: &HashMap<u32, NvnmPortalSnapshot>,
    finalized: &mut HashMap<u32, NvnmFinalizedPayload>,
    form_ids: &[u32],
    stats: &mut NavmeshFinalizeStats,
) -> Result<(), ConversionError> {
    let mut borders = BTreeMap::<NvnmCellBorder, [Vec<NvnmFinalEdgeRef>; 2]>::new();
    for form_id in form_ids {
        let snapshot = &snapshots[form_id];
        if snapshot.exterior_cell.is_none() {
            continue;
        }
        for (triangle_index, triangle) in finalized[form_id].triangles.iter().enumerate() {
            for slot in 0..3 {
                if triangle.links[slot] >= 0 {
                    continue;
                }
                let oriented = global_triangle_edge(snapshot, triangle.vertices, slot)?;
                for (border, side) in cell_borders_of_edge(snapshot, oriented) {
                    borders.entry(border).or_default()[side].push(NvnmFinalEdgeRef { form_id: *form_id, triangle: triangle_index, slot, oriented });
                }
            }
        }
    }
    for [below, above] in borders.values() {
        let mut pairs: Vec<(i64, usize, usize)> = Vec::new();
        for (i, left) in below.iter().enumerate() {
            for (j, right) in above.iter().enumerate() {
                if let Some(gap) = portal_edge_gap(left.oriented, right.oriented) {
                    pairs.push((gap, i, j));
                }
            }
        }
        pairs.sort_unstable();
        for (_, i, j) in pairs {
            add_external_final_link_pair_with_stats(finalized, below[i], above[j], stats)?;
        }
    }
    Ok(())
}

fn solve_global_triangle_winding_flips(
    snapshots: &HashMap<u32, NvnmPortalSnapshot>,
    form_ids: &[u32],
) -> Result<NvnmWindingSolution, ConversionError> {
    // The CK's winding invariant is per-triangle: every projected normal points up (+Z). An edge-consistency
    // 2-colouring would flip correct triangles downfacing on steep terrain (3D-adjacent faces overlap in 2D)
    // and cause the CK's "downfacing normal" cascade, so each flip comes from the triangle's own normal.
    // FO76 navmeshes are upfacing, so zero flips.
    let mut by_form = HashMap::with_capacity(form_ids.len());
    let mut conflicts = 0_u32;
    for form_id in form_ids {
        let snapshot = snapshots
            .get(form_id)
            .ok_or_else(|| ConversionError::Missing(format!("missing NAVM snapshot {form_id:08X}")))?;
        let mut flips = vec![false; snapshot.triangles.len()];
        for (index, triangle) in snapshot.triangles.iter().enumerate() {
            let (Some(a), Some(b), Some(c)) = (
                snapshot.vertices.get(triangle.vertices[0] as usize),
                snapshot.vertices.get(triangle.vertices[1] as usize),
                snapshot.vertices.get(triangle.vertices[2] as usize),
            ) else {
                continue;
            };
            // A zero cross_z (degenerate or vertical) has no upfacing direction and is never flipped.
            if projected_triangle_cross_z_target(*a, *b, *c) < 0.0 {
                flips[index] = true;
                conflicts = conflicts.saturating_add(1);
            }
        }
        by_form.insert(*form_id, flips);
    }
    Ok(NvnmWindingSolution {
        flips_by_form: by_form,
        conflicts,
    })
}

#[cfg(test)]
fn rewrite_finalized_nvnm_portal_payload(
    data: &[u8],
    finalized: &NvnmFinalizedPayload,
) -> Result<Option<Vec<u8>>, ConversionError> {
    rewrite_finalized_nvnm_portal_payload_inner(data, finalized, None)
}

pub fn rewrite_finalized_nvnm_portal_payload_with_door_refs(
    data: &[u8],
    finalized: &NvnmFinalizedPayload,
    own_index: u32,
    valid_door_refs: &HashSet<u32>,
) -> Result<Option<Vec<u8>>, ConversionError> {
    rewrite_finalized_nvnm_portal_payload_inner(data, finalized, Some((own_index, valid_door_refs)))
}

fn rewrite_finalized_nvnm_portal_payload_inner(
    data: &[u8],
    finalized: &NvnmFinalizedPayload,
    door_filter: Option<(u32, &HashSet<u32>)>,
) -> Result<Option<Vec<u8>>, ConversionError> {
    let source = parse_nvnm(data).map_err(|e| ConversionError::context(format!("NVNM parse: {e}"), e))?;
    if source.triangles.len() != finalized.triangles.len() {
        return Err(ConversionError::InvalidData(format!(
            "finalized NAVM triangle count {} does not match payload triangle count {}",
            finalized.triangles.len(),
            source.triangles.len()
        )));
    }

    let regenerated = regenerate_nvnm_trailing(finalized, &source);
    let mut payload = source;
    let mut changed = false;

    // The 9-byte `cover_marker` is what `write_nvnm` serializes; bytes [5..7] hold the flag word, so
    // mirror the finalized flags there.
    for (old, new) in payload.triangles.iter_mut().zip(&finalized.triangles) {
        if old.vertices != new.vertices || old.links != new.links || old.flags != new.flags {
            changed = true;
        }
        old.vertices = new.vertices;
        old.links = new.links;
        old.flags = new.flags;
        old.cover_marker[5..7].copy_from_slice(&new.flags.to_le_bytes());
    }

    let prev_edge_links = payload.edge_links.len();
    if prev_edge_links != finalized.edge_rows.len()
        || payload
            .edge_links
            .iter()
            .zip(&finalized.edge_rows)
            .any(|(old, new)| old.row != *new)
    {
        changed = true;
    }
    payload.edge_links = finalized
        .edge_rows
        .iter()
        .map(|row| NvnmEdgeLink { row: *row })
        .collect();

    payload.cover_array = regenerated.cover_array;
    payload.cover_triangle_mappings = regenerated.cover_triangle_mappings;
    payload.waypoints = regenerated.waypoints;
    payload.grid = regenerated.grid;
    if payload.door_refs.len() != regenerated.door_refs.len() {
        changed = true;
    }
    payload.door_refs = regenerated.door_refs;

    if let Some((own_index, valid_door_refs)) = door_filter {
        let original = payload.door_refs.len();
        payload
            .door_refs
            .retain(|d| should_keep_nvnm_door_ref(d.door_ref_form_id, own_index, valid_door_refs));
        if payload.door_refs.len() != original {
            changed = true;
        }
    }

    if !changed {
        return Ok(None);
    }

    Ok(Some(write_nvnm(&payload)))
}

fn should_keep_nvnm_door_ref(
    door_ref: u32,
    own_index: u32,
    valid_door_refs: &HashSet<u32>,
) -> bool {
    door_ref != 0 && ((door_ref >> 24) != own_index || valid_door_refs.contains(&door_ref))
}

/// Trailing sections rebuilt by `regenerate_nvnm_trailing`; `door_refs` carries only the anchor triangle,
/// form_id filtering happens in the rewrite path.
#[derive(Debug, Clone, PartialEq)]
struct NvnmRegeneratedTrailing {
    cover_array: Vec<esp_authoring_core::nvnm::NvnmCoverEntry>,
    cover_triangle_mappings: Vec<esp_authoring_core::nvnm::NvnmCoverTriangleMapping>,
    waypoints: Vec<esp_authoring_core::nvnm::NvnmWaypoint>,
    grid: esp_authoring_core::nvnm::NvnmGrid,
    door_refs: Vec<NvnmDoorRef>,
}

/// Maps each source triangle index to its finalized index by vertex set (winding flips keep the set).
/// Degenerate triangles (duplicate vertex) are never indexed and map to `None`: the CK rejects them, and
/// two with the same vertex set would swap indices through the consume-cursor multimap.
fn build_finalized_triangle_index_map(
    source_triangles: &[NvnmTriangle],
    finalized_triangles: &[NvnmFinalizedTriangle],
) -> Vec<Option<usize>> {
    fn vertex_set(v: [u16; 3]) -> [u16; 3] {
        let mut s = v;
        s.sort_unstable();
        s
    }
    fn is_degenerate(v: [u16; 3]) -> bool {
        v[0] == v[1] || v[1] == v[2] || v[0] == v[2]
    }
    let mut by_key: HashMap<[u16; 3], Vec<usize>> = HashMap::new();
    for (idx, t) in finalized_triangles.iter().enumerate() {
        if is_degenerate(t.vertices) {
            continue;
        }
        by_key.entry(vertex_set(t.vertices)).or_default().push(idx);
    }
    let mut consumed: HashMap<[u16; 3], usize> = HashMap::new();
    let mut out = Vec::with_capacity(source_triangles.len());
    for t in source_triangles {
        if is_degenerate(t.vertices) {
            out.push(None);
            continue;
        }
        let key = vertex_set(t.vertices);
        let cursor = consumed.entry(key).or_insert(0);
        let slot = by_key
            .get(&key)
            .and_then(|indices| indices.get(*cursor).copied());
        if slot.is_some() {
            *cursor += 1;
        }
        out.push(slot);
    }
    out
}

/// Rebuilds the per-cell `triangle_indices` by the CK's bucketing rule: a triangle goes into every cell
/// whose XY-AABB overlaps its own, boundaries included. Arithmetic is f32 so boundary touches round like the
/// CK; indices within a cell are sorted. `source_grid.divisor` must be above 0 (zero means no grid).
fn rebuild_nvnm_grid_fo4(
    source_grid: &esp_authoring_core::nvnm::NvnmGrid,
    vertices: &[NvnmVertex],
    triangles: &[NvnmFinalizedTriangle],
) -> esp_authoring_core::nvnm::NvnmGrid {
    let div = source_grid.divisor as i32;
    let gsx = source_grid.grid_size_x;
    let gsy = source_grid.grid_size_y;
    let bmnx = source_grid.bounds_min_x;
    let bmny = source_grid.bounds_min_y;
    let max_cell = div - 1;
    let grid_x_max = bmnx + (div as f32) * gsx;
    let grid_y_max = bmny + (div as f32) * gsy;

    let cell_total = (source_grid.divisor as usize).saturating_mul(source_grid.divisor as usize);
    let mut cells: Vec<esp_authoring_core::nvnm::NvnmGridCell> =
        vec![esp_authoring_core::nvnm::NvnmGridCell::default(); cell_total];

    for (tri_idx, tri) in triangles.iter().enumerate() {
        let (Some(a), Some(b), Some(c)) = (
            vertices.get(tri.vertices[0] as usize),
            vertices.get(tri.vertices[1] as usize),
            vertices.get(tri.vertices[2] as usize),
        ) else {
            continue;
        };
        let Ok(idx_i16) = i16::try_from(tri_idx) else {
            continue; // grid cells use i16; out-of-range indices can't appear in a real NVNM
        };

        // f32 AABB: the CK's spatial test is f32 throughout. In f64 a triangle whose AABB max lands exactly
        // on a cell boundary mis-buckets (the ratio comes out a hair below k).
        let xmin = a.x.min(b.x).min(c.x);
        let xmax = a.x.max(b.x).max(c.x);
        let ymin = a.y.min(b.y).min(c.y);
        let ymax = a.y.max(b.y).max(c.y);

        // A triangle entirely outside the grid would be clamped into the boundary cells; skip it.
        if xmax < bmnx || xmin > grid_x_max || ymax < bmny || ymin > grid_y_max {
            continue;
        }

        // `as i32` truncates toward zero, so negative values need the explicit `.floor()`.
        let cx_min = (((xmin - bmnx) / gsx).floor() as i32).clamp(0, max_cell);
        let cx_max = (((xmax - bmnx) / gsx).floor() as i32).clamp(0, max_cell);
        let cy_min = (((ymin - bmny) / gsy).floor() as i32).clamp(0, max_cell);
        let cy_max = (((ymax - bmny) / gsy).floor() as i32).clamp(0, max_cell);

        for cy in cy_min..=cy_max {
            for cx in cx_min..=cx_max {
                let ci = (cy as usize) * (source_grid.divisor as usize) + (cx as usize);
                cells[ci].triangle_indices.push(idx_i16);
            }
        }
    }

    for cell in cells.iter_mut() {
        cell.triangle_indices.sort_unstable();
    }

    esp_authoring_core::nvnm::NvnmGrid {
        divisor: source_grid.divisor,
        grid_size_x: gsx,
        grid_size_y: gsy,
        bounds_min_x: bmnx,
        bounds_min_y: bmny,
        bounds_min_z: source_grid.bounds_min_z,
        bounds_max_x: source_grid.bounds_max_x,
        bounds_max_y: source_grid.bounds_max_y,
        bounds_max_z: source_grid.bounds_max_z,
        cells,
    }
}

/// Regenerates the trailing NVNM sections (cover_array, cover_triangle_mappings, waypoints, navmesh_grid)
/// from finalized topology. Waypoint and cover-mapping triangle indices go through the vertex-set-keyed
/// source->finalized map; anything anchored to a pruned triangle is dropped, as are covers left with no mappings.
fn regenerate_nvnm_trailing(
    finalized: &NvnmFinalizedPayload,
    source: &NvnmPayload,
) -> NvnmRegeneratedTrailing {
    let index_map = build_finalized_triangle_index_map(&source.triangles, &finalized.triangles);

    let identity_finalize = index_map
        .iter()
        .enumerate()
        .all(|(src, dst)| *dst == Some(src))
        && index_map.len() == finalized.triangles.len();

    let cover_array;
    let cover_triangle_mappings;
    if identity_finalize {
        cover_array = source.cover_array.clone();
        cover_triangle_mappings = source.cover_triangle_mappings.clone();
    } else {
        let mut surviving_mappings: Vec<esp_authoring_core::nvnm::NvnmCoverTriangleMapping> =
            Vec::new();
        for m in &source.cover_triangle_mappings {
            if m.triangle < 0 {
                surviving_mappings.push(*m);
                continue;
            }
            let src_idx = m.triangle as usize;
            if let Some(Some(new_idx)) = index_map.get(src_idx) {
                let new_tri = i16::try_from(*new_idx).unwrap_or(-1);
                surviving_mappings.push(esp_authoring_core::nvnm::NvnmCoverTriangleMapping {
                    cover: m.cover,
                    triangle: new_tri,
                });
            }
        }
        let mut cover_keep: HashSet<u16> = HashSet::new();
        for m in &surviving_mappings {
            cover_keep.insert(m.cover);
        }
        let mut new_cover: Vec<esp_authoring_core::nvnm::NvnmCoverEntry> = Vec::new();
        let mut cover_remap: HashMap<u16, u16> = HashMap::new();
        for (idx, c) in source.cover_array.iter().enumerate() {
            let src_cover = idx as u16;
            if !cover_keep.contains(&src_cover) {
                continue;
            }
            let new_idx = new_cover.len() as u16;
            cover_remap.insert(src_cover, new_idx);
            new_cover.push(*c);
        }
        cover_array = new_cover;
        cover_triangle_mappings = surviving_mappings
            .into_iter()
            .filter_map(|m| {
                cover_remap.get(&m.cover).map(|&new_cover| {
                    esp_authoring_core::nvnm::NvnmCoverTriangleMapping {
                        cover: new_cover,
                        triangle: m.triangle,
                    }
                })
            })
            .collect();
    }

    let waypoints: Vec<esp_authoring_core::nvnm::NvnmWaypoint> = if identity_finalize {
        source.waypoints.clone()
    } else {
        source
            .waypoints
            .iter()
            .filter_map(|w| {
                if w.triangle < 0 {
                    return Some(*w);
                }
                let src_idx = w.triangle as usize;
                let new_idx = index_map.get(src_idx).copied().flatten()?;
                let new_tri = i16::try_from(new_idx).ok()?;
                Some(esp_authoring_core::nvnm::NvnmWaypoint {
                    triangle: new_tri,
                    ..*w
                })
            })
            .collect()
    };

    // The CK's Finalize always rebuilds the grid: the FO76 source grid leaves cells under-indexed and triggers
    // PATHFINDING warnings. divisor == 0 means no grid; pass it through.
    let grid = if source.grid.divisor == 0 {
        source.grid.clone()
    } else {
        rebuild_nvnm_grid_fo4(&source.grid, &source.vertices, &finalized.triangles)
    };

    // Negative anchor indices (the no-anchor sentinel) and form_id filtering pass through; the caller
    // filters own-plugin refs.
    let door_refs: Vec<NvnmDoorRef> = if identity_finalize {
        source.door_refs.clone()
    } else {
        source
            .door_refs
            .iter()
            .filter_map(|d| {
                if d.triangle_index < 0 {
                    return Some(*d);
                }
                let src_idx = d.triangle_index as usize;
                let new_idx = index_map.get(src_idx).copied().flatten()?;
                let new_tri = i16::try_from(new_idx).ok()?;
                Some(NvnmDoorRef {
                    triangle_index: new_tri,
                    ..*d
                })
            })
            .collect()
    };

    NvnmRegeneratedTrailing {
        cover_array,
        cover_triangle_mappings,
        waypoints,
        grid,
        door_refs,
    }
}

fn add_external_final_link_pair_with_stats(
    finalized: &mut HashMap<u32, NvnmFinalizedPayload>,
    left: NvnmFinalEdgeRef,
    right: NvnmFinalEdgeRef,
    stats: &mut NavmeshFinalizeStats,
) -> Result<(), ConversionError> {
    let left_payload = finalized
        .get(&left.form_id)
        .ok_or_else(|| ConversionError::Missing(format!("missing finalized NAVM {:08X}", left.form_id)))?;
    let right_payload = finalized
        .get(&right.form_id)
        .ok_or_else(|| ConversionError::Missing(format!("missing finalized NAVM {:08X}", right.form_id)))?;
    if left_payload.triangles[left.triangle].links[left.slot] >= 0
        || right_payload.triangles[right.triangle].links[right.slot] >= 0
    {
        return Ok(());
    }
    if left_payload.edge_rows.len() >= NVNM_MAX_FO4_EDGE_ROWS
        || right_payload.edge_rows.len() >= NVNM_MAX_FO4_EDGE_ROWS
    {
        stats.external_link_caps_hit += 1;
        return Ok(());
    }

    add_external_final_link(finalized, left, right)?;
    add_external_final_link(finalized, right, left)?;
    Ok(())
}

fn add_external_final_link(
    finalized: &mut HashMap<u32, NvnmFinalizedPayload>,
    from: NvnmFinalEdgeRef,
    to: NvnmFinalEdgeRef,
) -> Result<(), ConversionError> {
    let payload = finalized
        .get_mut(&from.form_id)
        .ok_or_else(|| ConversionError::Missing(format!("missing finalized NAVM {:08X}", from.form_id)))?;
    if payload.triangles[from.triangle].links[from.slot] >= 0 {
        return Ok(());
    }
    if payload.edge_rows.len() >= NVNM_MAX_FO4_EDGE_ROWS {
        return Ok(());
    }
    let row_index = checked_i16_target(payload.edge_rows.len(), "NVNM edge link row")?;
    let target_triangle = checked_i16_target(to.triangle, "NVNM external triangle link")?;
    payload
        .edge_rows
        .push(portal_row_bytes(to.form_id, target_triangle, to.slot as u8));
    payload.triangles[from.triangle].links[from.slot] = row_index;
    payload.triangles[from.triangle].flags |= nvnm_edge_extra_info_flag(from.slot);
    Ok(())
}

fn portal_row_bytes(navmesh: u32, triangle: i16, edge: u8) -> [u8; 11] {
    let mut row = [0u8; 11];
    row[4..8].copy_from_slice(&navmesh.to_le_bytes());
    row[8..10].copy_from_slice(&triangle.to_le_bytes());
    row[10] = edge;
    row
}

fn global_triangle_edge(
    snapshot: &NvnmPortalSnapshot,
    vertices: [u16; 3],
    slot: usize,
) -> Result<[NvnmEdgePoint; 2], ConversionError> {
    let edge = triangle_edge_vertices_target(vertices, slot);
    let a = snapshot
        .vertices
        .get(edge[0] as usize)
        .ok_or_else(|| ConversionError::InvalidData(format!("NVNM triangle vertex {} exceeds vertex array", edge[0])))?;
    let b = snapshot
        .vertices
        .get(edge[1] as usize)
        .ok_or_else(|| ConversionError::InvalidData(format!("NVNM triangle vertex {} exceeds vertex array", edge[1])))?;
    Ok([
        quantized_edge_point(snapshot, *a),
        quantized_edge_point(snapshot, *b),
    ])
}

fn projected_triangle_cross_z_target(a: NvnmVertex, b: NvnmVertex, c: NvnmVertex) -> f64 {
    let ab_x = (b.x - a.x) as f64;
    let ab_y = (b.y - a.y) as f64;
    let ac_x = (c.x - a.x) as f64;
    let ac_y = (c.y - a.y) as f64;
    ab_x * ac_y - ab_y * ac_x
}

fn quantized_edge_point(snapshot: &NvnmPortalSnapshot, vertex: NvnmVertex) -> NvnmEdgePoint {
    let (x, y) = if let Some((cell_x, cell_y)) = snapshot.exterior_cell {
        if snapshot.worldspace_xy || nvnm_vertex_uses_worldspace_xy((cell_x, cell_y), vertex) {
            (vertex.x, vertex.y)
        } else {
            (
                vertex.x + cell_x as f32 * NVNM_WORLDSPACE_CELL_SIZE,
                vertex.y + cell_y as f32 * NVNM_WORLDSPACE_CELL_SIZE,
            )
        }
    } else {
        (vertex.x, vertex.y)
    };
    NvnmEdgePoint {
        x: (x * NVNM_EDGE_POINT_SCALE).round() as i64,
        y: (y * NVNM_EDGE_POINT_SCALE).round() as i64,
        z: (vertex.z * NVNM_EDGE_POINT_SCALE).round() as i64,
    }
}

fn nvnm_vertex_uses_worldspace_xy(cell: (i16, i16), vertex: NvnmVertex) -> bool {
    let (cell_x, cell_y) = cell;
    let origin_x = cell_x as f32 * NVNM_WORLDSPACE_CELL_SIZE;
    let origin_y = cell_y as f32 * NVNM_WORLDSPACE_CELL_SIZE;
    (cell_x != 0 && (vertex.x - origin_x).abs() < vertex.x.abs())
        || (cell_y != 0 && (vertex.y - origin_y).abs() < vertex.y.abs())
}

fn normalized_global_edge_key(
    parent: NvnmPortalParent,
    oriented: [NvnmEdgePoint; 2],
) -> NvnmGlobalEdgeKey {
    if oriented[0] <= oriented[1] {
        NvnmGlobalEdgeKey {
            parent,
            a: oriented[0],
            b: oriented[1],
        }
    } else {
        NvnmGlobalEdgeKey {
            parent,
            a: oriented[1],
            b: oriented[0],
        }
    }
}

fn normalized_local_edge(oriented: [u16; 2]) -> [u16; 2] {
    if oriented[0] <= oriented[1] {
        oriented
    } else {
        [oriented[1], oriented[0]]
    }
}

fn opposite_global_edges(left: [NvnmEdgePoint; 2], right: [NvnmEdgePoint; 2]) -> bool {
    left[0] == right[1] && left[1] == right[0]
}

fn opposite_local_edges(left: [u16; 2], right: [u16; 2]) -> bool {
    left[0] == right[1] && left[1] == right[0]
}

fn checked_i16_target(value: usize, label: &str) -> Result<i16, ConversionError> {
    i16::try_from(value).map_err(|_| ConversionError::InvalidData(format!("{label} exceeds i16")))
}

fn nvnm_edge_extra_info_flag(slot: usize) -> u16 {
    NVNM_TRIANGLE_EDGE_EXTRA_INFO_FLAGS[slot]
}

fn triangle_edge_vertices_target(vertices: [u16; 3], slot: usize) -> [u16; 2] {
    match slot {
        0 => [vertices[0], vertices[1]],
        1 => [vertices[1], vertices[2]],
        2 => [vertices[2], vertices[0]],
        _ => unreachable!("triangle edge slot is always 0..3"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn portal_snapshot(data: &[u8]) -> NvnmPortalSnapshot {
        let parsed = parse_nvnm(data).expect("NVNM payload");
        portal_snapshot_from_payload(parsed)
    }

    fn finalized_nvnm(
        form_id: u32,
        data: &[u8],
        snapshots: &HashMap<u32, NvnmPortalSnapshot>,
    ) -> NvnmPayload {
        let (finalized, _stats) =
            finalize_navmesh_links_with_stats(snapshots).expect("NAVM finalization");
        let payload = finalized.get(&form_id).expect("finalized NAVM");
        let rewritten = rewrite_finalized_nvnm_portal_payload(data, payload)
            .expect("rewrite finalized NVNM")
            .unwrap_or_else(|| data.to_vec());
        parse_nvnm(&rewritten).expect("rewritten NVNM")
    }

    fn payload_triangle_cross_z(payload: &NvnmPayload, triangle_index: usize) -> f64 {
        let triangle = payload.triangles[triangle_index];
        let [a, b, c] = triangle.vertices;
        projected_triangle_cross_z_target(
            payload.vertices[a as usize],
            payload.vertices[b as usize],
            payload.vertices[c as usize],
        )
    }

    fn nvnm_mesh(
        parent_world: u32,
        cell: (i16, i16),
        vertices: &[(f32, f32, f32)],
        triangles: &[([u16; 3], [i16; 3], u16)],
        edge_links: &[[u8; 11]],
    ) -> Vec<u8> {
        nvnm_mesh_with_door_refs(parent_world, cell, vertices, triangles, edge_links, &[])
    }

    fn nvnm_mesh_with_door_refs(
        parent_world: u32,
        cell: (i16, i16),
        vertices: &[(f32, f32, f32)],
        triangles: &[([u16; 3], [i16; 3], u16)],
        edge_links: &[[u8; 11]],
        door_refs: &[(i16, u32)],
    ) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(&15_u32.to_le_bytes());
        data.extend_from_slice(&0_u32.to_le_bytes());
        data.extend_from_slice(&parent_world.to_le_bytes());
        if parent_world == 0 {
            data.extend_from_slice(&0_u32.to_le_bytes());
        } else {
            data.extend_from_slice(&cell.1.to_le_bytes());
            data.extend_from_slice(&cell.0.to_le_bytes());
        }
        data.extend_from_slice(&(vertices.len() as u32).to_le_bytes());
        for &(x, y, z) in vertices {
            data.extend_from_slice(&x.to_le_bytes());
            data.extend_from_slice(&y.to_le_bytes());
            data.extend_from_slice(&z.to_le_bytes());
        }
        data.extend_from_slice(&(triangles.len() as u32).to_le_bytes());
        for (vertices, links, flags) in triangles {
            for vertex in vertices {
                data.extend_from_slice(&vertex.to_le_bytes());
            }
            for link in *links {
                data.extend_from_slice(&link.to_le_bytes());
            }
            data.extend_from_slice(&0.0_f32.to_le_bytes());
            data.push(0);
            data.extend_from_slice(&flags.to_le_bytes());
            data.extend_from_slice(&0_u16.to_le_bytes());
        }
        data.extend_from_slice(&(edge_links.len() as u32).to_le_bytes());
        for row in edge_links {
            data.extend_from_slice(row);
        }
        data.extend_from_slice(&(door_refs.len() as u32).to_le_bytes());
        for (triangle, door_ref) in door_refs {
            data.extend_from_slice(&triangle.to_le_bytes());
            data.extend_from_slice(&0_u32.to_le_bytes());
            data.extend_from_slice(&door_ref.to_le_bytes());
        }
        // Empty cover_array, cover_triangle_mappings and waypoints (count 0 each), then navmesh_grid (divisor 0).
        for _ in 0..4 {
            data.extend_from_slice(&0_u32.to_le_bytes());
        }
        data
    }

    fn edge_link_target(row: &NvnmEdgeLink) -> (u32, i16, u8) {
        (
            u32::from_le_bytes(row.row[4..8].try_into().unwrap()),
            i16::from_le_bytes(row.row[8..10].try_into().unwrap()),
            row.row[10],
        )
    }

    fn door_link_refs(data: &[u8]) -> Vec<u32> {
        let parsed = parse_nvnm(data).expect("NVNM payload");
        parsed
            .door_refs
            .iter()
            .map(|d| d.door_ref_form_id)
            .collect()
    }

    #[test]
    fn navmesh_finalizer_rebuilds_missing_reciprocal_portals_from_geometry() {
        let a = nvnm_mesh(
            0,
            (0, 0),
            &[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (0.0, 10.0, 0.0)],
            &[([0, 1, 2], [-1, -1, -1], 0)],
            &[],
        );
        let b = nvnm_mesh(
            0,
            (0, 0),
            &[(10.0, 0.0, 0.0), (0.0, 0.0, 0.0), (10.0, -10.0, 0.0)],
            &[([0, 1, 2], [-1, -1, -1], 0)],
            &[],
        );
        let snapshots = HashMap::from([(0x100, portal_snapshot(&a)), (0x200, portal_snapshot(&b))]);

        let a = finalized_nvnm(0x100, &a, &snapshots);
        let b = finalized_nvnm(0x200, &b, &snapshots);

        assert_eq!(a.edge_links.len(), 1);
        assert_eq!(b.edge_links.len(), 1);
        assert_eq!(edge_link_target(&a.edge_links[0]), (0x200, 0, 0));
        assert_eq!(edge_link_target(&b.edge_links[0]), (0x100, 0, 0));
        assert_eq!(a.triangles[0].links[0], 0);
        assert_eq!(b.triangles[0].links[0], 0);
        assert_ne!(a.triangles[0].flags & nvnm_edge_extra_info_flag(0), 0);
        assert_ne!(b.triangles[0].flags & nvnm_edge_extra_info_flag(0), 0);
    }

    #[test]
    fn navmesh_finalizer_preserves_legacy_exterior_slot_two_to_slot_one_portal() {
        let a = nvnm_mesh(
            0x000821,
            (0, 0),
            &[(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0)],
            &[([0, 1, 2], [-1, -1, 0], nvnm_edge_extra_info_flag(2))],
            &[portal_row_bytes(0x000922, 0, 1)],
        );
        let b = nvnm_mesh(
            0x000821,
            (0, 0),
            &[(-1.0, 0.0, 0.0), (0.0, 0.0, 0.0), (0.0, 1.0, 0.0)],
            &[([0, 1, 2], [-1, 0, -1], nvnm_edge_extra_info_flag(1))],
            &[portal_row_bytes(0x000921, 0, 2)],
        );
        let snapshots = HashMap::from([
            (0x000921, portal_snapshot(&a)),
            (0x000922, portal_snapshot(&b)),
        ]);

        let a = finalized_nvnm(0x000921, &a, &snapshots);
        let b = finalized_nvnm(0x000922, &b, &snapshots);

        assert_eq!(a.edge_links.len(), 1);
        assert_eq!(b.edge_links.len(), 1);
        assert_eq!(edge_link_target(&a.edge_links[0]), (0x000922, 0, 1));
        assert_eq!(edge_link_target(&b.edge_links[0]), (0x000921, 0, 2));
        assert_eq!(a.triangles[0].links[2], 0);
        assert_eq!(b.triangles[0].links[1], 0);
    }

    #[test]
    fn navmesh_finalizer_does_not_touch_existing_external_links() {
        let a = nvnm_mesh(
            0,
            (0, 0),
            &[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (0.0, 10.0, 0.0)],
            &[([0, 1, 2], [0, -1, -1], nvnm_edge_extra_info_flag(0))],
            &[portal_row_bytes(0x200, 0, 0)],
        );
        let b = nvnm_mesh(
            0,
            (0, 0),
            &[(10.0, 0.0, 0.0), (0.0, 0.0, 0.0), (10.0, -10.0, 0.0)],
            &[([0, 1, 2], [0, -1, -1], nvnm_edge_extra_info_flag(0))],
            &[portal_row_bytes(0x100, 0, 0)],
        );
        let snapshots = HashMap::from([(0x100, portal_snapshot(&a)), (0x200, portal_snapshot(&b))]);

        let (finalized, stats) =
            finalize_navmesh_links_with_stats(&snapshots).expect("NAVM finalization");

        assert_eq!(stats.navmeshes_touched, 0);
        assert!(
            rewrite_finalized_nvnm_portal_payload(&a, finalized.get(&0x100).unwrap())
                .expect("rewrite finalized NVNM")
                .is_none()
        );
        assert!(
            rewrite_finalized_nvnm_portal_payload(&b, finalized.get(&0x200).unwrap())
                .expect("rewrite finalized NVNM")
                .is_none()
        );
    }

    #[test]
    fn navmesh_finalizer_matches_exterior_cell_local_boundary_edges() {
        let a = nvnm_mesh(
            0x800,
            (0, 0),
            &[(2048.0, 0.0, 0.0), (2048.0, 10.0, 0.0), (2000.0, 0.0, 0.0)],
            &[([0, 1, 2], [-1, -1, -1], 0)],
            &[],
        );
        let b = nvnm_mesh(
            0x800,
            (1, 0),
            &[
                (-2048.0, 10.0, 0.0),
                (-2048.0, 0.0, 0.0),
                (-2000.0, 0.0, 0.0),
            ],
            &[([0, 1, 2], [-1, -1, -1], 0)],
            &[],
        );
        let snapshots = HashMap::from([(0x100, portal_snapshot(&a)), (0x200, portal_snapshot(&b))]);

        let a = finalized_nvnm(0x100, &a, &snapshots);
        let b = finalized_nvnm(0x200, &b, &snapshots);

        assert_eq!(edge_link_target(&a.edge_links[0]), (0x200, 0, 0));
        assert_eq!(edge_link_target(&b.edge_links[0]), (0x100, 0, 0));
    }

    /// Navmesh pairs the Creation Kit reports as "have at least one edge in common but are not connected"
    /// (`sub_EF85D0`): neighbouring cells, no link at all on either edge, both along the shared border, reversed
    /// ends inside the portal vertex distances.
    fn unconnected_border_pairs(payloads: &HashMap<u32, NvnmPayload>) -> usize {
        let mut borders = BTreeMap::<NvnmCellBorder, [BTreeMap<u32, Vec<[NvnmEdgePoint; 2]>>; 2]>::new();
        for (form_id, payload) in payloads {
            let mut snapshot = portal_snapshot_from_payload(payload.clone());
            snapshot.worldspace_xy = true;
            for triangle in &payload.triangles {
                for slot in 0..3 {
                    if triangle.links[slot] != -1 {
                        continue;
                    }
                    let edge = global_triangle_edge(&snapshot, triangle.vertices, slot).unwrap();
                    for (border, side) in cell_borders_of_edge(&snapshot, edge) {
                        borders.entry(border).or_default()[side].entry(*form_id).or_default().push(edge);
                    }
                }
            }
        }
        let common = |a: &Vec<[NvnmEdgePoint; 2]>, b: &Vec<[NvnmEdgePoint; 2]>| a.iter().any(|e| b.iter().any(|f| portal_edge_gap(*e, *f).is_some()));
        borders.values().map(|[below, above]| below.values().map(|a| above.values().filter(|b| common(a, b)).count()).sum::<usize>()).sum()
    }

    /// The reported WastelandNV pair 169888 / 17B369: the facing border edges end one unit apart.
    #[test]
    fn navmesh_finalizer_links_border_edges_inside_the_creation_kit_portal_distances() {
        let triangles = [([0, 1, 2], [-1, -1, -1], 0), ([3, 4, 5], [-1, -1, -1], 0)];
        let north = |x: f32| nvnm_mesh(
            0x800,
            (4, 1),
            &[
                (x, 4096.0, 5232.0), (20480.0, 4096.0, 5232.0), (20300.0, 4300.0, 5232.0),
                (19400.0, 4096.0, 5232.0), (19600.0, 4096.0, 5232.0), (19500.0, 4300.0, 5232.0),
            ],
            &triangles,
            &[],
        );
        let south = nvnm_mesh(
            0x800,
            (4, 0),
            &[
                (20480.0, 4096.0, 5232.0), (20182.0, 4096.0, 5232.0), (20300.0, 3900.0, 5232.0),
                (19600.0, 4096.0, 5232.0), (19400.0, 4096.0, 5232.0), (19500.0, 3900.0, 5232.0),
            ],
            &triangles,
            &[],
        );
        let finalize = |north: &[u8]| {
            let snapshots = HashMap::from([(0x100, portal_snapshot(north)), (0x200, portal_snapshot(&south))]);
            let (finalized, stats) = finalize_navmesh_links_with_stats(&snapshots).expect("NAVM finalization");
            let linked = [(0x100, north), (0x200, south.as_slice())].into_iter().map(|(form_id, bytes)| {
                let bytes = rewrite_finalized_nvnm_portal_payload(bytes, &finalized[&form_id])
                    .expect("NAVM rewrite")
                    .expect("changed NAVM");
                (form_id, parse_nvnm(&bytes).expect("rewritten NVNM"))
            }).collect::<HashMap<_, _>>();
            (linked, stats)
        };

        let (linked, stats) = finalize(&north(20183.0));
        for (id, other) in [(0x100, 0x200), (0x200, 0x100)] {
            let mesh = &linked[&id];
            assert_eq!(mesh.edge_links.iter().map(edge_link_target).collect::<Vec<_>>(), [(other, 1, 0), (other, 0, 0)]);
            assert_eq!(mesh.triangles[0].links, [1, -1, -1]);
            assert_eq!(mesh.triangles[1].links, [0, -1, -1]);
            assert_eq!(mesh.triangles[0].flags & 0x0007, 0x0001);
            assert_eq!(mesh.triangles[1].flags & 0x0007, 0x0001);
        }
        assert_eq!(stats.external_links_added, 4);
        assert_eq!(stats.missing_external_links, 2);
        assert_eq!(stats.residual_warning_count(), 2);
        assert_eq!(unconnected_border_pairs(&linked), 0);

        // 16 units apart is where the Creation Kit stops calling two edges common.
        let (apart, stats) = finalize(&north(20198.0));
        assert!(apart.values().all(|payload| payload.edge_links.len() == 1));
        assert_eq!(stats.external_links_added, 2);
        assert_eq!(stats.residual_warning_count(), 2);
        assert_eq!(unconnected_border_pairs(&apart), 0);
    }

    /// Offline check of a converted plugin (`NAVMESH_PLUGIN`): the pairs the Creation Kit would report, as
    /// written and after this finalizer with worldspace vertices.
    /// `cargo test -p conv_world --lib real_plugin_unconnected -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the converted plugin named by NAVMESH_PLUGIN"]
    fn real_plugin_unconnected_border_pairs() {
        let path = std::env::var("NAVMESH_PLUGIN").expect("NAVMESH_PLUGIN");
        let plugin = conv_core::plugin::Plugin::open(std::path::Path::new(&path)).expect("open plugin");
        let records: Vec<(u32, Vec<u8>)> = plugin
            .form_ids(b"NAVM")
            .iter()
            .filter_map(|id| plugin.read(*id))
            .filter_map(|record| record.first(b"NVNM").filter(|data| !data.is_empty()).map(|data| (record.form_id, data.to_vec())))
            .collect();
        let borrowed: Vec<(u32, &[u8])> = records.iter().map(|(id, data)| (*id, data.as_slice())).collect();
        let written: HashMap<u32, NvnmPayload> = borrowed.iter().map(|(id, data)| (*id, parse_nvnm(data).expect("NVNM"))).collect();
        let links = |payloads: &HashMap<u32, NvnmPayload>| payloads.values().map(|p| p.edge_links.len()).sum::<usize>();
        eprintln!("as written: {} navmeshes, {} edge links, {} unconnected border pairs", written.len(), links(&written), unconnected_border_pairs(&written));

        let snapshots = collect_worldspace_portal_snapshots(&borrowed).expect("snapshots");
        let (finalized, stats) = finalize_navmesh_links_with_stats(&snapshots).expect("finalize");
        let refinalized: HashMap<u32, NvnmPayload> = borrowed
            .iter()
            .map(|(id, data)| {
                let rewritten = rewrite_finalized_nvnm_portal_payload(data, &finalized[id]).expect("rewrite").unwrap_or_else(|| data.to_vec());
                (*id, parse_nvnm(&rewritten).expect("NVNM"))
            })
            .collect();
        let pairs = unconnected_border_pairs(&refinalized);
        eprintln!("refinalized: {} edge links, {pairs} unconnected border pairs, {stats:?}", links(&refinalized));
        let link_set = |payloads: &HashMap<u32, NvnmPayload>| -> HashSet<(u32, usize, usize, (u32, i16, u8))> {
            let rows = |id: u32, p: &NvnmPayload| -> Vec<_> {
                let linked = |t: &NvnmTriangle, s: usize| (t.flags & (1 << s) != 0).then(|| p.edge_links.get(t.links[s] as usize)).flatten();
                p.triangles.iter().enumerate().flat_map(|(i, t)| (0..3).filter_map(move |s| linked(t, s).map(|row| (id, i, s, edge_link_target(row))))).collect()
            };
            payloads.iter().flat_map(|(id, p)| rows(*id, p)).collect()
        };
        let (before, after) = (link_set(&written), link_set(&refinalized));
        let mut lost: Vec<_> = before.difference(&after).collect();
        lost.sort_unstable();
        eprintln!("links as written that the refinalized plugin no longer has: {} {:X?}", lost.len(), &lost[..lost.len().min(6)]);
        assert_eq!(pairs, 0);
    }

    #[test]
    fn navmesh_finalizer_stats_and_payload_pinned() {
        let a = nvnm_mesh(
            0x800,
            (0, 0),
            &[(2048.0, 0.0, 0.0), (2048.0, 10.0, 0.0), (2000.0, 0.0, 0.0)],
            &[([0, 1, 2], [-1, -1, -1], 0)],
            &[],
        );
        let b = nvnm_mesh(
            0x800,
            (1, 0),
            &[
                (-2048.0, 10.0, 0.0),
                (-2048.0, 0.0, 0.0),
                (-2000.0, 0.0, 0.0),
            ],
            &[([0, 1, 2], [-1, -1, -1], 0)],
            &[],
        );
        // C: two opposite-wound triangles sharing an unlinked edge (the missing-internal-links path).
        let c = nvnm_mesh(
            0x800,
            (0, 1),
            &[
                (0.0, 0.0, 0.0),
                (10.0, 0.0, 0.0),
                (0.0, 10.0, 0.0),
                (10.0, 10.0, 0.0),
            ],
            &[([0, 1, 2], [-1, -1, -1], 0), ([2, 1, 3], [-1, -1, -1], 0)],
            &[],
        );
        let snapshots = HashMap::from([
            (0x100, portal_snapshot(&a)),
            (0x200, portal_snapshot(&b)),
            (0x300, portal_snapshot(&c)),
        ]);

        let (finalized, stats) =
            finalize_navmesh_links_with_stats(&snapshots).expect("NAVM finalization");

        let mut digest = String::new();
        let mut form_ids: Vec<u32> = finalized.keys().copied().collect();
        form_ids.sort_unstable();
        for form_id in form_ids {
            let payload = &finalized[&form_id];
            digest.push_str(&format!(
                "{form_id:06X} tris={:?} edges={:02X?}\n",
                payload.triangles, payload.edge_rows
            ));
        }

        assert_eq!(
            stats,
            NavmeshFinalizeStats {
                navmeshes_seen: 3,
                navmeshes_touched: 3,
                missing_internal_links: 2,
                external_links_added: 2,
                missing_external_links: 2,
                ..NavmeshFinalizeStats::default()
            },
            "pinned stats changed"
        );
        let expected_digest = "\
000100 tris=[NvnmFinalizedTriangle { vertices: [0, 1, 2], links: [0, -1, -1], flags: 1 }] edges=[[00, 00, 00, 00, 00, 02, 00, 00, 00, 00, 00]]\n\
000200 tris=[NvnmFinalizedTriangle { vertices: [0, 1, 2], links: [0, -1, -1], flags: 1 }] edges=[[00, 00, 00, 00, 00, 01, 00, 00, 00, 00, 00]]\n\
000300 tris=[NvnmFinalizedTriangle { vertices: [0, 1, 2], links: [-1, 1, -1], flags: 0 }, NvnmFinalizedTriangle { vertices: [2, 1, 3], links: [0, -1, -1], flags: 0 }] edges=[]\n";
        assert_eq!(digest, expected_digest, "pinned finalized payload changed");
    }

    #[test]
    fn navmesh_finalizer_leaves_same_direction_overlap_edge_unlinked() {
        // Two upfacing triangles share edge {0,1} in the same 2D direction: projection overlap (FO76 sliver fans),
        // not a steep fold. The CK rejects linking such a pair, so both stay upfacing and the edge stays unlinked.
        let mesh = nvnm_mesh(
            0,
            (0, 0),
            &[
                (0.0, 0.0, 0.0),
                (10.0, 0.0, 0.0),
                (0.0, 10.0, 0.0),
                (2.0, 10.0, 100.0),
            ],
            &[([0, 1, 2], [-1, -1, -1], 0), ([0, 1, 3], [-1, -1, -1], 0)],
            &[],
        );
        let snapshots = HashMap::from([(0x100, portal_snapshot(&mesh))]);

        let parsed = finalized_nvnm(0x100, &mesh, &snapshots);

        assert!(
            payload_triangle_cross_z(&parsed, 0) > 0.0,
            "triangle 0 must stay upfacing"
        );
        assert!(
            payload_triangle_cross_z(&parsed, 1) > 0.0,
            "triangle 1 must stay upfacing"
        );
        assert!(!parsed.triangles[0].links.contains(&1));
        assert!(!parsed.triangles[1].links.contains(&0));
        assert_eq!(parsed.triangles[0].flags & 0x0007, 0);
        assert_eq!(parsed.triangles[1].flags & 0x0007, 0);
        assert!(parsed.edge_links.is_empty());
    }

    #[test]
    fn navmesh_finalizer_flips_fo76_07390d37_triangle_234_shape() {
        let mesh = nvnm_mesh(
            0x0725DA15,
            (5, -21),
            &[
                (21504.0, -86016.0, 29961.046875),
                (21696.0, -85752.0, 29897.67578125),
                (21768.0, -86016.0, 29985.236328125),
                (21504.0, -85752.0, 29887.55859375),
            ],
            &[([1, 0, 3], [-1, -1, -1], 0), ([0, 1, 2], [-1, -1, -1], 0)],
            &[],
        );
        let snapshots = HashMap::from([(0x07390D37, portal_snapshot(&mesh))]);

        let parsed = finalized_nvnm(0x07390D37, &mesh, &snapshots);

        assert!(payload_triangle_cross_z(&parsed, 0) > 0.0);
        assert!(payload_triangle_cross_z(&parsed, 1) > 0.0);
        assert!(parsed.triangles[0].links.contains(&1));
        assert!(parsed.triangles[1].links.contains(&0));
    }

    #[test]
    fn navmesh_finalizer_drops_missing_own_plugin_door_portals() {
        let mesh = nvnm_mesh_with_door_refs(
            0,
            (0, 0),
            &[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (0.0, 10.0, 0.0)],
            &[([0, 1, 2], [-1, -1, -1], 0)],
            &[],
            &[(0, 0x01000100), (0, 0x01000200), (0, 0x00000300)],
        );
        let snapshots = HashMap::from([(0x100, portal_snapshot(&mesh))]);
        let (finalized, _stats) =
            finalize_navmesh_links_with_stats(&snapshots).expect("NAVM finalization");
        let valid_door_refs = HashSet::from([0x01000100]);

        let rewritten = rewrite_finalized_nvnm_portal_payload_with_door_refs(
            &mesh,
            finalized.get(&0x100).expect("finalized NAVM"),
            1,
            &valid_door_refs,
        )
        .expect("rewrite finalized NVNM")
        .expect("door portal filter should rewrite");

        assert_eq!(door_link_refs(&rewritten), vec![0x01000100, 0x00000300]);
    }

    #[test]
    fn boundary_columns_report_invalid_geometry_in_form_id_order() {
        let mesh = |x, bad| nvnm_mesh(
            0, (0, 0), &[(x, 0.0, 0.0), (x, 1.0, 0.0)],
            &[([0, 1, bad], [-1; 3], 0)], &[],
        );
        let (east, west) = (mesh(4096.0, 9), mesh(-4096.0, 6));
        let snapshots = collect_worldspace_portal_snapshots(&[(0x200, &west), (0x100, &east)]).unwrap();
        let error = finalize_navmesh_links_with_stats(&snapshots).unwrap_err();
        assert!(error.to_string().contains("NVNM triangle vertex 9 exceeds vertex array"));
    }

    #[test]
    fn exact_portal_rows_fill_in_global_edge_order_across_cell_columns() {
        let mesh = |north: bool| {
            let mut vertices = Vec::new();
            let mut triangles = Vec::new();
            for x in (-128..=128).rev() {
                let x = x as f32 * 64.0;
                let first = vertices.len() as u16;
                if north {
                    vertices.extend([(x, 0.0, 0.0), (x + 1.0, 0.0, 0.0), (x, 1.0, 0.0)]);
                } else {
                    vertices.extend([(x + 1.0, 0.0, 0.0), (x, 0.0, 0.0), (x, -1.0, 0.0)]);
                }
                triangles.push(([first, first + 1, first + 2], [-1; 3], 0));
            }
            nvnm_mesh(0, (0, 0), &vertices, &triangles, &[])
        };
        let (a, b) = (mesh(true), mesh(false));
        let snapshots = collect_worldspace_portal_snapshots(&[(0x200, &b), (0x100, &a)]).unwrap();
        let (finalized, stats) = finalize_navmesh_links_with_stats(&snapshots).unwrap();
        assert_eq!(stats.external_link_caps_hit, 2);
        assert_eq!(stats.missing_external_links, 514);
        for (id, neighbor) in [(0x100, 0x200), (0x200, 0x100)] {
            let expected: Vec<_> = (2..=256).rev().map(|i| portal_row_bytes(neighbor, i, 0)).collect();
            assert_eq!(finalized[&id].edge_rows, expected);
        }
    }

    #[test]
    fn navmesh_diagnostics_and_finalizer_report_bad_internal_links() {
        let mesh = nvnm_mesh(
            0,
            (0, 0),
            &[
                (0.0, 0.0, 0.0),
                (10.0, 0.0, 0.0),
                (0.0, 10.0, 0.0),
                (100.0, 100.0, 0.0),
                (110.0, 100.0, 0.0),
                (100.0, 110.0, 0.0),
            ],
            &[([0, 1, 2], [1, -1, -1], 0), ([3, 4, 5], [0, -1, -1], 0)],
            &[],
        );
        let snapshots = HashMap::from([(0x762D933, portal_snapshot(&mesh))]);

        let (finalized, stats) =
            finalize_navmesh_links_with_stats(&snapshots).expect("NAVM finalization");
        let payload = finalized.get(&0x762D933).expect("finalized payload");

        assert_eq!(stats.bad_internal_links, 2);
        assert_eq!(stats.linked_edge_vertex_mismatches, 2);
        assert_eq!(stats.navmeshes_touched, 1);
        assert_eq!(payload.triangles[0].links, [-1, -1, -1]);
        assert_eq!(payload.triangles[1].links, [-1, -1, -1]);

        let mesh = nvnm_mesh(
            0,
            (0, 0),
            &[
                (0.0, 0.0, 0.0),
                (10.0, 0.0, 0.0),
                (0.0, 10.0, 0.0),
                (100.0, 100.0, 0.0),
                (110.0, 100.0, 0.0),
                (100.0, 110.0, 0.0),
            ],
            &[([0, 1, 2], [1, -1, -1], 0), ([3, 4, 5], [0, -1, -1], 0)],
            &[],
        );
        let snapshots = HashMap::from([(0x762D933, portal_snapshot(&mesh))]);

        let stats = diagnose_navmesh_links(&snapshots).expect("NAVM diagnostics");

        assert_eq!(stats.navmeshes_seen, 1);
        assert_eq!(stats.bad_internal_links, 2);
        assert_eq!(stats.linked_edge_vertex_mismatches, 2);
        assert_eq!(stats.missing_internal_links, 0);
    }

    #[test]
    fn navmesh_finalizer_reports_ambiguous_external_edges_once() {
        let a = nvnm_mesh(
            0,
            (0, 0),
            &[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (0.0, 10.0, 0.0)],
            &[([0, 1, 2], [-1, -1, -1], 0)],
            &[],
        );
        let b = nvnm_mesh(
            0,
            (0, 0),
            &[(10.0, 0.0, 0.0), (0.0, 0.0, 0.0), (10.0, -10.0, 0.0)],
            &[([0, 1, 2], [-1, -1, -1], 0)],
            &[],
        );
        let c = nvnm_mesh(
            0,
            (0, 0),
            &[(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (5.0, 10.0, 0.0)],
            &[([0, 1, 2], [-1, -1, -1], 0)],
            &[],
        );
        let snapshots = HashMap::from([
            (0x100, portal_snapshot(&a)),
            (0x200, portal_snapshot(&b)),
            (0x300, portal_snapshot(&c)),
        ]);

        let diagnostic_stats = diagnose_navmesh_links(&snapshots).expect("NAVM diagnostics");
        let (_finalized, finalizer_stats) =
            finalize_navmesh_links_with_stats(&snapshots).expect("NAVM finalization");

        assert_eq!(diagnostic_stats.ambiguous_external_edges, 3);
        assert_eq!(
            finalizer_stats.ambiguous_external_edges,
            diagnostic_stats.ambiguous_external_edges
        );
    }

    fn finalized_from_source(source: &NvnmPayload) -> NvnmFinalizedPayload {
        let triangles = source
            .triangles
            .iter()
            .map(|t| NvnmFinalizedTriangle {
                vertices: t.vertices,
                links: t.links,
                flags: t.flags,
            })
            .collect();
        let edge_rows = source.edge_links.iter().map(|el| el.row).collect();
        NvnmFinalizedPayload {
            triangles,
            edge_rows,
        }
    }

    fn make_test_source_payload_with_triangles(
        triangle_vertex_sets: &[[u16; 3]],
        waypoints: Vec<esp_authoring_core::nvnm::NvnmWaypoint>,
        cover_array: Vec<esp_authoring_core::nvnm::NvnmCoverEntry>,
        cover_mappings: Vec<esp_authoring_core::nvnm::NvnmCoverTriangleMapping>,
    ) -> NvnmPayload {
        NvnmPayload {
            version: 15,
            flags: 0,
            parent: NvnmParent::Interior { cell: 0x100 },
            vertices: vec![],
            triangles: triangle_vertex_sets
                .iter()
                .map(|v| NvnmTriangle {
                    vertices: *v,
                    links: [-1; 3],
                    cover_marker: [0; 9],
                    flags: 0,
                })
                .collect(),
            edge_links: vec![],
            door_refs: vec![],
            cover_array,
            cover_triangle_mappings: cover_mappings,
            waypoints,
            grid: esp_authoring_core::nvnm::NvnmGrid::default(),
        }
    }

    #[test]
    fn regenerate_nvnm_trailing_cover_carryover_drops_pruned_covers() {
        // Finalize drops triangle 1: cover 1 loses its only mapping and is dropped, covers 0 and 2 renumber to 0
        // and 1, and triangle 2 remaps to finalized 1.
        use esp_authoring_core::nvnm::{NvnmCoverEntry, NvnmCoverTriangleMapping};
        let cover_a = NvnmCoverEntry {
            vertex_1: 0,
            vertex_2: 1,
            data_byte_1: 0xAA,
            data_byte_2: 0,
            data_byte_3: 0,
            data_byte_4: 0,
        };
        let cover_b = NvnmCoverEntry {
            vertex_1: 2,
            vertex_2: 3,
            data_byte_1: 0xBB,
            data_byte_2: 0,
            data_byte_3: 0,
            data_byte_4: 0,
        };
        let cover_c = NvnmCoverEntry {
            vertex_1: 4,
            vertex_2: 5,
            data_byte_1: 0xCC,
            data_byte_2: 0,
            data_byte_3: 0,
            data_byte_4: 0,
        };
        let source = make_test_source_payload_with_triangles(
            &[[0, 1, 2], [3, 4, 5], [6, 7, 8]],
            vec![],
            vec![cover_a, cover_b, cover_c],
            vec![
                NvnmCoverTriangleMapping {
                    cover: 0,
                    triangle: 0,
                },
                NvnmCoverTriangleMapping {
                    cover: 1,
                    triangle: 1,
                },
                NvnmCoverTriangleMapping {
                    cover: 2,
                    triangle: 2,
                },
            ],
        );
        let finalized = NvnmFinalizedPayload {
            triangles: vec![
                NvnmFinalizedTriangle {
                    vertices: [0, 1, 2],
                    links: [-1; 3],
                    flags: 0,
                },
                NvnmFinalizedTriangle {
                    vertices: [6, 7, 8],
                    links: [-1; 3],
                    flags: 0,
                },
            ],
            edge_rows: vec![],
        };

        let regen = regenerate_nvnm_trailing(&finalized, &source);

        assert_eq!(regen.cover_array.len(), 2, "orphan cover not dropped");
        assert_eq!(regen.cover_array[0].data_byte_1, 0xAA);
        assert_eq!(regen.cover_array[1].data_byte_1, 0xCC);
        assert_eq!(regen.cover_triangle_mappings.len(), 2);
        assert_eq!(regen.cover_triangle_mappings[0].cover, 0);
        assert_eq!(regen.cover_triangle_mappings[0].triangle, 0);
        assert_eq!(
            regen.cover_triangle_mappings[1].cover, 1,
            "cover renumbered"
        );
        assert_eq!(
            regen.cover_triangle_mappings[1].triangle, 1,
            "triangle index remapped"
        );
    }

    #[test]
    fn regenerate_nvnm_trailing_door_ref_carryover_drops_pruned_anchor() {
        // Finalize drops triangle 1, so its door_ref goes and the third remaps to finalized 1. Every door_ref has a
        // distinct nonzero form_id because form_id filtering is the caller's job.
        let mut source = make_test_source_payload_with_triangles(
            &[[0, 1, 2], [3, 4, 5], [6, 7, 8]],
            vec![],
            vec![],
            vec![],
        );
        source.door_refs = vec![
            NvnmDoorRef {
                triangle_index: 0,
                padding: [0; 4],
                door_ref_form_id: 0x01000001,
            },
            NvnmDoorRef {
                triangle_index: 1,
                padding: [0; 4],
                door_ref_form_id: 0x01000002,
            },
            NvnmDoorRef {
                triangle_index: 2,
                padding: [0; 4],
                door_ref_form_id: 0x01000003,
            },
        ];
        let finalized = NvnmFinalizedPayload {
            triangles: vec![
                NvnmFinalizedTriangle {
                    vertices: [0, 1, 2],
                    links: [-1; 3],
                    flags: 0,
                },
                NvnmFinalizedTriangle {
                    vertices: [6, 7, 8],
                    links: [-1; 3],
                    flags: 0,
                },
            ],
            edge_rows: vec![],
        };

        let regen = regenerate_nvnm_trailing(&finalized, &source);

        assert_eq!(regen.door_refs.len(), 2, "orphan door_ref not dropped");
        assert_eq!(regen.door_refs[0].triangle_index, 0);
        assert_eq!(regen.door_refs[0].door_ref_form_id, 0x01000001);
        assert_eq!(
            regen.door_refs[1].triangle_index, 1,
            "anchor 2 remapped to 1"
        );
        assert_eq!(regen.door_refs[1].door_ref_form_id, 0x01000003);
    }

    #[test]
    fn regenerate_nvnm_trailing_drops_carryover_for_degenerate_source_triangles() {
        // [normal, degenerate, normal], unchanged by finalize. The mapping on the degenerate triangle is dropped;
        // otherwise two degenerates sharing a vertex set could swap finalized indices between anchors.
        use esp_authoring_core::nvnm::{NvnmCoverEntry, NvnmCoverTriangleMapping};
        let cover_a = NvnmCoverEntry {
            vertex_1: 0,
            vertex_2: 1,
            data_byte_1: 0xAA,
            data_byte_2: 0,
            data_byte_3: 0,
            data_byte_4: 0,
        };
        let cover_b = NvnmCoverEntry {
            vertex_1: 2,
            vertex_2: 3,
            data_byte_1: 0xBB,
            data_byte_2: 0,
            data_byte_3: 0,
            data_byte_4: 0,
        };
        let source = make_test_source_payload_with_triangles(
            &[[0, 1, 2], [5, 5, 7], [3, 4, 5]],
            vec![],
            vec![cover_a, cover_b],
            vec![
                NvnmCoverTriangleMapping {
                    cover: 0,
                    triangle: 1,
                }, // anchored to degenerate
                NvnmCoverTriangleMapping {
                    cover: 1,
                    triangle: 2,
                },
            ],
        );
        let finalized = NvnmFinalizedPayload {
            triangles: vec![
                NvnmFinalizedTriangle {
                    vertices: [0, 1, 2],
                    links: [-1; 3],
                    flags: 0,
                },
                NvnmFinalizedTriangle {
                    vertices: [5, 5, 7],
                    links: [-1; 3],
                    flags: 0,
                },
                NvnmFinalizedTriangle {
                    vertices: [3, 4, 5],
                    links: [-1; 3],
                    flags: 0,
                },
            ],
            edge_rows: vec![],
        };

        let regen = regenerate_nvnm_trailing(&finalized, &source);

        assert_eq!(regen.cover_triangle_mappings.len(), 1);
        assert_eq!(
            regen.cover_triangle_mappings[0].cover, 0,
            "cover renumbered"
        );
        assert_eq!(regen.cover_triangle_mappings[0].triangle, 2);
        assert_eq!(regen.cover_array.len(), 1, "cover with no mappings dropped");
        assert_eq!(regen.cover_array[0].data_byte_1, 0xBB);
    }

    #[test]
    fn regenerate_nvnm_trailing_identity_finalize_preserves_non_grid_sections() {
        // Identity finalize must keep waypoints, cover_array and cover_triangle_mappings byte-for-byte. The grid is
        // rebuilt (the CK buckets more widely than FO76), so the `rebuild_nvnm_grid_fo4_covers_ck_*` tests cover it.
        let source = esp_authoring_core::nvnm::synthetic::synthetic_fo4_payload(
            &esp_authoring_core::nvnm::synthetic::SyntheticMeshSpec {
                cols: 12,
                rows: 8,
                cover: 40,
                waypoints: 3,
                grid_divisor: 7,
                ..Default::default()
            },
        );
        let finalized = finalized_from_source(&source);
        let regenerated = regenerate_nvnm_trailing(&finalized, &source);
        assert_eq!(
            regenerated.waypoints, source.waypoints,
            "waypoints mismatch"
        );
        assert_eq!(
            regenerated.cover_array, source.cover_array,
            "cover_array mismatch"
        );
        assert_eq!(
            regenerated.cover_triangle_mappings, source.cover_triangle_mappings,
            "cover_triangle_mappings mismatch"
        );
        assert_eq!(regenerated.grid.divisor, source.grid.divisor);
        assert_eq!(regenerated.grid.grid_size_x, source.grid.grid_size_x);
        assert_eq!(regenerated.grid.grid_size_y, source.grid.grid_size_y);
        assert_eq!(regenerated.grid.bounds_min_x, source.grid.bounds_min_x);
        assert_eq!(regenerated.grid.bounds_min_y, source.grid.bounds_min_y);
        assert_eq!(regenerated.grid.bounds_max_x, source.grid.bounds_max_x);
        assert_eq!(regenerated.grid.bounds_max_y, source.grid.bounds_max_y);
        assert_eq!(
            regenerated.grid.cells.len(),
            source.grid.cells.len(),
            "cell count must match divisor² unchanged"
        );
    }

    /// Synthetic exterior navmesh for the grid tests: a 9x9 vertex lattice at 64-unit spacing over a 4x4 grid of
    /// 128-unit cells, so triangle corners land on cell boundaries. Waypoints, covers and mappings ride along for
    /// the identity test.
    fn synthetic_grid_nvnm_bytes() -> Vec<u8> {
        use esp_authoring_core::nvnm::{
            NvnmCoverEntry, NvnmCoverTriangleMapping, NvnmGrid, NvnmGridCell, NvnmWaypoint,
        };
        const SIDE: usize = 9;
        const SPACING: f32 = 64.0;
        const ORIGIN: f32 = -256.0;
        let mut vertices = Vec::new();
        for row in 0..SIDE {
            for col in 0..SIDE {
                vertices.push(NvnmVertex {
                    x: ORIGIN + col as f32 * SPACING,
                    y: ORIGIN + row as f32 * SPACING,
                    z: col as f32 * 4.0,
                });
            }
        }
        let triangle = |v: [u16; 3]| NvnmTriangle {
            vertices: v,
            links: [-1; 3],
            cover_marker: [0; 9],
            flags: 0,
        };
        let mut triangles = Vec::new();
        for row in 0..SIDE - 1 {
            for col in 0..SIDE - 1 {
                let a = (row * SIDE + col) as u16;
                let (b, c) = (a + 1, a + SIDE as u16);
                triangles.push(triangle([a, b, c]));
                triangles.push(triangle([b, c + 1, c]));
            }
        }
        let lattice_triangles = triangles.len();
        for corners in [
            [(-250.0, -250.0), (250.0, -240.0), (-250.0, -230.0)],
            [(-10.0, -250.0), (10.0, -250.0), (0.0, 250.0)],
            [(-70.0, 100.0), (-60.0, 100.0), (-65.0, 110.0)],
        ] {
            let first = vertices.len() as u16;
            vertices.extend(corners.iter().map(|&(x, y)| NvnmVertex { x, y, z: 0.0 }));
            triangles.push(triangle([first, first + 1, first + 2]));
        }
        let waypoints = (0..3)
            .map(|i| NvnmWaypoint {
                x: -200.0 + 100.0 * i as f32,
                y: 12.0,
                z: 4.0,
                triangle: (i * 5) as i16,
                flags: i as u32,
            })
            .collect();
        let cover_array = (0..2u8)
            .map(|i| NvnmCoverEntry {
                vertex_1: i as u16,
                vertex_2: i as u16 + 1,
                data_byte_1: 0xA0 + i,
                data_byte_2: 0,
                data_byte_3: 0,
                data_byte_4: 0,
            })
            .collect();
        let cover_triangle_mappings = vec![
            NvnmCoverTriangleMapping { cover: 0, triangle: 3 },
            NvnmCoverTriangleMapping { cover: 1, triangle: (lattice_triangles - 1) as i16 },
        ];
        write_nvnm(&NvnmPayload {
            version: 15,
            flags: 0,
            parent: NvnmParent::Exterior { world: 0x3C, grid_x: 0, grid_y: 0 },
            vertices,
            triangles,
            edge_links: vec![],
            door_refs: vec![],
            cover_array,
            cover_triangle_mappings,
            waypoints,
            grid: NvnmGrid {
                divisor: 4,
                grid_size_x: 128.0,
                grid_size_y: 128.0,
                bounds_min_x: ORIGIN,
                bounds_min_y: ORIGIN,
                bounds_min_z: 0.0,
                bounds_max_x: ORIGIN + 4.0 * 128.0,
                bounds_max_y: ORIGIN + 4.0 * 128.0,
                bounds_max_z: 32.0,
                cells: vec![NvnmGridCell::default(); 16],
            },
        })
    }

    fn xy_aabb(vertices: &[NvnmVertex], tri: &NvnmTriangle) -> (f32, f32, f32, f32) {
        let [a, b, c] = tri.vertices.map(|i| vertices[i as usize]);
        (
            a.x.min(b.x).min(c.x),
            a.x.max(b.x).max(c.x),
            a.y.min(b.y).min(c.y),
            a.y.max(b.y).max(c.y),
        )
    }

    #[test]
    fn rebuild_nvnm_grid_fo4_indexes_every_triangle_into_the_cells_it_overlaps() {
        let source = parse_nvnm(&synthetic_grid_nvnm_bytes()).expect("parse synthetic NVNM");
        let finalized = finalized_from_source(&source);
        let rebuilt = rebuild_nvnm_grid_fo4(&source.grid, &source.vertices, &finalized.triangles);
        let grid = &source.grid;
        let div = grid.divisor as usize;
        assert_eq!(rebuilt.cells.len(), div * div);

        for cy in 0..div {
            for cx in 0..div {
                let lo_x = grid.bounds_min_x + cx as f32 * grid.grid_size_x;
                let hi_x = lo_x + grid.grid_size_x;
                let lo_y = grid.bounds_min_y + cy as f32 * grid.grid_size_y;
                let hi_y = lo_y + grid.grid_size_y;
                let cell = &rebuilt.cells[cy * div + cx].triangle_indices;
                assert!(
                    cell.windows(2).all(|w| w[0] < w[1]),
                    "cell ({cx},{cy}) indices must be strictly ascending: {cell:?}"
                );
                for (ti, tri) in source.triangles.iter().enumerate() {
                    let (xmin, xmax, ymin, ymax) = xy_aabb(&source.vertices, tri);
                    // The CK warns about PATHFINDING on under-inclusion, so any triangle with area in
                    // the cell must be indexed; over-inclusion is bounded by the AABB touching it.
                    let overlaps = xmax > lo_x && xmin < hi_x && ymax > lo_y && ymin < hi_y;
                    let touches = xmax >= lo_x && xmin <= hi_x && ymax >= lo_y && ymin <= hi_y;
                    let listed = cell.contains(&(ti as i16));
                    assert!(!overlaps || listed, "triangle {ti} overlaps cell ({cx},{cy}) but is not indexed");
                    assert!(!listed || touches, "triangle {ti} indexed into cell ({cx},{cy}) it does not touch");
                }
            }
        }

        // Triangle 2 spans x -192..-128, so its max sits exactly on cell column 1's lower edge:
        // the inclusive rule indexes it into both columns.
        assert!(rebuilt.cells[0].triangle_indices.contains(&2));
        assert!(rebuilt.cells[1].triangle_indices.contains(&2));
        assert!(!rebuilt.cells[2].triangle_indices.contains(&2));
    }

    /// Opt-in: point `NVNM_CK_PARITY_DIR` at a folder of `*.nvnm.bin` payloads saved by the Creation
    /// Kit. Each file's own geometry is rebuilt and the CK's grid cells must be covered.
    #[test]
    fn rebuild_nvnm_grid_fo4_covers_ck_saved_navmeshes() {
        let Some(dir) = std::env::var_os("NVNM_CK_PARITY_DIR") else {
            eprintln!("skipped: set NVNM_CK_PARITY_DIR to a folder of CK-saved *.nvnm.bin files");
            return;
        };
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).expect("read NVNM_CK_PARITY_DIR") {
            let path = entry.expect("dir entry").path();
            if !path.to_string_lossy().ends_with(".nvnm.bin") {
                continue;
            }
            let ck = parse_nvnm(&std::fs::read(&path).expect("read CK NVNM")).expect("parse CK NVNM");
            if ck.grid.divisor == 0 {
                continue;
            }
            let finalized = finalized_from_source(&ck);
            let rebuilt = rebuild_nvnm_grid_fo4(&ck.grid, &ck.vertices, &finalized.triangles);
            for (ci, (r, c)) in rebuilt.cells.iter().zip(&ck.grid.cells).enumerate() {
                let rebuilt_set: HashSet<i16> = r.triangle_indices.iter().copied().collect();
                let missing: Vec<i16> = c
                    .triangle_indices
                    .iter()
                    .copied()
                    .filter(|i| *i >= 0 && !rebuilt_set.contains(i))
                    .collect();
                assert!(missing.is_empty(), "{}: cell[{ci}] rebuild misses CK triangles {missing:?}", path.display());
            }
            checked += 1;
        }
        assert!(checked > 0, "no usable *.nvnm.bin files in {}", dir.to_string_lossy());
    }

    #[test]
    fn rebuild_nvnm_grid_fo4_skips_triangles_outside_grid_bounds() {
        let grid = esp_authoring_core::nvnm::NvnmGrid {
            divisor: 2,
            grid_size_x: 10.0,
            grid_size_y: 10.0,
            bounds_min_x: 0.0,
            bounds_min_y: 0.0,
            bounds_min_z: 0.0,
            bounds_max_x: 20.0,
            bounds_max_y: 20.0,
            bounds_max_z: 0.0,
            cells: vec![esp_authoring_core::nvnm::NvnmGridCell::default(); 4],
        };
        // Triangle 0 is inside cell (0,0). Triangle 1 is left of the grid (x -30..-20), 2 is below it
        // (y -30..-20), 3 is above-right (xmin=30, ymin=30). Only triangle 0 may appear in any cell.
        let vertices = vec![
            NvnmVertex {
                x: 2.0,
                y: 2.0,
                z: 0.0,
            },
            NvnmVertex {
                x: 4.0,
                y: 2.0,
                z: 0.0,
            },
            NvnmVertex {
                x: 2.0,
                y: 4.0,
                z: 0.0,
            },
            NvnmVertex {
                x: -30.0,
                y: 2.0,
                z: 0.0,
            },
            NvnmVertex {
                x: -20.0,
                y: 2.0,
                z: 0.0,
            },
            NvnmVertex {
                x: -30.0,
                y: 4.0,
                z: 0.0,
            },
            NvnmVertex {
                x: 2.0,
                y: -30.0,
                z: 0.0,
            },
            NvnmVertex {
                x: 4.0,
                y: -30.0,
                z: 0.0,
            },
            NvnmVertex {
                x: 2.0,
                y: -20.0,
                z: 0.0,
            },
            NvnmVertex {
                x: 30.0,
                y: 30.0,
                z: 0.0,
            },
            NvnmVertex {
                x: 40.0,
                y: 30.0,
                z: 0.0,
            },
            NvnmVertex {
                x: 30.0,
                y: 40.0,
                z: 0.0,
            },
        ];
        let make_tri = |a: u16, b: u16, c: u16| NvnmFinalizedTriangle {
            vertices: [a, b, c],
            links: [-1; 3],
            flags: 0,
        };
        let tris = vec![
            make_tri(0, 1, 2),
            make_tri(3, 4, 5),
            make_tri(6, 7, 8),
            make_tri(9, 10, 11),
        ];
        let rebuilt = rebuild_nvnm_grid_fo4(&grid, &vertices, &tris);
        assert_eq!(
            rebuilt.cells[0].triangle_indices,
            vec![0i16],
            "cell[0] (bottom-left) should only contain the in-bounds triangle 0"
        );
        for ci in 1..rebuilt.cells.len() {
            assert!(
                rebuilt.cells[ci].triangle_indices.is_empty(),
                "cell[{ci}] should be empty (out-of-bounds triangles must NOT be added) — got {:?}",
                rebuilt.cells[ci].triangle_indices
            );
        }
    }
}
