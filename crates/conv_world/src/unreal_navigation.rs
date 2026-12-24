use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use esp_authoring_core::nvnm::{NvnmDoorRef, NvnmGrid, NvnmParent, NvnmPayload, NvnmTriangle, NvnmVertex};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(test)]
use esp_authoring_core::nvnm::{parse_nvnm, write_nvnm};
#[cfg(test)]
use crate::navi::finalize::{collect_worldspace_portal_snapshots, finalize_navmesh_links_with_stats, rewrite_finalized_nvnm_portal_payload_with_door_refs};

type Point = [f64; 3];
type PointKey = [i64; 3];
type Face = ([Point; 3], u8, u16);
const CELL: f64 = 4096.0;
const WELD: f64 = 1024.0;
/// Neighbouring tiles sample a shared border's height apart; Detour joins them up to the agent's step.
const SEAM_STEP: f64 = 32.0;
/// The longest gap (and rise) an off-mesh link is bridged over as floor: a doorway, not a jump.
const DOORWAY: f64 = 224.0;
const DOORWAY_RISE: f64 = 48.0;
const BRIDGE_HALF_WIDTH: f64 = 16.0;
const PATHING_DOOR_CRC_HASH: u32 = 0xE48B_73F3;
/// The flag every triangle of a finalized FO4 navmesh carries.
const FOUND: u16 = 0x0800;

#[derive(Deserialize)]
struct Export {
    coordinate_space: String,
    #[serde(default)]
    vertex_precision: String,
    chunks: Vec<Chunk>,
}

#[derive(Deserialize)]
struct Chunk {
    navigation_data: String,
    tiles: Vec<Tile>,
}

#[derive(Deserialize)]
struct Tile {
    grid: [i32; 3],
    vertices: Vec<Point>,
    triangles: Vec<Triangle>,
    polygons: Vec<Polygon>,
    off_mesh_connections: Vec<OffMeshConnection>,
    off_mesh_segments: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct OffMeshConnection { positiona: DetourPoint, positionb: DetourPoint }

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DetourPoint { x: f64, y: f64, z: f64 }

#[derive(Deserialize)]
struct Triangle {
    vertices: [usize; 3],
    area: u8,
    flags: u16,
    polygon: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Polygon { verts: Vec<usize>, vert_count: usize, area_and_type: u8 }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Parent {
    Interior(u32),
    Exterior(u32),
}

pub struct DoorMarker {
    pub door_ref: u32,
    pub parent: Parent,
    pub position: Point,
}

/// Binds each door to the triangle under (or, agent-radius erosion, nearest to) the marker its incoming teleport
/// lands on. A door no navmesh reaches stays unbound.
pub fn bind_doors(meshes: &mut [(u32, NvnmPayload)], markers: &[DoorMarker], reach: f64) -> Vec<(u32, u32, i16)> {
    let mut by_cell: HashMap<(Parent,i32,i32),Vec<usize>> = HashMap::new();
    for (index, (_,mesh)) in meshes.iter().enumerate() {
        let key = match mesh.parent {
            NvnmParent::Interior { cell } => (Parent::Interior(cell),0,0),
            NvnmParent::Exterior { world,grid_x,grid_y } => (Parent::Exterior(world),grid_x as i32,grid_y as i32),
        };
        by_cell.entry(key).or_default().push(index);
    }
    let mut bindings = BTreeMap::new();
    for marker in markers {
        let keys: Vec<_> = match marker.parent {
            Parent::Interior(_) => vec![(marker.parent,0,0)],
            Parent::Exterior(_) => (-1..=1).flat_map(|dx|(-1..=1).map(move |dy|
                (marker.parent,(marker.position[0]/CELL).floor() as i32+dx,(marker.position[1]/CELL).floor() as i32+dy))).collect(),
        };
        let best = keys.iter().filter_map(|key|by_cell.get(key)).flatten()
            .filter_map(|&mesh|nearest_triangle(&meshes[mesh].1,marker.position,reach).map(|(distance,triangle)|(distance,mesh,triangle)))
            .filter(|&(_,_,triangle)|triangle <= i16::MAX as usize)
            .min_by(|a,b|a.0.total_cmp(&b.0));
        if let Some((_,mesh,triangle)) = best { bindings.entry(marker.door_ref).or_insert((mesh,triangle)); }
    }
    bindings.into_iter().map(|(door,(mesh,triangle))| {
        meshes[mesh].1.door_refs.push(NvnmDoorRef { triangle_index:triangle as i16,padding:PATHING_DOOR_CRC_HASH.to_le_bytes(),door_ref_form_id:door });
        meshes[mesh].1.triangles[triangle].flags |= 0x0400;
        (door,meshes[mesh].0,triangle as i16)
    }).collect()
}

fn corners(mesh: &NvnmPayload, triangle: usize) -> [Point; 3] {
    mesh.triangles[triangle].vertices.map(|i| { let v = mesh.vertices[i as usize]; [v.x as f64,v.y as f64,v.z as f64] })
}

fn nearest_triangle(mesh: &NvnmPayload, p: Point, reach: f64) -> Option<(f64, usize)> {
    (0..mesh.triangles.len()).filter_map(|index| {
        let t = corners(mesh,index);
        if (0..2).any(|i| t.iter().all(|v|v[i] < p[i]-reach) || t.iter().all(|v|v[i] > p[i]+reach)) { return None; }
        let inside = (0..3).all(|i|cross_xy(t[i],t[(i+1)%3],p) >= 0.0) || (0..3).all(|i|cross_xy(t[i],t[(i+1)%3],p) <= 0.0);
        let distance = if inside { (height(t,p)-p[2]).abs() } else {
            (0..3).map(|i| {
                let (a,b) = (t[i],t[(i+1)%3]);
                let length = (b[0]-a[0]).powi(2)+(b[1]-a[1]).powi(2);
                let along = (((p[0]-a[0])*(b[0]-a[0])+(p[1]-a[1])*(b[1]-a[1]))/length).clamp(0.0,1.0);
                (0..3).map(|k|(a[k]+along*(b[k]-a[k])-p[k]).powi(2)).sum::<f64>().sqrt()
            }).fold(f64::INFINITY,f64::min)
        };
        (distance <= reach).then_some((distance,index))
    }).min_by(|a,b|a.0.total_cmp(&b.0))
}

#[derive(Default, Debug)]
pub struct Geometry {
    pub cells: BTreeMap<(i16, i16), Vec<([Point; 3], u16)>>,
    pub source_tiles: BTreeSet<[i32; 3]>,
    pub source_triangles: usize,
    pub source_area_flags: BTreeMap<(u8, u16), usize>,
    pub detail_repairs: Vec<DetailRepair>,
    /// Doorway-sized off-mesh links by the cell both ends are in.
    pub doorways: BTreeMap<(i16, i16), Vec<[Point; 2]>>,
    /// Other traversals (jumps, drops), which FO4 navmeshes do not carry over.
    pub unbridged_traversals: usize,
    pub rejected_tiles: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct DetailRepair {
    pub tile: [i32; 3],
    pub polygon: usize,
    pub uncovered_area: f64,
    pub maximum_height_change: f64,
}

fn key(p: Point) -> PointKey { p.map(|v| (((v * WELD).round() / WELD) as f32 as f64 * WELD) as i64) }
fn unkey(p: PointKey) -> Point { p.map(|v| v as f64 / WELD) }
fn cross_xy(a: Point, b: Point, c: Point) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn clip_edge(points: &[Point], a: Point, b: Point, tolerance: f64, inside: bool) -> Vec<Point> {
    let mut result = Vec::new();
    for i in 0..points.len() {
        let p = points[i];
        let q = points[(i + 1) % points.len()];
        let d = cross_xy(a, b, p) + tolerance;
        let e = cross_xy(a, b, q) + tolerance;
        let accepts = |v: f64| if inside { v >= 0.0 } else { v <= 0.0 };
        if accepts(d) { result.push(p); }
        if accepts(d) != accepts(e) {
            result.push(std::array::from_fn(|axis| p[axis] + d / (d - e) * (q[axis] - p[axis])));
        }
    }
    result.dedup_by(|a, b| (0..2).all(|i| (a[i] - b[i]).abs() < 1e-7));
    if result.len() > 1 && (0..2).all(|i| (result[0][i] - result.last().unwrap()[i]).abs() < 1e-7) { result.pop(); }
    result
}

fn polygon_area(points: &[Point]) -> f64 {
    (1..points.len().saturating_sub(1)).map(|i| cross_xy(points[0], points[i], points[i + 1])).sum::<f64>() * 0.5
}

fn edge_fraction(a: Point, b: Point, p: Point) -> Option<f64> {
    let dx = b[0]-a[0]; let dy = b[1]-a[1]; let length = dx*dx+dy*dy;
    if length == 0.0 || cross_xy(a,b,p).abs() > length.sqrt()*1e-7 { return None; }
    let t = ((p[0]-a[0])*dx+(p[1]-a[1])*dy)/length;
    (t >= -1e-7 && t <= 1.0+1e-7).then_some(t)
}

fn native_surface(vertices: &[Point], boundary: &[Point], triangles: &[&Triangle]) -> Option<Vec<Face>> {
    let mut edges = BTreeMap::<[usize; 2], (usize, i32)>::new();
    let mut result = Vec::new();
    for triangle in triangles {
        let mut indices = triangle.vertices;
        let p = indices.map(|i| vertices[i]);
        let area = cross_xy(p[0],p[1],p[2]);
        if area.abs() < 1e-8 { return None; }
        if area < 0.0 { indices.swap(1,2); }
        for i in 0..3 {
            let a = indices[i];
            let b = indices[(i+1)%3];
            let edge = edges.entry([a.min(b),a.max(b)]).or_default();
            edge.0 += 1;
            edge.1 += if a < b { 1 } else { -1 };
        }
        result.push((indices.map(|i|vertices[i]),triangle.area,triangle.flags));
    }
    let mut coverage = vec![0.0;boundary.len()];
    for ([a,b],(count,direction)) in edges {
        if count == 2 && direction == 0 { continue; }
        if count != 1 { return None; }
        let (p,q) = if direction == 1 { (vertices[a],vertices[b]) } else { (vertices[b],vertices[a]) };
        let side = (0..boundary.len()).find_map(|i| {
            let a = boundary[i]; let b = boundary[(i+1)%boundary.len()];
            let t = edge_fraction(a,b,p)?; let u = edge_fraction(a,b,q)?;
            (u > t).then_some((i,u-t))
        })?;
        coverage[side.0] += side.1;
    }
    if coverage.iter().any(|&v| (v-1.0).abs()>1e-7) { return None; }
    let area = result.iter().map(|(p,_,_)|cross_xy(p[0],p[1],p[2])*0.5).sum::<f64>();
    ((area-polygon_area(boundary)).abs() <= area*1e-7).then_some(result)
}

fn detail_boundary(vertices: &[Point], boundary: &[usize], triangles: &[&Triangle]) -> Option<Vec<Point>> {
    let used: BTreeSet<_> = triangles.iter().flat_map(|t|t.vertices).collect();
    if boundary.iter().any(|i|!used.contains(i)) { return None; }
    let mut result = Vec::new();
    for (i,&a) in boundary.iter().enumerate() {
        let b = boundary[(i+1)%boundary.len()];
        result.push(a);
        let mut points: Vec<_> = used.iter().filter(|i|!boundary.contains(i)).filter_map(|&v| {
            let t = edge_fraction(vertices[a],vertices[b],vertices[v])?;
            (t > 1e-8 && t < 1.0-1e-8).then_some((t,v))
        }).collect();
        points.sort_by(|a,b|a.0.total_cmp(&b.0));
        result.extend(points.into_iter().map(|(_,i)|i));
    }
    if result.len()!=used.len() || result.iter().copied().collect::<BTreeSet<_>>()!=used
        || (0..result.len()).any(|i|!triangles.iter().any(|t|t.vertices.contains(&result[i]) && t.vertices.contains(&result[(i+1)%result.len()]))) { return None; }
    Some(result.into_iter().map(|i|vertices[i]).collect())
}

fn height(points: [Point;3], p: Point) -> f64 {
    let area = cross_xy(points[0],points[1],points[2]);
    let a = cross_xy(points[1],points[2],p)/area;
    let b = cross_xy(points[2],points[0],p)/area;
    a*points[0][2]+b*points[1][2]+(1.0-a-b)*points[2][2]
}

fn repair_boundary(boundary: &[Point], covered: &[Face]) -> Option<(Vec<[Point;3]>, f64)> {
    if covered.is_empty() { return None; }
    // Keep every boundary height while minimizing deviation from Detour's first-hit height surface.
    let n = boundary.len();
    let mut costs = vec![vec![f64::INFINITY;n];n];
    let mut splits = vec![vec![0;n];n];
    for i in 0..n-1 { costs[i][i+1] = 0.0; }
    for span in 2..n { for i in 0..n-span {
        let j = i+span;
        for k in i+1..j {
            let face = [boundary[i],boundary[k],boundary[j]];
            let mut cost = costs[i][k].max(costs[k][j]);
            if !cost.is_finite() || cross_xy(face[0],face[1],face[2]) <= 1e-8 { continue; }
            for &(source,_,_) in covered {
                let mut overlap = source.to_vec();
                for edge in 0..3 { overlap = clip_edge(&overlap,face[edge],face[(edge+1)%3],0.0,true); }
                for p in overlap { cost = cost.max((height(face,p)-height(source,p)).abs()); }
            }
            if cost < costs[i][j] { costs[i][j] = cost; splits[i][j] = k; }
        }
    }}
    if !costs[0][n-1].is_finite() { return None; }
    let mut faces = Vec::new();
    let mut pending = vec![(0,n-1)];
    while let Some((i,j)) = pending.pop() {
        if j-i < 2 { continue; }
        let k = splits[i][j];
        faces.push([boundary[i],boundary[k],boundary[j]]);
        pending.extend([(i,k),(k,j)]);
    }
    Some((faces,costs[0][n-1]))
}

fn height_surface(vertices: &[Point], polygons: &[Polygon], triangles: &[Triangle], grid: [i32;3], repairs: &mut Vec<DetailRepair>) -> Result<Vec<Face>, String> {
    let mut output = Vec::new();
    if triangles.iter().any(|t| polygons.get(t.polygon).is_none_or(|p| p.area_and_type >> 6 != 0 || p.area_and_type & 63 != t.area)) {
        return Err("Navigation detail triangle has an invalid source polygon or area".into());
    }
    for (index, polygon) in polygons.iter().enumerate().filter(|(_,p)| p.area_and_type >> 6 == 0) {
        if polygon.vert_count < 3 || polygon.vert_count > 6 || polygon.vert_count > polygon.verts.len()
            || polygon.verts[..polygon.vert_count].iter().any(|&i| i >= vertices.len()) { return Err("Invalid Recast polygon boundary".into()); }
        let details: Vec<_> = triangles.iter().filter(|t| t.polygon == index).collect();
        if details.iter().any(|t|t.vertices.iter().any(|&i|i>=vertices.len())) { return Err("Navigation triangle index exceeds buffer".into()); }
        let mut boundary_ids = polygon.verts[..polygon.vert_count].to_vec();
        let mut boundary: Vec<_> = boundary_ids.iter().map(|&i| vertices[i]).collect();
        if polygon_area(&boundary) < 0.0 { boundary.reverse(); boundary_ids.reverse(); }
        if polygon_area(&boundary) <= 1e-8 || (0..boundary.len()).any(|i|boundary.iter().any(|&p|cross_xy(boundary[i],boundary[(i+1)%boundary.len()],p) < -1e-7)) {
            // No convex boundary to repair against: the source's own triangles are the surface.
            for t in &details {
                let mut points = t.vertices.map(|i| vertices[i]);
                let area = cross_xy(points[0],points[1],points[2]);
                if area < 0.0 { points.swap(1,2); }
                if area.abs() > 1e-8 { output.push((points,t.area,t.flags)); }
            }
            continue;
        }
        if let Some(surface) = native_surface(vertices,&boundary,&details) { output.extend(surface); continue; }
        let start = output.len();
        let mut remaining = vec![boundary.clone()];
        for triangle in &details {
            let mut points = triangle.vertices.map(|i| vertices[i]);
            let area = cross_xy(points[0], points[1], points[2]);
            if area.abs() < 1e-8 { continue; }
            if area < 0.0 { points.swap(1, 2); }
            let mut next = Vec::new();
            // UE 5.3 dtClosestHeightPointTriangle accepts barycentric coordinates down to -1e-6.
            for mut region in remaining {
                for edge in 0..3 {
                    let a = points[edge];
                    let b = points[(edge + 1) % 3];
                    let outside = clip_edge(&region, a, b, area.abs() * 1e-6, false);
                    if polygon_area(&outside) > 1e-8 { next.push(outside); }
                    region = clip_edge(&region, a, b, area.abs() * 1e-6, true);
                }
                for p in &mut region {
                    let a = cross_xy(points[1], points[2], *p) / area.abs();
                    let b = cross_xy(points[2], points[0], *p) / area.abs();
                    p[2] = a * points[0][2] + b * points[1][2] + (1.0 - a - b) * points[2][2];
                }
                for i in 1..region.len().saturating_sub(1) {
                    let t = [region[0],region[i],region[i + 1]];
                    if cross_xy(t[0],t[1],t[2]) > 1e-8 { output.push((t,triangle.area,triangle.flags)); }
                }
            }
            remaining = next;
        }
        if let Some(boundary) = detail_boundary(vertices,&boundary_ids,&details) {
            if let Some((faces,maximum_height_change)) = repair_boundary(&boundary,&output[start..]) {
                repairs.push(DetailRepair { tile:grid,polygon:index,uncovered_area:remaining.iter().map(|p|polygon_area(p)).sum(),maximum_height_change });
                output.truncate(start);
                output.extend(faces.into_iter().map(|p|(p,details[0].area,details[0].flags)));
                continue;
            }
        }
        for region in remaining {
            for i in 1..region.len().saturating_sub(1) {
                let points = [region[0],region[i],region[i+1]].map(|p|unkey(key(p)));
                if cross_xy(points[0],points[1],points[2]).abs() > 1e-8 {
                    return Err(format!("Recast polygon {index} has no source height for representable region {points:?}; before FO4 rounding {:?}", [region[0],region[i],region[i+1]]));
                }
            }
        }
    }
    Ok(output)
}

fn clip(points: &[Point], axis: usize, bound: f64, above: bool) -> Vec<Point> {
    let mut result = Vec::new();
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        let inside = |p: Point| if above { p[axis] >= bound } else { p[axis] <= bound };
        if inside(a) { result.push(a); }
        if inside(a) != inside(b) {
            let t = (bound - a[axis]) / (b[axis] - a[axis]);
            let mut p = std::array::from_fn(|j| a[j] + t * (b[j] - a[j]));
            p[axis] = bound;
            result.push(p);
        }
    }
    result.dedup_by_key(|p| key(*p));
    if result.len() > 1 && key(result[0]) == key(*result.last().unwrap()) { result.pop(); }
    result
}

fn cell_range(points: &[Point; 3], axis: usize) -> Result<std::ops::RangeInclusive<i16>, String> {
    let lo = points.iter().map(|p| p[axis]).fold(f64::INFINITY, f64::min);
    let hi = points.iter().map(|p| p[axis]).fold(f64::NEG_INFINITY, f64::max);
    let start = (lo / CELL).floor();
    let end = (hi / CELL).floor();
    if start < i16::MIN as f64 || end > i16::MAX as f64 || end - start > 32.0 {
        return Err("Navigation triangle exceeds supported cell bounds".into());
    }
    Ok(start as i16..=end as i16)
}

impl Geometry {
    pub fn append(&mut self, export: &Value, owner: &str, matrix: [[f64; 4]; 3], parent: Parent,
        areas: &BTreeMap<u8, u16>) -> Result<(), String> {
        if export["schema"] != "bethesda-unreal-export-v1" || export["operation"] != "navigation" {
            return Err("Expected a Bethesda Unreal navigation export".into());
        }
        if matrix.iter().flatten().any(|v| !v.is_finite()) || matrix[0][2] != 0.0 || matrix[1][2] != 0.0 || owner.is_empty()
            || areas.values().any(|flags| flags & !0x0250 != 0) {
            return Err("Invalid navigation transform, owner or area flags".into());
        }
        let determinant = (0..3).map(|i| matrix[0][i] * (matrix[1][(i + 1) % 3] * matrix[2][(i + 2) % 3]
            - matrix[1][(i + 2) % 3] * matrix[2][(i + 1) % 3])).sum::<f64>();
        if !determinant.is_finite() || determinant.abs() < 1e-12 { return Err("Singular navigation transform".into()); }
        let data: Export = serde_json::from_value(export["payload"].clone()).map_err(|e| e.to_string())?;
        if data.coordinate_space != "unreal-world" { return Err("Navigation must use Unreal world coordinates".into()); }
        if data.vertex_precision != "source-f64" { return Err("Navigation must be re-exported with source-f64 vertex precision".into()); }
        let mut found = false;
        for chunk in data.chunks.into_iter().filter(|c| c.navigation_data == owner) {
            found = true;
            for tile in chunk.tiles {
                let grid = tile.grid;
                if let Err(error) = self.append_tile(tile, matrix, parent, areas) { self.rejected_tiles.push(format!("Navigation tile {grid:?}: {error}")); }
            }
        }
        if !found { return Err(format!("Navigation export does not contain owner {owner}")); }
        Ok(())
    }

    fn append_tile(&mut self, tile: Tile, matrix: [[f64; 4]; 3], parent: Parent, areas: &BTreeMap<u8, u16>) -> Result<(), String> {
        if !self.source_tiles.insert(tile.grid) { return Err("Duplicate navigation tile".into()); }
        let vertices = tile.vertices.into_iter().map(|p| {
            let out = matrix.map(|row| row[3] + (0..3).map(|i| row[i] * p[i]).sum::<f64>());
            if out.iter().any(|v| !v.is_finite() || v.abs() > CELL * i16::MAX as f64) {
                Err("Invalid transformed navigation vertex".to_string())
            } else { Ok(out) }
        }).collect::<Result<Vec<_>, _>>()?;
        for triangle in &tile.triangles {
            if triangle.flags != 1 { return Err(format!("unmapped polygon flags {}", triangle.flags)); }
            if !areas.contains_key(&triangle.area) { return Err(format!("Unmapped Recast area {}", triangle.area)); }
        }
        let mut faces = Vec::new();
        for (points, area, _) in height_surface(&vertices, &tile.polygons, &tile.triangles, tile.grid, &mut self.detail_repairs)? {
            let flags = areas[&area];
            match parent {
                Parent::Interior(_) => faces.push(((0,0),(points,flags))),
                Parent::Exterior(_) => for x in cell_range(&points, 0)? {
                    for y in cell_range(&points, 1)? {
                        let mut polygon = points.to_vec();
                        for (axis, value, above) in [(0, x as f64 * CELL, true), (0, (x as f64 + 1.0) * CELL, false),
                            (1, y as f64 * CELL, true), (1, (y as f64 + 1.0) * CELL, false)] {
                            polygon = clip(&polygon, axis, value, above);
                        }
                        for i in 1..polygon.len().saturating_sub(1) {
                            let t = [polygon[0], polygon[i], polygon[i + 1]];
                            if cross_xy(t[0], t[1], t[2]).abs() > 1e-8 { faces.push(((x,y),(t,flags))); }
                        }
                    }
                }
            }
        }
        for triangle in &tile.triangles {
            self.source_triangles += 1;
            *self.source_area_flags.entry((triangle.area, triangle.flags)).or_default() += 1;
        }
        for (cell, face) in faces { self.cells.entry(cell).or_default().push(face); }
        self.unbridged_traversals += tile.off_mesh_segments.len();
        for link in &tile.off_mesh_connections {
            let ends = [&link.positiona, &link.positionb].map(|p| { let p = [-p.x, -p.z, p.y]; matrix.map(|row| row[3] + (0..3).map(|i| row[i] * p[i]).sum::<f64>()) });
            let cells = ends.map(|p| match parent { Parent::Interior(_) => (0, 0), Parent::Exterior(_) => ((p[0] / CELL).floor() as i16, (p[1] / CELL).floor() as i16) });
            let length = (ends[0][0] - ends[1][0]).hypot(ends[0][1] - ends[1][1]);
            if cells[0] == cells[1] && length <= DOORWAY && (ends[0][2] - ends[1][2]).abs() <= DOORWAY_RISE { self.doorways.entry(cells[0]).or_default().push(ends); }
            else { self.unbridged_traversals += 1; }
        }
        Ok(())
    }

    pub fn merge(&mut self, other: Geometry) {
        self.source_triangles += other.source_triangles;
        self.unbridged_traversals += other.unbridged_traversals;
        for (cell, links) in other.doorways { self.doorways.entry(cell).or_default().extend(links); }
        self.source_tiles.extend(other.source_tiles);
        for (key, count) in other.source_area_flags { *self.source_area_flags.entry(key).or_default() += count; }
        self.detail_repairs.extend(other.detail_repairs);
        self.rejected_tiles.extend(other.rejected_tiles);
        for (cell, faces) in other.cells { self.cells.entry(cell).or_default().extend(faces); }
    }

    /// The payloads and how many triangles FO4 precision cannot hold.
    pub fn build(&self, parent: Parent) -> (Vec<NvnmPayload>, usize) {
        use rayon::prelude::*;
        let cells: Vec<_> = self.cells.iter().collect();
        let built: Vec<(Vec<NvnmPayload>, usize)> = cells.into_par_iter().map(|(&(grid_x, grid_y), source)| {
            let parent = match parent {
                Parent::Interior(cell) => NvnmParent::Interior { cell },
                Parent::Exterior(world) => NvnmParent::Exterior { world, grid_x, grid_y },
            };
            let (triangles, mut dropped) = conform_edges(&weld_steps(source));
            let mut result = Vec::new();
            let mut payload = empty(parent);
            let mut vertices = BTreeMap::new();
            let mut seen = HashSet::new();
            for (points, flags) in triangles {
                let keys = points.map(key);
                let mut unique = keys;
                unique.sort_unstable();
                if unique[0] == unique[1] || unique[1] == unique[2] || !seen.insert(unique) { dropped += 1; continue; }
                if payload.triangles.len() == i16::MAX as usize || vertices.len() + 3 > u16::MAX as usize {
                    result.push(std::mem::replace(&mut payload, empty(parent)));
                    vertices.clear();
                }
                let indices = keys.map(|p| *vertices.entry(p).or_insert_with(|| {
                    let p = unkey(p).map(|v| v as f32);
                    let index = payload.vertices.len() as u16;
                    payload.vertices.push(NvnmVertex { x: p[0], y: p[1], z: p[2] });
                    index
                }));
                payload.triangles.push(NvnmTriangle { vertices: indices, links: [-1; 3], cover_marker: UNBOUNDED_HEADROOM, flags: flags | FOUND });
            }
            if !payload.triangles.is_empty() { result.push(payload); }
            if let ([payload], Some(links)) = (result.as_mut_slice(), self.doorways.get(&(grid_x, grid_y))) {
                for &link in links { bridge(payload, link); }
            }
            (result, dropped)
        }).collect();
        let dropped = built.iter().map(|(_, dropped)| dropped).sum();
        (built.into_iter().flat_map(|(payloads, _)| payloads).collect(), dropped)
    }
}

type Edges = HashMap<[u16; 2], Vec<usize>>;
/// A floor's open edge near a point: (distance, triangle, slot, nearest fraction along it).
type Border = (f64, usize, usize, f64);

fn edge_map(mesh: &NvnmPayload) -> Edges {
    let mut edges: Edges = HashMap::new();
    for (index, t) in mesh.triangles.iter().enumerate() {
        for i in 0..3 { let (a, b) = (t.vertices[i], t.vertices[(i + 1) % 3]); edges.entry([a.min(b), a.max(b)]).or_default().push(index); }
    }
    edges
}

fn flood(mesh: &NvnmPayload, edges: &Edges, start: usize) -> Vec<bool> {
    let mut seen = vec![false; mesh.triangles.len()];
    let mut pending = vec![start];
    seen[start] = true;
    while let Some(index) = pending.pop() {
        let t = &mesh.triangles[index];
        for i in 0..3 {
            let (a, b) = (t.vertices[i], t.vertices[(i + 1) % 3]);
            for &next in &edges[&[a.min(b), a.max(b)]] { if !seen[next] { seen[next] = true; pending.push(next); } }
        }
    }
    seen
}

fn vertex(mesh: &NvnmPayload, i: u16) -> Point { let v = mesh.vertices[i as usize]; [v.x as f64, v.y as f64, v.z as f64] }

/// The open edges of `floor` within `reach` of any of `nears`, nearest first.
fn borders(mesh: &NvnmPayload, edges: &Edges, floor: &[bool], nears: &[Point], reach: f64) -> Vec<Border> {
    let mut found: Vec<Border> = Vec::new();
    for (index, t) in mesh.triangles.iter().enumerate().filter(|&(index, _)| floor[index]) {
        for slot in 0..3 {
            let (a, b) = (t.vertices[slot], t.vertices[(slot + 1) % 3]);
            if edges[&[a.min(b), a.max(b)]].len() != 1 { continue; }
            let (p, q) = (vertex(mesh, a), vertex(mesh, b));
            let length = (q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2);
            if length < 1.0 { continue; }
            let Some((distance, along)) = nears.iter().map(|near| {
                let along = (((near[0] - p[0]) * (q[0] - p[0]) + (near[1] - p[1]) * (q[1] - p[1])) / length).clamp(0.0, 1.0);
                ((0..3).map(|k| (p[k] + along * (q[k] - p[k]) - near[k]).powi(2)).sum::<f64>().sqrt(), along)
            }).min_by(|a, b| a.0.total_cmp(&b.0)) else { continue };
            if distance <= reach { found.push((distance, index, slot, along)); }
        }
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.truncate(8);
    found
}

/// The stretch of a border edge a strip starts from, as fractions along it and points.
fn stretch(mesh: &NvnmPayload, (_, index, slot, along): Border) -> [(f64, Point); 2] {
    let t = &mesh.triangles[index];
    let (p, q) = (vertex(mesh, t.vertices[slot]), vertex(mesh, t.vertices[(slot + 1) % 3]));
    let half = BRIDGE_HALF_WIDTH / (q[0] - p[0]).hypot(q[1] - p[1]);
    let (low, high) = ((along - half).max(0.0), (along + half).min(1.0));
    [if low < half { 0.0 } else { low }, if high > 1.0 - half { 1.0 } else { high }].map(|f| (f, std::array::from_fn::<f64, 3, _>(|k| p[k] + f * (q[k] - p[k]))))
}

/// Lays a strip from a border of one floor through `middle` to a border of another: the first pair of `nears` and
/// `fars` whose strip never folds over.
fn lay(mesh: &mut NvnmPayload, nears: &[Border], fars: &[Border], middle: &[Point]) -> bool {
    if mesh.triangles.len() + 6 + 2 * middle.len() > i16::MAX as usize || mesh.vertices.len() + 4 + 2 * middle.len() > u16::MAX as usize { return false; }
    // Sections across the strip, each (a, b), with the strip running a0 b0 b1 a1 counter-clockwise.
    let sections = |n: [(f64, Point); 2], f: [(f64, Point); 2]| -> Option<Vec<[Point; 2]>> {
        let mut sections = vec![[n[1].1, n[0].1]];
        for (i, &p) in middle.iter().enumerate() {
            let last = sections[i];
            let previous: Point = std::array::from_fn(|k| (last[0][k] + last[1][k]) * 0.5);
            let next = middle.get(i + 1).copied().unwrap_or_else(|| std::array::from_fn(|k| (f[0].1[k] + f[1].1[k]) * 0.5));
            let (dx, dy) = (next[0] - previous[0], next[1] - previous[1]);
            let length = dx.hypot(dy);
            if length < 1.0 { return None; }
            let side = [-dy / length * BRIDGE_HALF_WIDTH, dx / length * BRIDGE_HALF_WIDTH];
            let [left, right] = [1.0, -1.0].map(|s| [p[0] + s * side[0], p[1] + s * side[1], p[2]]);
            let gap = |a: Point, b: Point| (a[0] - b[0]).hypot(a[1] - b[1]);
            sections.push(if gap(last[0], left) + gap(last[1], right) <= gap(last[0], right) + gap(last[1], left) { [left, right] } else { [right, left] });
        }
        sections.push([f[0].1, f[1].1]);
        sections.windows(2).all(|w| cross_xy(w[0][0], w[0][1], w[1][1]) > 1.0 && cross_xy(w[0][0], w[1][1], w[1][0]) > 1.0).then_some(sections)
    };
    let mut pairs: Vec<_> = nears.iter().flat_map(|&near| fars.iter().map(move |&far| (near, far))).collect();
    pairs.sort_by(|a, b| (a.0.0 + a.1.0).total_cmp(&(b.0.0 + b.1.0)));
    let Some((near, n, far, f, sections)) = pairs.into_iter().find_map(|(near, far)| {
        let (n, f) = (stretch(mesh, near), stretch(mesh, far));
        sections(n, f).map(|sections| (near, n, far, f, sections))
    }) else { return false };
    let [near, far] = [(near, n), (far, f)].map(|((_, index, slot, _), ends)| {
        let t = mesh.triangles[index].clone();
        let (a, b, apex) = (t.vertices[slot], t.vertices[(slot + 1) % 3], t.vertices[(slot + 2) % 3]);
        let corner = ends.map(|(fraction, p)| if fraction == 0.0 { a } else if fraction == 1.0 { b } else {
            mesh.vertices.push(NvnmVertex { x: p[0] as f32, y: p[1] as f32, z: p[2] as f32 });
            (mesh.vertices.len() - 1) as u16
        });
        let row: Vec<u16> = [a, corner[0], corner[1], b].into_iter().fold(Vec::new(), |mut row, v| { if row.last() != Some(&v) { row.push(v); } row });
        mesh.triangles[index].vertices = [row[0], row[1], apex];
        for pair in row[1..].windows(2) { let mut piece = t.clone(); piece.vertices = [pair[0], pair[1], apex]; mesh.triangles.push(piece); }
        corner
    });
    let mut ids = vec![[near[1], near[0]]];
    for section in &sections[1..sections.len() - 1] {
        ids.push(section.map(|p| { mesh.vertices.push(NvnmVertex { x: p[0] as f32, y: p[1] as f32, z: p[2] as f32 }); (mesh.vertices.len() - 1) as u16 }));
    }
    ids.push([far[0], far[1]]);
    for w in ids.windows(2) {
        for vertices in [[w[0][0], w[0][1], w[1][1]], [w[0][0], w[1][1], w[1][0]]] {
            mesh.triangles.push(NvnmTriangle { vertices, links: [-1; 3], cover_marker: UNBOUNDED_HEADROOM, flags: FOUND });
        }
    }
    true
}

/// Joins the two floors `link` connects with a strip, when nothing joins them yet.
fn bridge(mesh: &mut NvnmPayload, link: [Point; 2]) -> bool {
    let near = link.map(|p| nearest_triangle(mesh, p, DOORWAY * 0.75));
    let [Some((_, from)), Some((_, to))] = near else { return false };
    let edges = edge_map(mesh);
    let part = flood(mesh, &edges, from);
    if part[to] { return false; }
    let other = flood(mesh, &edges, to);
    let middle: Point = std::array::from_fn(|i| (link[0][i] + link[1][i]) * 0.5);
    let (nears, fars) = (borders(mesh, &edges, &part, &[middle], DOORWAY * 0.5), borders(mesh, &edges, &other, &[middle], DOORWAY * 0.5));
    lay(mesh, &nears, &fars, &[])
}

/// Oblivion's path grid for one cell: its points and the pairs of them actors walk between.
#[derive(Clone, Debug, Default)]
pub struct PathGrid {
    pub points: Vec<Point>,
    pub edges: Vec<[usize; 2]>,
}

/// How near the navmesh a path grid point counts as standing on it.
const ON_MESH: f64 = 48.0;
/// How far from a route's ends a floor's border may be to start a walkway.
const WALKWAY_REACH: f64 = 160.0;
const MAX_ROUTE: f64 = 4096.0;
const MAX_WALKWAYS: usize = 64;

/// Lays a walkway along the path grid wherever it walks between parts of `mesh` that nothing joins: the remaster's
/// navigation leaves out stairs and gaps the original actors walked. Returns how many it laid.
pub fn join_along(mesh: &mut NvnmPayload, grid: &PathGrid) -> usize {
    if mesh.triangles.is_empty() { return 0; }
    let on: Vec<Option<usize>> = grid.points.iter().map(|&p| nearest_triangle(mesh, p, ON_MESH).map(|(_, t)| t)).collect();
    let mut next: Vec<Vec<usize>> = vec![Vec::new(); grid.points.len()];
    for &[a, b] in &grid.edges { if a != b && a < next.len() && b < next.len() { next[a].push(b); next[b].push(a); } }
    let mut failed: HashSet<(usize, usize)> = HashSet::new();
    let mut laid = 0;
    'lay: while laid < MAX_WALKWAYS {
        let edges = edge_map(mesh);
        let mut part = vec![usize::MAX; mesh.triangles.len()];
        for start in 0..part.len() {
            if part[start] != usize::MAX { continue; }
            for (index, inside) in flood(mesh, &edges, start).into_iter().enumerate() { if inside { part[index] = start; } }
        }
        // Routes from a point on one part through points off the mesh to a point on another.
        for start in (0..grid.points.len()).filter(|&i| on[i].is_some()) {
            let home = part[on[start].unwrap()];
            let mut previous: HashMap<usize, usize> = HashMap::from([(start, start)]);
            let mut pending = std::collections::VecDeque::from([(start, 0.0)]);
            while let Some((point, walked)) = pending.pop_front() {
                for &step in &next[point] {
                    if previous.contains_key(&step) { continue; }
                    let walked = walked + (0..3).map(|k| (grid.points[step][k] - grid.points[point][k]).powi(2)).sum::<f64>().sqrt();
                    if walked > MAX_ROUTE { continue; }
                    previous.insert(step, point);
                    let Some(triangle) = on[step] else { pending.push_back((step, walked)); continue };
                    if part[triangle] == home || failed.contains(&(start, step)) { continue; }
                    let mut route = vec![step];
                    while let Some(&back) = previous.get(route.last().unwrap()).filter(|&&back| back != *route.last().unwrap()) { route.push(back); }
                    route.reverse();
                    let points: Vec<Point> = route.iter().map(|&i| grid.points[i]).collect();
                    let (from, to) = (on[start].unwrap(), triangle);
                    let (from_part, to_part) = (flood(mesh, &edges, from), flood(mesh, &edges, to));
                    let along = |a: Point, b: Point| -> Vec<Point> {
                        let steps = ((0..3).map(|k| (b[k] - a[k]).powi(2)).sum::<f64>().sqrt() / 32.0).ceil().max(1.0) as usize;
                        (0..=steps).map(|i| std::array::from_fn(|k| a[k] + (b[k] - a[k]) * i as f64 / steps as f64)).collect()
                    };
                    let last = points.len() - 1;
                    let nears = borders(mesh, &edges, &from_part, &along(points[0], points[1]), WALKWAY_REACH);
                    let fars = borders(mesh, &edges, &to_part, &along(points[last], points[last - 1]), WALKWAY_REACH);
                    if lay(mesh, &nears, &fars, &points[1..points.len() - 1]) { laid += 1; continue 'lay; }
                    failed.insert((start, step));
                }
            }
        }
        break;
    }
    laid
}

/// A triangle's 9 trailing bytes open with its headroom; `f32::MAX` is nothing overhead.
const UNBOUNDED_HEADROOM: [u8; 9] = { let h = f32::MAX.to_le_bytes(); [h[0], h[1], h[2], h[3], 0, 0, 0, 0, 0] };

fn empty(parent: NvnmParent) -> NvnmPayload {
    NvnmPayload { version: 15, flags: crate::navi::nvmi::FO4_PATHING_CELL_CRC_HASH, parent,
        vertices: Vec::new(), triangles: Vec::new(), edge_links: Vec::new(), door_refs: Vec::new(), cover_array: Vec::new(),
        cover_triangle_mappings: Vec::new(), waypoints: Vec::new(), grid: NvnmGrid::default() }
}

/// Tile and layer seams sample one border at heights up to a step apart; Detour joins them, so their corners become one.
fn weld_steps(source: &[([Point; 3], u16)]) -> Vec<([Point; 3], u16)> {
    let mut columns: HashMap<[i64; 2], Vec<f64>> = HashMap::new();
    for (triangle, _) in source { for p in triangle { let k = key(*p); columns.entry([k[0], k[1]]).or_default().push(unkey(k)[2]); } }
    let mut heights: HashMap<[i64; 2], Vec<(f64, f64)>> = HashMap::new();
    for (column, mut zs) in columns {
        zs.sort_by(f64::total_cmp);
        zs.dedup();
        if zs.len() < 2 { continue; }
        let mut runs: Vec<Vec<f64>> = Vec::new();
        for z in zs { match runs.last_mut() { Some(run) if z - run[0] <= SEAM_STEP => run.push(z), _ => runs.push(vec![z]) } }
        let merged: Vec<_> = runs.into_iter().filter(|run| run.len() > 1).flat_map(|run| {
            let middle = run.iter().sum::<f64>() / run.len() as f64;
            run.into_iter().map(move |z| (z, middle))
        }).collect();
        if !merged.is_empty() { heights.insert(column, merged); }
    }
    source.iter().map(|&(triangle, flags)| (triangle.map(|p| {
        let k = key(p);
        let z = unkey(k)[2];
        match heights.get(&[k[0], k[1]]).and_then(|zs| zs.iter().find(|(from, _)| *from == z)) { Some(&(_, to)) => [p[0], p[1], to], None => p }
    }), flags)).collect()
}

fn conform_edges(source: &[([Point; 3], u16)]) -> (Vec<([Point; 3], u16)>, usize) {
    let mut buckets: HashMap<(i32, i32), BTreeSet<PointKey>> = HashMap::new();
    let bin = |v: f64| (v / 128.0).floor() as i32;
    for &(triangle, _) in source {
        for p in triangle { buckets.entry((bin(p[0]), bin(p[1]))).or_default().insert(key(p)); }
    }
    let mut output = Vec::new();
    let mut dropped = 0;
    for &(triangle, flags) in source {
        let triangle = triangle.map(|p| unkey(key(p)));
        if (0..3).any(|i| (0..2).map(|axis| (triangle[(i + 1) % 3][axis] - triangle[i][axis]).powi(2)).sum::<f64>() < 1e-12) { dropped += 1; continue; }
        let mut boundary = Vec::new();
        for edge in 0..3 {
            let a = triangle[edge];
            let b = triangle[(edge + 1) % 3];
            let delta: Point = std::array::from_fn(|i| b[i] - a[i]);
            let length = delta[..2].iter().map(|v| v * v).sum::<f64>();
            let mut splits = vec![(0.0, a)];
            for x in bin(a[0].min(b[0]))..=bin(a[0].max(b[0])) {
                for y in bin(a[1].min(b[1]))..=bin(a[1].max(b[1])) {
                    for &candidate in buckets.get(&(x, y)).into_iter().flatten() {
                        let p = unkey(candidate);
                        if triangle.contains(&p) { continue; }
                        let t = (0..2).map(|i| (p[i] - a[i]) * delta[i]).sum::<f64>() / length;
                        if t <= 1e-8 || t >= 1.0 - 1e-8 { continue; }
                        let distance = (0..2).map(|i| (a[i] + t * delta[i] - p[i]).powi(2)).sum::<f64>();
                        if distance <= 4.0 / (WELD * WELD) && (a[2] + t * delta[2] - p[2]).abs() <= SEAM_STEP { splits.push((t, p)); }
                    }
                }
            }
            splits.sort_by(|a, b| a.0.total_cmp(&b.0));
            boundary.extend(splits.into_iter().map(|(_, p)| p));
        }
        if boundary.len() == 3 { output.push((triangle, flags)); }
        else {
            let center = std::array::from_fn(|i| triangle.iter().map(|p| p[i]).sum::<f64>() / 3.0);
            for i in 0..boundary.len() {
                let points = [center, boundary[i], boundary[(i + 1) % boundary.len()]];
                if cross_xy(points[0], points[1], points[2]) <= 1e-8 { dropped += 1; continue; }
                output.push((points, flags));
            }
        }
    }
    (output, dropped)
}

#[cfg(test)]
fn finalize(meshes: &[(u32, NvnmPayload)], own_index: u32, doors: &HashSet<u32>) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let data: Vec<_> = meshes.iter().map(|(id, mesh)| (*id, write_nvnm(mesh))).collect();
    let borrowed: Vec<_> = data.iter().map(|(id, bytes)| (*id, bytes.as_slice())).collect();
    let snapshots = collect_worldspace_portal_snapshots(&borrowed).map_err(|e| e.to_string())?;
    let (links, _) = finalize_navmesh_links_with_stats(&snapshots).map_err(|e| e.to_string())?;
    let result: Vec<(u32, Vec<u8>)> = data.into_iter().map(|(id, bytes)| {
        let mesh = links.get(&id).ok_or("Navigation finalizer omitted a mesh")?;
        let bytes = rewrite_finalized_nvnm_portal_payload_with_door_refs(&bytes, mesh, own_index, doors)
            .map_err(|e| e.to_string())?.unwrap_or(bytes);
        let parsed = parse_nvnm(&bytes).map_err(|e| e.to_string())?;
        if write_nvnm(&parsed) != bytes { return Err("Navigation binary roundtrip changed the payload".into()); }
        Ok((id, bytes))
    }).collect::<Result<_, String>>()?;
    let borrowed: Vec<_> = result.iter().map(|(id, bytes)| (*id, bytes.as_slice())).collect();
    let snapshots = collect_worldspace_portal_snapshots(&borrowed).map_err(|e| e.to_string())?;
    let (_, stats) = finalize_navmesh_links_with_stats(&snapshots).map_err(|e| e.to_string())?;
    // The legacy finalizer counts external links before rebuilding them, even on an idempotent pass.
    if stats.navmeshes_touched != 0 || stats.residual_warning_count() != stats.missing_external_links {
        return Err(format!("Cooked navigation cannot form valid FO4 topology: {stats:?}"));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const IDENTITY: [[f64; 4]; 3] = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];

    fn fixture(points: Vec<Point>, triangles: Vec<[usize; 3]>) -> Value {
        let polygons: Vec<_> = triangles.iter().map(|t|json!({"Verts":t,"VertCount":3,"AreaAndType":63})).collect();
        json!({"schema":"bethesda-unreal-export-v1","operation":"navigation","payload":{
            "coordinate_space":"unreal-world","vertex_precision":"source-f64","chunks":[{"navigation_data":"Humanoid","tiles":[{
                "grid":[0,0,0],"vertices":points,"polygons":polygons,"triangles":triangles.into_iter().enumerate().map(|(polygon,vertices)|json!({"vertices":vertices,"area":63,"flags":1,"polygon":polygon})).collect::<Vec<_>>(),
                "off_mesh_connections":[],"off_mesh_segments":[]
            }]}]}})
    }

    fn geometry(export: &Value, parent: Parent) -> Geometry {
        let mut result = Geometry::default();
        result.append(export, "Humanoid", IDENTITY, parent, &BTreeMap::from([(63, 0)])).unwrap();
        result
    }

    #[test]
    fn cell_clipping_preserves_sloped_height_and_links_negative_cells() {
        let source = fixture(vec![[-16.0, 0.0, 8.0], [16.0, 0.0, 24.0], [16.0, 16.0, 24.0], [-16.0, 16.0, 8.0]], vec![[0,1,2],[0,2,3]]);
        let geometry = geometry(&source, Parent::Exterior(0x800));
        assert_eq!(geometry.cells.keys().copied().collect::<Vec<_>>(), [(-1, 0), (0, 0)]);
        let meshes: Vec<_> = geometry.build(Parent::Exterior(0x800)).0.into_iter().enumerate().map(|(i,p)| (0x900+i as u32,p)).collect();
        for (_, p) in &meshes {
            for v in &p.vertices { assert!((v.z - (v.x * 0.5 + 16.0)).abs() < 0.002); }
        }
        let finalized = finalize(&meshes, 0, &HashSet::new()).unwrap();
        assert!(finalized.iter().all(|(_, bytes)| !parse_nvnm(bytes).unwrap().edge_links.is_empty()));
    }

    #[test]
    fn conformance_splits_t_junctions_without_joining_stacked_floors() {
        let source = fixture(vec![[0.,0.,0.],[10.,0.,0.],[0.,10.,0.],[5.,5.,0.],[10.,10.,0.],
            [0.,0.,100.],[10.,0.,100.],[0.,10.,100.]], vec![[0,1,2],[1,4,3],[3,4,2],[5,6,7]]);
        let meshes: Vec<_> = geometry(&source, Parent::Interior(0x800)).build(Parent::Interior(0x800)).0
            .into_iter().enumerate().map(|(i,p)| (0x900+i as u32,p)).collect();
        let result = finalize(&meshes, 0, &HashSet::new()).unwrap();
        let parsed = parse_nvnm(&result[0].1).unwrap();
        assert!(parsed.triangles.len() > 4);
        let upper: Vec<_> = parsed.triangles.iter().filter(|t| t.vertices.iter().all(|&v| parsed.vertices[v as usize].z == 100.0)).collect();
        assert_eq!(upper.len(), 1);
        assert_eq!(upper[0].links, [-1; 3]);
        assert!(parsed.triangles.iter().any(|t| t.links.iter().any(|&link| link >= 0)));
    }

    #[test]
    fn rejects_bad_transforms_and_leaves_out_only_the_bad_tile() {
        let mut source = fixture(vec![[0.,0.,0.],[10.,0.,0.],[0.,10.,0.]], vec![[0,1,2]]);
        let areas = BTreeMap::from([(63, 0)]);
        let parent = Parent::Interior(0x800);
        assert!(Geometry::default().append(&source,"Humanoid",[[0.;4];3],parent,&areas).unwrap_err().contains("Singular"));
        let tiles = source["payload"]["chunks"][0]["tiles"].as_array_mut().unwrap();
        tiles.push(tiles[0].clone());
        let mut unmapped = tiles[0].clone();
        unmapped["grid"] = json!([1,0,0]);
        unmapped["triangles"][0]["area"] = json!(3);
        unmapped["polygons"][0]["AreaAndType"] = json!(3);
        tiles.push(unmapped);
        tiles[0]["off_mesh_connections"] = json!([{"Positiona":{"X":0.,"Y":0.,"Z":0.},"Positionb":{"X":0.,"Y":300.,"Z":0.}}]);
        let mut g = Geometry::default();
        g.append(&source,"Humanoid",IDENTITY,parent,&areas).unwrap();
        assert_eq!((g.source_triangles,g.unbridged_traversals,g.rejected_tiles.len()),(1,1,2));
        assert!(g.rejected_tiles[0].contains("Duplicate") && g.rejected_tiles[1].contains("Unmapped"));
    }

    #[test]
    fn vertex_identity_matches_serialized_float_precision() {
        let a = [156484.61087179376,-141728.11256316004,9096.211475175362];
        let b = [156484.61182448352,-141728.11580044878,9096.211631409325];
        assert_eq!(key(a),key(b));
        assert_eq!(unkey(key(a)),a.map(|v|v as f32 as f64));
    }

    #[test]
    fn rejects_rounded_navigation_exports() {
        let mut source = fixture(vec![[0.,0.,0.],[10.,0.,0.],[0.,10.,0.]], vec![[0,1,2]]);
        for precision in [None, Some("float32")] {
            source["payload"].as_object_mut().unwrap().remove("vertex_precision");
            if let Some(precision) = precision { source["payload"]["vertex_precision"] = json!(precision); }
            let error = Geometry::default().append(&source,"Humanoid",IDENTITY,Parent::Interior(0x800),&BTreeMap::from([(63,0)])).unwrap_err();
            assert!(error.contains("re-exported with source-f64"),"{error}");
        }
    }

    #[test]
    fn overlapping_detail_faces_follow_detour_first_height_query() {
        let vertices = [[0.,0.,0.],[10.,0.,0.],[0.,10.,0.],[0.,0.,10.],[10.,0.,10.],[0.,10.,10.]];
        let polygon = Polygon { verts: vec![0,1,2], vert_count: 3, area_and_type: 63 };
        let triangles = [Triangle { vertices:[0,1,2],area:63,flags:1,polygon:0 },Triangle { vertices:[3,4,5],area:63,flags:1,polygon:0 }];
        let output = height_surface(&vertices,&[polygon],&triangles,[0;3],&mut Vec::new()).unwrap();
        assert_eq!(output.len(),1);
        assert!(output[0].0.iter().all(|p|p[2]==0.0));
    }

    #[test]
    fn valid_detail_triangulation_retains_its_interior_height_sample() {
        let points = [[0.,0.,0.],[10.,0.,0.],[10.,10.,0.],[0.,10.,0.],[5.,5.,4.]];
        let polygon = Polygon { verts:vec![0,1,2,3],vert_count:4,area_and_type:63 };
        let triangles: Vec<_> = (0..4).map(|i|Triangle { vertices:[i,(i+1)%4,4],area:63,flags:1,polygon:0 }).collect();
        let mut repairs = Vec::new();
        let faces = height_surface(&points,&[polygon],&triangles,[0;3],&mut repairs).unwrap();
        assert!(repairs.is_empty());
        assert_eq!(faces.len(),4);
        assert!(faces.iter().all(|(p,_,_)|p.contains(&points[4])));
        assert_eq!(faces.iter().map(|(p,_,_)|polygon_area(p)).sum::<f64>(),100.0);
    }

    #[test]
    fn malformed_boundary_triangulation_preserves_footprint_and_source_samples() {
        let points = vec![[430.,-330.,120.],[330.,-340.,140.],[320.,-340.,140.],
            [140.,-290.,60.],[0.,-30.,40.],[0.,0.,0.]];
        let mut source = fixture(points.clone(),vec![[4,5,2],[5,0,2],[0,1,5],[1,2,4],[2,3,4]]);
        let tile = &mut source["payload"]["chunks"][0]["tiles"][0];
        tile["polygons"] = json!([{"Verts":[0,1,2,3,4,5],"VertCount":6,"AreaAndType":63}]);
        for triangle in tile["triangles"].as_array_mut().unwrap() { triangle["polygon"] = json!(0); }
        let geometry = geometry(&source,Parent::Interior(0x800));
        assert_eq!(geometry.detail_repairs.len(),1);
        assert!(geometry.detail_repairs[0].uncovered_area > 0.0);
        assert!(geometry.detail_repairs[0].maximum_height_change < 140.0);
        let faces = &geometry.cells[&(0,0)];
        assert_eq!(faces.len(),4);
        assert!((faces.iter().map(|(p,_)|polygon_area(p)).sum::<f64>()-polygon_area(&points).abs()).abs()<1e-8);
        assert!(faces.iter().flat_map(|(p,_)|p).all(|p|points.contains(p)));
        assert!(points.iter().all(|p|faces.iter().any(|(t,_)|t.contains(p))));
        let meshes: Vec<_> = geometry.build(Parent::Interior(0x800)).0.into_iter().enumerate().map(|(i,p)|(0x900+i as u32,p)).collect();
        assert_eq!(finalize(&meshes,0,&HashSet::new()).unwrap().len(),1);
    }

    #[test]
    fn boundary_repair_retains_subdivision_heights_on_every_side() {
        let points = [[0.,0.,0.],[12.,0.,0.],[0.,12.,0.],[6.,0.,2.],[6.,6.,4.],[0.,6.,1.]];
        let polygon = Polygon { verts:vec![0,1,2],vert_count:3,area_and_type:63 };
        let triangles: Vec<_> = [[0,3,5],[3,1,4],[5,4,2],[3,4,5],[0,3,5]].into_iter()
            .map(|vertices|Triangle { vertices,area:63,flags:1,polygon:0 }).collect();
        let mut repairs = Vec::new();
        let faces = height_surface(&points,&[polygon],&triangles,[1,2,3],&mut repairs).unwrap();
        assert_eq!(repairs.len(),1);
        assert_eq!(repairs[0].tile,[1,2,3]);
        assert!(repairs[0].maximum_height_change < 0.0001);
        assert_eq!(faces.len(),4);
        assert_eq!(faces.iter().map(|(p,_,_)|polygon_area(p)).sum::<f64>(),72.0);
        assert!(points.iter().all(|p|faces.iter().any(|(t,_,_)|t.contains(p))));
        let rebuilt: Vec<_> = faces.iter().map(|(p,area,flags)|Triangle {
            vertices:p.map(|p|points.iter().position(|q|*q==p).unwrap()),area:*area,flags:*flags,polygon:0
        }).collect();
        assert!(native_surface(&points,&points[..3],&rebuilt.iter().collect::<Vec<_>>()).is_some());
    }

    #[test]
    fn an_off_mesh_doorway_joins_two_rooms_once() {
        let room = |x: f64| vec![[x,0.,0.],[x+200.,0.,0.],[x+200.,200.,0.],[x,200.,0.]];
        let mut source = fixture([room(0.),room(280.)].concat(),vec![[0,1,2],[0,2,3],[4,5,6],[4,6,7]]);
        let end = |x: f64| json!({"X":-x,"Y":0.,"Z":-100.});
        let link = json!({"Positiona":end(150.),"Positionb":end(330.)});
        source["payload"]["chunks"][0]["tiles"][0]["off_mesh_connections"] = json!([link,link]);
        let mesh = geometry(&source,Parent::Interior(0x800)).build(Parent::Interior(0x800)).0.remove(0);
        assert_eq!(mesh.triangles.len(),4+4+2);
        for index in 0..mesh.triangles.len() { let t = corners(&mesh,index); assert!(cross_xy(t[0],t[1],t[2]) > 0.0); }
        let parsed = parse_nvnm(&finalize(&[(0x900,mesh)],0,&HashSet::new()).unwrap()[0].1).unwrap();
        let mut reached = BTreeSet::from([0]);
        while { let next: Vec<_> = reached.iter().flat_map(|&t: &usize|parsed.triangles[t].links).filter(|&l|l>=0).map(|l|l as usize).collect();
            let before = reached.len(); reached.extend(next); reached.len() > before } {}
        assert_eq!(reached.len(),parsed.triangles.len());
    }

    #[test]
    fn conformance_closes_a_seam_whose_heights_differ_by_less_than_a_step() {
        let source = [([[0.,0.,0.],[10.,0.,0.],[0.,10.,0.]],0),([[5.,0.,4.],[0.,0.,0.],[0.,-10.,0.]],0),([[10.,0.,0.],[5.,0.,4.],[10.,-10.,0.]],0)];
        let faces = conform_edges(&source).0;
        let has = |a: Point,b: Point| faces.iter().any(|(t,_)|(0..3).any(|i|t[i]==a && t[(i+1)%3]==b));
        assert!(has([0.,0.,0.],[5.,0.,4.]) && has([5.,0.,4.],[10.,0.,0.]));
    }

    #[test]
    fn a_layer_seam_a_step_apart_shares_its_corners_but_stacked_floors_do_not() {
        let floors = |rise: f64| [([[0.,0.,0.],[10.,0.,0.],[0.,10.,0.]],0),([[10.,0.,rise],[0.,0.,rise],[10.,-10.,rise]],0)];
        let corners = |rise: f64| weld_steps(&floors(rise)).iter().flat_map(|(t,_)| t.map(key)).collect::<HashSet<_>>().len();
        assert_eq!((corners(20.0), corners(100.0)), (4, 6));
    }

    #[test]
    fn a_path_grid_route_off_the_navmesh_becomes_a_walkway_between_its_floors_once() {
        let square = |x: f64, z: f64| [[x,0.,z],[x+100.,0.,z],[x+100.,100.,z],[x,100.,z]];
        let points: Vec<Point> = square(0.,0.).into_iter().chain(square(400.,300.)).collect();
        let source = fixture(points,vec![[0,1,2],[0,2,3],[4,5,6],[4,6,7]]);
        let mut mesh = geometry(&source,Parent::Interior(0x800)).build(Parent::Interior(0x800)).0.remove(0);
        let grid = PathGrid { points: vec![[50.,50.,0.],[200.,50.,100.],[300.,50.,200.],[450.,50.,300.],[60.,60.,0.]],
            edges: vec![[0,1],[1,2],[2,3],[0,4]] };
        assert_eq!(join_along(&mut mesh,&grid),1);
        let edges = edge_map(&mesh);
        assert!(flood(&mesh,&edges,0).iter().all(|&joined| joined));
        assert_eq!(join_along(&mut mesh,&grid),0);
    }

    #[test]
    fn doorway_uses_incoming_marker_parent_and_height() {
        let source = fixture(vec![[0.,0.,0.],[10.,0.,0.],[0.,10.,0.],[0.,0.,200.],[10.,0.,200.],[0.,10.,200.]],vec![[0,1,2],[3,4,5]]);
        let mut meshes: Vec<_> = geometry(&source,Parent::Interior(0x800)).build(Parent::Interior(0x800)).0
            .into_iter().map(|p|(0x900,p)).collect();
        let marker = DoorMarker { door_ref:0xa00,parent:Parent::Interior(0x800),position:[2.,2.,201.] };
        let links = bind_doors(&mut meshes,&[marker],2.0);
        assert_eq!(links,[(0xa00,0x900,1)]);
        assert_eq!(meshes[0].1.door_refs[0].triangle_index,1);
        assert_eq!(meshes[0].1.triangles[1].flags & 0x0400,0x0400);
        let wrong_parent = DoorMarker { door_ref:0xa00,parent:Parent::Interior(0x801),position:[2.,2.,201.] };
        assert!(bind_doors(&mut meshes,&[wrong_parent],2.0).is_empty());
        let outside = DoorMarker { door_ref:0xa00,parent:Parent::Interior(0x800),position:[20.,20.,21.] };
        assert!(bind_doors(&mut meshes,&[outside],2.0).is_empty());
    }

    #[test]
    #[ignore = "requires installed-game navigation export via BACUP_NAVIGATION_FIXTURE"]
    fn installed_recast_tile_connectivity_survives_conversion() {
        fn components(graph: &[Vec<usize>]) -> Vec<Vec<usize>> {
            let mut seen = HashSet::new();
            let mut result = Vec::new();
            for i in 0..graph.len() {
                if seen.contains(&i) { continue; }
                let mut component = Vec::new();
                let mut pending = vec![i];
                while let Some(j) = pending.pop() {
                    if seen.insert(j) { component.push(j); pending.extend(graph[j].iter().copied()); }
                }
                result.push(component);
            }
            result
        }
        let source: Value = serde_json::from_slice(&source_vfs::read(std::env::var("BACUP_NAVIGATION_FIXTURE").unwrap()).unwrap()).unwrap();
        let mut mismatches = Vec::new();
        let mut totals = (0,0);
        let scale = 1.0/1.42875;
        for chunk in source["payload"]["chunks"].as_array().unwrap() {
            for tile in chunk["tiles"].as_array().unwrap() {
                let polygons = tile["polygons"].as_array().unwrap();
                if polygons.is_empty() { continue; }
                let graph: Vec<Vec<_>> = polygons.iter().map(|p|p["Neis"].as_array().unwrap()[..p["VertCount"].as_u64().unwrap() as usize]
                    .iter().map(|i|i.as_u64().unwrap() as usize).filter(|&i|i>0 && i<0x8000).map(|i|i-1).collect()).collect();
                let export = json!({"schema":source["schema"],"operation":"navigation","payload":{
                    "coordinate_space":"unreal-world","vertex_precision":"source-f64","chunks":[{"navigation_data":"Humanoid","tiles":[tile]}]}});
                let mut geometry = Geometry::default();
                geometry.append(&export,"Humanoid",[[scale,0.,0.,0.],[0.,-scale,0.,0.],[0.,0.,scale,0.]],Parent::Interior(0x800),&BTreeMap::from([(63,0)])).unwrap();
                let meshes: Vec<_> = geometry.build(Parent::Interior(0x800)).0.into_iter().map(|p|(0x900,p)).collect();
                assert_eq!(meshes.len(),1);
                let output = finalize(&meshes,0,&HashSet::new()).unwrap();
                let mesh = parse_nvnm(&output[0].1).unwrap();
                let target: Vec<_> = mesh.triangles.iter().map(|t|t.links.iter().filter(|&&i|i>=0).map(|&i|i as usize).collect()).collect();
                let mut source_partition: Vec<BTreeSet<_>> = components(&graph).into_iter().map(|nodes|nodes.into_iter().flat_map(|i| {
                    polygons[i]["Verts"].as_array().unwrap()[..polygons[i]["VertCount"].as_u64().unwrap() as usize].iter().map(|v| {
                        let p: Point = serde_json::from_value(tile["vertices"][v.as_u64().unwrap() as usize].clone()).unwrap();
                        key([p[0]*scale,-p[1]*scale,p[2]*scale])
                    })
                }).collect()).collect();
                let coarse_vertices: BTreeSet<_> = source_partition.iter().flatten().copied().collect();
                let mut target_partition: Vec<BTreeSet<_>> = components(&target).into_iter().map(|nodes|nodes.into_iter().flat_map(|i|mesh.triangles[i].vertices).map(|i| {
                    let p = mesh.vertices[i as usize]; key([p.x as f64,p.y as f64,p.z as f64])
                }).filter(|p|coarse_vertices.contains(p)).collect()).collect();
                source_partition.sort(); target_partition.sort();
                let counts = (source_partition.len(),target_partition.len());
                totals.0 += counts.0; totals.1 += counts.1;
                if source_partition != target_partition { mismatches.push((tile["grid"].clone(),counts)); }
            }
        }
        println!("source_components={} target_components={} mismatches={mismatches:?}",totals.0,totals.1);
        assert!(mismatches.is_empty());
    }

    #[test]
    #[ignore = "requires installed-game navigation export via BACUP_NAVIGATION_FIXTURE"]
    fn installed_tamriel_recast_tiles_roundtrip_to_fo4() {
        let path = std::env::var("BACUP_NAVIGATION_FIXTURE").expect("set normalized manifest path");
        let source = serde_json::from_slice(&source_vfs::read(path).unwrap()).unwrap();
        let mut geometry = Geometry::default();
        let scale = 1.0 / 1.42875;
        geometry.append(&source,"RecastNavMesh_UAID_D8BBC197E9F4640202-Humanoids",
            [[scale,0.,0.,0.],[0.,-scale,0.,0.],[0.,0.,scale,0.]],Parent::Exterior(0x3c),&BTreeMap::from([(63,0)])).unwrap();
        assert_eq!((geometry.source_tiles.len(),geometry.source_triangles),(378,18112));
        println!("repaired_polygons={} uncovered_area={} maximum_height_change={}",geometry.detail_repairs.len(),
            geometry.detail_repairs.iter().map(|r|r.uncovered_area).sum::<f64>(),
            geometry.detail_repairs.iter().map(|r|r.maximum_height_change).fold(0.0,f64::max));
        let meshes: Vec<_> = geometry.build(Parent::Exterior(0x3c)).0.into_iter().enumerate().map(|(i,p)| (0x900+i as u32,p)).collect();
        for (id, mesh) in &meshes {
            let mut edges = BTreeMap::<[u16;2],Vec<usize>>::new();
            for (index,t) in mesh.triangles.iter().enumerate() { for i in 0..3 {
                let mut edge = [t.vertices[i],t.vertices[(i+1)%3]]; edge.sort_unstable(); edges.entry(edge).or_default().push(index);
            }}
            if let Some((edge,tris)) = edges.iter().find(|(_,t)|t.len()>2) {
                println!("ambiguous {id:08X} edge {edge:?} triangles {:?}",tris.iter().map(|&t|mesh.triangles[t].vertices.map(|i|mesh.vertices[i as usize])).collect::<Vec<_>>());
                break;
            }
            for (edge,tris) in edges.iter().filter(|(_,t)|t.len()==2) {
                let direction = |t: usize| { let p = mesh.triangles[t].vertices; (0..3).any(|i|p[i]==edge[0] && p[(i+1)%3]==edge[1]) };
                if direction(tris[0])==direction(tris[1]) {
                    println!("same-direction {id:08X} edge {edge:?} triangles {:?}",tris.iter().map(|&t|mesh.triangles[t].vertices.map(|i|mesh.vertices[i as usize])).collect::<Vec<_>>());
                }
            }
        }
        let result = finalize(&meshes,0,&HashSet::new()).unwrap();
        println!("source_tiles={} source_triangles={} target_navmeshes={} target_triangles={} edge_links={}",
            geometry.source_tiles.len(),geometry.source_triangles,result.len(),meshes.iter().map(|(_,p)|p.triangles.len()).sum::<usize>(),
            result.iter().map(|(_,bytes)|parse_nvnm(bytes).unwrap().edge_links.len()).sum::<usize>());
    }
}
