//! The NAVI rebuild's NVNM/NVMI row codecs.

use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};

pub use esp_authoring_core::plugin_runtime::FO4_PATHING_CELL_CRC_HASH;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NaviRebuildStats {
    pub records_added: u32,
    pub records_replaced: u32,
    pub records_removed: u32,
    pub navmesh_infos: u32,
    pub edge_links: u32,
    pub stale_edge_links_dropped: u32,
    pub warnings: u32,
    pub navmeshes_seen: u32,
    pub navmeshes_touched: u32,
    pub navmesh_bad_internal_links: u32,
    pub navmesh_linked_edge_vertex_mismatches: u32,
    pub navmesh_opposite_normal_linked_pairs: u32,
    pub navmesh_missing_internal_links: u32,
    pub navmesh_same_direction_internal_edges: u32,
    pub navmesh_ambiguous_local_edges: u32,
    pub navmesh_external_links_added: u32,
    pub navmesh_missing_external_links: u32,
    pub navmesh_ambiguous_external_edges: u32,
    pub navmesh_external_link_caps_hit: u32,
    pub navmesh_winding_conflicts: u32,
}

pub fn merge_navi_stats(into: &mut NaviRebuildStats, from: &NaviRebuildStats) {
    into.records_added += from.records_added;
    into.records_replaced += from.records_replaced;
    into.records_removed += from.records_removed;
    into.navmesh_infos += from.navmesh_infos;
    into.edge_links += from.edge_links;
    into.stale_edge_links_dropped += from.stale_edge_links_dropped;
    into.warnings += from.warnings;
    into.navmeshes_seen += from.navmeshes_seen;
    into.navmeshes_touched += from.navmeshes_touched;
    into.navmesh_bad_internal_links += from.navmesh_bad_internal_links;
    into.navmesh_linked_edge_vertex_mismatches += from.navmesh_linked_edge_vertex_mismatches;
    into.navmesh_opposite_normal_linked_pairs += from.navmesh_opposite_normal_linked_pairs;
    into.navmesh_missing_internal_links += from.navmesh_missing_internal_links;
    into.navmesh_same_direction_internal_edges += from.navmesh_same_direction_internal_edges;
    into.navmesh_ambiguous_local_edges += from.navmesh_ambiguous_local_edges;
    into.navmesh_external_links_added += from.navmesh_external_links_added;
    into.navmesh_missing_external_links += from.navmesh_missing_external_links;
    into.navmesh_ambiguous_external_edges += from.navmesh_ambiguous_external_edges;
    into.navmesh_external_link_caps_hit += from.navmesh_external_link_caps_hit;
    into.navmesh_winding_conflicts += from.navmesh_winding_conflicts;
}

#[derive(Debug, Clone)]
pub struct NavmeshInfoInput {
    pub form_id: u32,
    pub pathing_cell_crc_hash: u32,
    pub parent: NavmeshParent,
    pub approx_location: (f32, f32, f32),
    pub edge_links: Vec<u32>,
    /// `(CRC, door ref)` rows of the navmesh's NVNM door triangles, one per door.
    pub door_links: Vec<(u32, u32)>,
    pub island_data: Option<NavmeshIslandData>,
}

#[derive(Debug, Clone)]
pub struct NavmeshIslandData {
    pub min: (f32, f32, f32),
    pub max: (f32, f32, f32),
    pub triangles: Vec<[u16; 3]>,
    pub vertices: Vec<(f32, f32, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavmeshParent {
    Exterior { world_form_id: u32, x: i16, y: i16 },
    Interior { cell_form_id: u32 },
}

#[derive(Debug, Clone)]
pub struct NvnmNaviParts {
    pub pathing_cell_crc_hash: u32,
    pub approx_location: (f32, f32, f32),
    pub edge_links: Vec<u32>,
    pub door_links: Vec<(u32, u32)>,
    pub island_data: Option<NavmeshIslandData>,
}

pub fn parse_nvnm_for_navi(
    data: &[u8],
    emitted_navmesh_ids: &HashSet<u32>,
    stats: &mut NaviRebuildStats,
) -> Result<NvnmNaviParts, ConversionError> {
    if data.len() < 16 {
        return Err(ConversionError::InvalidData(format!(
            "NVNM payload is {} bytes; expected at least 16",
            data.len()
        )));
    }
    let version = read_u32_le(data, 0, "NVNM version")?;
    if version != 15 {
        return Err(ConversionError::InvalidData(format!(
            "finalized target NVNM version is {version}; expected 15"
        )));
    }
    let pathing_cell_crc_hash = read_u32_le(data, 4, "NVNM pathing cell CRC")?;
    let mut offset = 16usize;
    let vertices = read_vertices(data, &mut offset)?;
    let approx_location = vertex_centroid(&vertices);
    let triangles = read_triangle_vertex_indices(data, &mut offset)?;
    let edge_links = read_filtered_edge_links(data, &mut offset, emitted_navmesh_ids, stats)?;
    let door_links = read_door_links(data, &mut offset)?;
    let island_data = navmesh_island_data(vertices, triangles);
    Ok(NvnmNaviParts {
        pathing_cell_crc_hash,
        approx_location,
        edge_links,
        door_links,
        island_data,
    })
}

/// NVNM door triangles (`u16` triangle, `u32` CRC, `u32` door ref), one link per door: the NVMI door links
/// actors in other cells path through (empty, no actor leaves an interior it is not loaded in).
fn read_door_links(data: &[u8], offset: &mut usize) -> Result<Vec<(u32, u32)>, ConversionError> {
    let count = read_count_le(data, offset, "NVNM doors")?;
    let rows_start = *offset;
    let rows_end = checked_rows_end_plugin(rows_start, count, 10, data.len(), "NVNM doors")?;
    let mut links: Vec<(u32, u32)> = Vec::new();
    for index in 0..count {
        let row = rows_start + index * 10;
        let door = read_u32_le(data, row + 6, "NVNM door ref")?;
        if door & 0x00FF_FFFF != 0 && !links.iter().any(|&(_, d)| d == door) {
            links.push((read_u32_le(data, row + 2, "NVNM door CRC")?, door));
        }
    }
    *offset = rows_end;
    Ok(links)
}

fn read_vertices(data: &[u8], offset: &mut usize) -> Result<Vec<(f32, f32, f32)>, ConversionError> {
    let count = read_count_le(data, offset, "NVNM vertices")?;
    let rows_start = *offset;
    let rows_end = checked_rows_end_plugin(rows_start, count, 12, data.len(), "NVNM vertices")?;
    let mut vertices = Vec::with_capacity(count);
    for index in 0..count {
        let row = rows_start + index * 12;
        vertices.push((
            read_f32_le(data, row, "NVNM vertex x")?,
            read_f32_le(data, row + 4, "NVNM vertex y")?,
            read_f32_le(data, row + 8, "NVNM vertex z")?,
        ));
    }
    *offset = rows_end;
    Ok(vertices)
}

fn read_triangle_vertex_indices(data: &[u8], offset: &mut usize) -> Result<Vec<[u16; 3]>, ConversionError> {
    let count = read_count_le(data, offset, "NVNM triangles")?;
    let rows_start = *offset;
    let rows_end = checked_rows_end_plugin(rows_start, count, 21, data.len(), "NVNM triangles")?;
    let mut triangles = Vec::with_capacity(count);
    for index in 0..count {
        let row = rows_start + index * 21;
        triangles.push([
            read_u16_le(data, row, "NVNM triangle vertex 0")?,
            read_u16_le(data, row + 2, "NVNM triangle vertex 1")?,
            read_u16_le(data, row + 4, "NVNM triangle vertex 2")?,
        ]);
    }
    *offset = rows_end;
    Ok(triangles)
}

fn vertex_centroid(vertices: &[(f32, f32, f32)]) -> (f32, f32, f32) {
    if vertices.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let mut x = 0.0f64;
    let mut y = 0.0f64;
    let mut z = 0.0f64;
    for vertex in vertices {
        x += vertex.0 as f64;
        y += vertex.1 as f64;
        z += vertex.2 as f64;
    }
    let denom = vertices.len() as f64;
    ((x / denom) as f32, (y / denom) as f32, (z / denom) as f32)
}

pub fn navmesh_island_data(
    vertices: Vec<(f32, f32, f32)>,
    triangles: Vec<[u16; 3]>,
) -> Option<NavmeshIslandData> {
    let (min, max) = navmesh_vertex_bounds(&vertices)?;
    let (triangles, vertices) = limited_navmesh_island_geometry(&vertices, &triangles, min, max);
    Some(NavmeshIslandData {
        min,
        max,
        triangles,
        vertices,
    })
}

fn navmesh_vertex_bounds(
    vertices: &[(f32, f32, f32)],
) -> Option<((f32, f32, f32), (f32, f32, f32))> {
    let first = vertices.first().copied()?;
    let mut min = first;
    let mut max = first;
    for &(x, y, z) in &vertices[1..] {
        min.0 = min.0.min(x);
        min.1 = min.1.min(y);
        min.2 = min.2.min(z);
        max.0 = max.0.max(x);
        max.1 = max.1.max(y);
        max.2 = max.2.max(z);
    }
    Some((min, max))
}

fn limited_navmesh_island_geometry(
    vertices: &[(f32, f32, f32)],
    triangles: &[[u16; 3]],
    min: (f32, f32, f32),
    max: (f32, f32, f32),
) -> (Vec<[u16; 3]>, Vec<(f32, f32, f32)>) {
    if !triangles.is_empty()
        && triangles.len() <= NAVI_ISLAND_TRIANGLE_LIMIT
        && vertices.len() <= NAVI_ISLAND_VERTEX_LIMIT
    {
        return (triangles.to_vec(), vertices.to_vec());
    }

    let sampled = sample_navmesh_island_geometry(vertices, triangles);
    if !sampled.0.is_empty() && !sampled.1.is_empty() {
        return sampled;
    }

    bounding_box_island_geometry(min, max)
}

fn sample_navmesh_island_geometry(
    vertices: &[(f32, f32, f32)],
    triangles: &[[u16; 3]],
) -> (Vec<[u16; 3]>, Vec<(f32, f32, f32)>) {
    if vertices.is_empty() || triangles.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let stride = triangles.len().div_ceil(NAVI_ISLAND_TRIANGLE_LIMIT).max(1);
    let mut remap: HashMap<u16, u16> = HashMap::new();
    let mut sampled_vertices = Vec::with_capacity(vertices.len().min(NAVI_ISLAND_VERTEX_LIMIT));
    let mut sampled_triangles = Vec::with_capacity(triangles.len().min(NAVI_ISLAND_TRIANGLE_LIMIT));

    for triangle in triangles.iter().step_by(stride) {
        if sampled_triangles.len() >= NAVI_ISLAND_TRIANGLE_LIMIT {
            break;
        }
        let missing_vertices = triangle
            .iter()
            .filter(|vertex_index| {
                !remap.contains_key(vertex_index) && (**vertex_index as usize) < vertices.len()
            })
            .count();
        if sampled_vertices.len() + missing_vertices > NAVI_ISLAND_VERTEX_LIMIT {
            continue;
        }

        let mut remapped = [0u16; 3];
        let mut valid = true;
        for (slot, source_index) in triangle.iter().enumerate() {
            if (*source_index as usize) >= vertices.len() {
                valid = false;
                break;
            }
            let mapped = match remap.get(source_index) {
                Some(mapped) => *mapped,
                None => {
                    let mapped = sampled_vertices.len() as u16;
                    remap.insert(*source_index, mapped);
                    sampled_vertices.push(vertices[*source_index as usize]);
                    mapped
                }
            };
            remapped[slot] = mapped;
        }
        if valid {
            sampled_triangles.push(remapped);
        }
    }

    (sampled_triangles, sampled_vertices)
}

fn bounding_box_island_geometry(
    min: (f32, f32, f32),
    max: (f32, f32, f32),
) -> (Vec<[u16; 3]>, Vec<(f32, f32, f32)>) {
    let vertices = vec![
        (min.0, min.1, min.2),
        (max.0, min.1, min.2),
        (max.0, max.1, min.2),
        (min.0, max.1, min.2),
        (min.0, min.1, max.2),
        (max.0, min.1, max.2),
        (max.0, max.1, max.2),
        (min.0, max.1, max.2),
    ];
    let triangles = vec![
        [0, 1, 2],
        [0, 2, 3],
        [4, 6, 5],
        [4, 7, 6],
        [0, 4, 5],
        [0, 5, 1],
        [1, 5, 6],
        [1, 6, 2],
        [2, 6, 7],
        [2, 7, 3],
        [3, 7, 4],
        [3, 4, 0],
    ];
    (triangles, vertices)
}

fn read_filtered_edge_links(
    data: &[u8],
    offset: &mut usize,
    emitted_navmesh_ids: &HashSet<u32>,
    stats: &mut NaviRebuildStats,
) -> Result<Vec<u32>, ConversionError> {
    let count = read_count_le(data, offset, "NVNM edge links")?;
    let rows_start = *offset;
    let rows_end = checked_rows_end_plugin(rows_start, count, 11, data.len(), "NVNM edge links")?;
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    for index in 0..count {
        let row = rows_start + index * 11;
        let linked_navmesh = read_u32_le(data, row + 4, "NVNM edge link navmesh")?;
        if linked_navmesh == 0 {
            continue;
        }
        if emitted_navmesh_ids.contains(&linked_navmesh) {
            if seen.insert(linked_navmesh) {
                links.push(linked_navmesh);
            }
        } else {
            stats.stale_edge_links_dropped += 1;
        }
    }
    *offset = rows_end;
    links.sort_unstable();
    Ok(links)
}

pub fn remap_source_nvmi_for_projected_navi(
    data: &[u8],
    source_to_target: &HashMap<u32, u32>,
    emitted_navmesh_ids: &HashSet<u32>,
    emitted_refr_ids: &HashSet<u32>,
    target_navmesh_edge_links: &HashMap<u32, Vec<u32>>,
    stats: &mut NaviRebuildStats,
) -> Result<Option<Vec<u8>>, ConversionError> {
    if data.len() < 49 {
        return Err(ConversionError::InvalidData(format!(
            "NVMI payload is {} bytes; expected at least 49",
            data.len()
        )));
    }

    let source_navmesh = read_u32_le(data, 0, "NVMI navmesh")?;
    let Some(&target_navmesh) = source_to_target.get(&source_navmesh) else {
        return Ok(None);
    };
    if !emitted_navmesh_ids.contains(&target_navmesh) {
        return Ok(None);
    }

    let mut offset = 24usize;
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&target_navmesh.to_le_bytes());
    out.extend_from_slice(&data[4..24]);
    // Rebuild NVMI.edge_links from the finalized target NVNM's edge_links. The FO76 source list is a strict
    // superset of the target's real cross-navmesh edges: it can list neighbours that no longer share a portal
    // after FO4 finalize.
    skip_nvmi_navmesh_array(data, &mut offset, "NVMI edge links")?;
    let rebuilt_edge_links = target_navmesh_edge_links
        .get(&target_navmesh)
        .cloned()
        .unwrap_or_default();
    stats.edge_links += rebuilt_edge_links.len() as u32;
    out.extend_from_slice(&(rebuilt_edge_links.len() as u32).to_le_bytes());
    for link in rebuilt_edge_links {
        out.extend_from_slice(&link.to_le_bytes());
    }
    remap_nvmi_navmesh_array(
        data,
        &mut offset,
        &mut out,
        "NVMI preferred edge links",
        source_to_target,
        emitted_navmesh_ids,
        stats,
    )?;
    remap_nvmi_door_links(
        data,
        &mut offset,
        &mut out,
        source_to_target,
        emitted_refr_ids,
        stats,
    )?;

    let has_island_data = *data
        .get(offset)
        .ok_or_else(|| ConversionError::Missing("NVMI missing island-data selector".to_string()))?;
    out.push(has_island_data);
    offset += 1;
    if has_island_data != 0 {
        let island_start = offset;
        offset = checked_rows_end_plugin(offset, 1, 24, data.len(), "NVMI island bounds")?;
        out.extend_from_slice(&data[island_start..offset]);
        // Keep island triangles and vertices verbatim: the CK keeps the full FO76 island geometry through
        // Finalize, and dropping it makes our NVMI bytes differ from the CK's.
        let tri_start = offset;
        let triangle_count = read_u32_le(data, offset, "NVMI island triangles")? as usize;
        offset += 4;
        offset = checked_rows_end_plugin(
            offset,
            triangle_count,
            6,
            data.len(),
            "NVMI island triangles",
        )?;
        out.extend_from_slice(&data[tri_start..offset]);
        let vert_start = offset;
        let vertex_count = read_u32_le(data, offset, "NVMI island vertices")? as usize;
        offset += 4;
        offset =
            checked_rows_end_plugin(offset, vertex_count, 12, data.len(), "NVMI island vertices")?;
        out.extend_from_slice(&data[vert_start..offset]);
    }

    let _source_crc_hash = read_u32_le(data, offset, "NVMI pathing cell CRC")?;
    offset += 4;
    let parent_world = read_u32_le(data, offset, "NVMI parent world")?;
    offset += 4;
    out.extend_from_slice(&FO4_PATHING_CELL_CRC_HASH.to_le_bytes());
    if parent_world == 0 {
        out.extend_from_slice(&0u32.to_le_bytes());
        let parent_cell = read_u32_le(data, offset, "NVMI parent cell")?;
        offset += 4;
        out.extend_from_slice(
            &source_to_target
                .get(&parent_cell)
                .copied()
                .unwrap_or(parent_cell)
                .to_le_bytes(),
        );
    } else {
        out.extend_from_slice(
            &source_to_target
                .get(&parent_world)
                .copied()
                .unwrap_or(parent_world)
                .to_le_bytes(),
        );
        let cell_coords_end =
            checked_rows_end_plugin(offset, 1, 4, data.len(), "NVMI cell coords")?;
        out.extend_from_slice(&data[offset..cell_coords_end]);
        offset = cell_coords_end;
    }

    if offset != data.len() {
        return Err(ConversionError::InvalidData(format!(
            "NVMI parser ended at {offset}, expected len {}",
            data.len()
        )));
    }
    Ok(Some(out))
}

/// Advances `offset` past a length-prefixed array of u32 navmesh form_ids without copying it to the output.
fn skip_nvmi_navmesh_array(data: &[u8], offset: &mut usize, label: &str) -> Result<(), ConversionError> {
    let count = read_count_le(data, offset, label)?;
    let rows_start = *offset;
    *offset = checked_rows_end_plugin(rows_start, count, 4, data.len(), label)?;
    Ok(())
}

fn remap_nvmi_navmesh_array(
    data: &[u8],
    offset: &mut usize,
    out: &mut Vec<u8>,
    label: &str,
    source_to_target: &HashMap<u32, u32>,
    emitted_navmesh_ids: &HashSet<u32>,
    stats: &mut NaviRebuildStats,
) -> Result<(), ConversionError> {
    let count = read_count_le(data, offset, label)?;
    let rows_start = *offset;
    let rows_end = checked_rows_end_plugin(rows_start, count, 4, data.len(), label)?;
    let mut links = Vec::new();
    for index in 0..count {
        let row = rows_start + index * 4;
        let source_navmesh = read_u32_le(data, row, label)?;
        let Some(&target_navmesh) = source_to_target.get(&source_navmesh) else {
            stats.stale_edge_links_dropped += 1;
            continue;
        };
        if emitted_navmesh_ids.contains(&target_navmesh) {
            links.push(target_navmesh);
        } else {
            stats.stale_edge_links_dropped += 1;
        }
    }
    links.sort_unstable();
    links.dedup();
    stats.edge_links += links.len() as u32;
    out.extend_from_slice(&(links.len() as u32).to_le_bytes());
    for link in links {
        out.extend_from_slice(&link.to_le_bytes());
    }
    *offset = rows_end;
    Ok(())
}

fn remap_nvmi_door_links(
    data: &[u8],
    offset: &mut usize,
    out: &mut Vec<u8>,
    source_to_target: &HashMap<u32, u32>,
    emitted_refr_ids: &HashSet<u32>,
    stats: &mut NaviRebuildStats,
) -> Result<(), ConversionError> {
    let count = read_count_le(data, offset, "NVMI door links")?;
    let rows_start = *offset;
    let rows_end = checked_rows_end_plugin(rows_start, count, 8, data.len(), "NVMI door links")?;
    let mut links = Vec::new();
    for index in 0..count {
        let row = rows_start + index * 8;
        let crc_hash = read_u32_le(data, row, "NVMI door link CRC")?;
        let source_ref = read_u32_le(data, row + 4, "NVMI door link ref")?;
        // Keep a door link only when the Door Ref both remaps and resolves to a REFR emitted into this slice. A
        // remapped ref that was never emitted (a cross-slice door whose REFR was not copied) is a wild pointer
        // that CTDs FO4 on cell entry, so drop the row.
        match source_to_target.get(&source_ref) {
            Some(&target_ref) if emitted_refr_ids.contains(&target_ref) => {
                links.push((crc_hash, target_ref));
            }
            _ => {
                stats.stale_edge_links_dropped += 1;
            }
        }
    }
    out.extend_from_slice(&(links.len() as u32).to_le_bytes());
    for (crc_hash, target_ref) in links {
        out.extend_from_slice(&crc_hash.to_le_bytes());
        out.extend_from_slice(&target_ref.to_le_bytes());
    }
    *offset = rows_end;
    Ok(())
}

fn read_count_le(data: &[u8], offset: &mut usize, label: &str) -> Result<usize, ConversionError> {
    let count = read_u32_le(data, *offset, label)? as usize;
    *offset += 4;
    Ok(count)
}

fn checked_rows_end_plugin(
    offset: usize,
    count: usize,
    row_size: usize,
    len: usize,
    label: &str,
) -> Result<usize, ConversionError> {
    let bytes = count
        .checked_mul(row_size)
        .ok_or_else(|| ConversionError::InvalidData(format!("{label} row byte count overflow")))?;
    let end = offset
        .checked_add(bytes)
        .ok_or_else(|| ConversionError::InvalidData(format!("{label} row end overflow")))?;
    if end > len {
        return Err(ConversionError::InvalidData(format!(
            "{label} rows exceed payload: offset={offset} count={count} row_size={row_size} len={len}"
        )));
    }
    Ok(end)
}

pub fn read_u32_le(data: &[u8], offset: usize, label: &str) -> Result<u32, ConversionError> {
    let end = offset + 4;
    if end > data.len() {
        return Err(ConversionError::InvalidData(format!(
            "{label} u32 at offset {offset} exceeds len {}",
            data.len()
        )));
    }
    Ok(u32::from_le_bytes(data[offset..end].try_into().unwrap()))
}

fn read_u16_le(data: &[u8], offset: usize, label: &str) -> Result<u16, ConversionError> {
    let end = offset + 2;
    if end > data.len() {
        return Err(ConversionError::InvalidData(format!(
            "{label} u16 at offset {offset} exceeds len {}",
            data.len()
        )));
    }
    Ok(u16::from_le_bytes(data[offset..end].try_into().unwrap()))
}

fn read_f32_le(data: &[u8], offset: usize, label: &str) -> Result<f32, ConversionError> {
    Ok(f32::from_bits(read_u32_le(data, offset, label)?))
}

pub fn encode_nvmi(info: &NavmeshInfoInput) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&info.form_id.to_le_bytes());
    let flags = if info.island_data.is_some() {
        NAVI_NVMI_FLAG_IS_ISLAND
    } else {
        0
    };
    data.extend_from_slice(&flags.to_le_bytes());
    data.extend_from_slice(&info.approx_location.0.to_le_bytes());
    data.extend_from_slice(&info.approx_location.1.to_le_bytes());
    data.extend_from_slice(&info.approx_location.2.to_le_bytes());
    data.extend_from_slice(&0.0f32.to_le_bytes());
    data.extend_from_slice(&(info.edge_links.len() as u32).to_le_bytes());
    for linked_navmesh in &info.edge_links {
        data.extend_from_slice(&linked_navmesh.to_le_bytes());
    }
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&(info.door_links.len() as u32).to_le_bytes());
    for (crc, door) in &info.door_links {
        data.extend_from_slice(&crc.to_le_bytes());
        data.extend_from_slice(&door.to_le_bytes());
    }
    match &info.island_data {
        Some(island) => {
            data.push(1);
            encode_navmesh_island_data(&mut data, island);
        }
        None => data.push(0),
    }
    data.extend_from_slice(&info.pathing_cell_crc_hash.to_le_bytes());
    match info.parent {
        NavmeshParent::Exterior {
            world_form_id,
            x,
            y,
        } => {
            data.extend_from_slice(&world_form_id.to_le_bytes());
            data.extend_from_slice(&y.to_le_bytes());
            data.extend_from_slice(&x.to_le_bytes());
        }
        NavmeshParent::Interior { cell_form_id } => {
            data.extend_from_slice(&0u32.to_le_bytes());
            data.extend_from_slice(&cell_form_id.to_le_bytes());
        }
    }
    data
}

pub fn encode_navmesh_island_data(data: &mut Vec<u8>, island: &NavmeshIslandData) {
    for value in [
        island.min.0,
        island.min.1,
        island.min.2,
        island.max.0,
        island.max.1,
        island.max.2,
    ] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    data.extend_from_slice(&(island.triangles.len() as u32).to_le_bytes());
    for triangle in &island.triangles {
        for vertex_index in triangle {
            data.extend_from_slice(&vertex_index.to_le_bytes());
        }
    }
    data.extend_from_slice(&(island.vertices.len() as u32).to_le_bytes());
    for vertex in &island.vertices {
        data.extend_from_slice(&vertex.0.to_le_bytes());
        data.extend_from_slice(&vertex.1.to_le_bytes());
        data.extend_from_slice(&vertex.2.to_le_bytes());
    }
}

pub const NAVI_ISLAND_TRIANGLE_LIMIT: usize = 240;

pub const NAVI_ISLAND_VERTEX_LIMIT: usize = 240;

pub const NAVI_NVMI_FLAG_IS_ISLAND: u32 = 0x20;


pub const FO4_CANONICAL_NAVI_FORM_ID: u32 = 0x0000_0FF1;

pub const DEFAULT_SYNTHETIC_OBJECT_ID: u32 = 0x0000_0800;
