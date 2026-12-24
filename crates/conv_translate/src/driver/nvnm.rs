//! Navmesh geometry in pass A:
//!
//! - FO76 and Skyrim records with `NVNM`/`MNAM`: FormIDs in the geometry (parent world/cell, edge-link
//!   navmeshes, door refs) and the precut `MNAM` refs re-indexed through the mapper (an unmapped one is
//!   allocated, no EditorID); the geometry cleaned for the FO4 CK (vertex weld, down-facing triangles
//!   flipped, overlap slivers and degenerate triangles dropped, links rebuilt); empty FO76 marker
//!   payloads dropped.
//! - Skyrim `NAVM`: the v12 geometry is replaced by the v15 conversion of the whole set
//!   (`esp::nvnm::convert_skyrim_nvnm_set_to_fo4_lossy`), prepared once per run.

use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;

use conv_core::plugin::{Plugin, Sig};

use super::mapper::Mapper;
use crate::default::Kind;
use crate::rec::TRec;
use crate::site::FormKey;
use crate::world::Warning;

const NAVMESH_GEN_CELL_LOCAL: u32 = 0x000025;
// FO4 CK validates projected navmesh area more strictly than FO76 data does.
const VERTEX_WELD_EPSILON: f32 = 0.03125;
const MIN_PROJECTED_TRIANGLE_AREA: f32 = 1.0;
const TRIANGLE_ROW_SIZE: usize = 21;
const TRIANGLE_LINKS_OFFSET: usize = 6;
const TRIANGLE_FLAGS_OFFSET: usize = 17;
const EDGE_EXTRA_INFO_FLAGS: [u16; 3] = [0x0001, 0x0002, 0x0004];

type Error = String;

fn malformed(message: impl std::fmt::Display) -> Error {
    format!("malformed navmesh payload: {message}")
}

/// Raw FormID index spaces: the source plugin and its masters, the output plugin and the target masters.
#[derive(Clone, Debug)]
pub struct Context {
    pub source: u16,
    pub source_masters: Vec<u16>,
    pub output: u16,
    pub target_masters: Vec<u16>,
    /// `Fallout4.esm`, the owner of the navmesh-generation cell.
    pub fallout4: u16,
}

impl Context {
    fn source_key(&self, raw: u32) -> Option<FormKey> {
        if raw == 0 {
            return None;
        }
        let plugin = self.source_masters.get((raw >> 24) as usize).copied().unwrap_or(self.source);
        Some(FormKey { plugin, local: raw & 0x00FF_FFFF })
    }

    fn target_raw(&self, key: FormKey) -> u32 {
        let local = key.local & 0x00FF_FFFF;
        if local == 0 {
            return 0;
        }
        let index = self.target_masters.iter().position(|m| *m == key.plugin).unwrap_or(self.target_masters.len()) as u32;
        (index << 24) | local
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cleanup {
    Fo76,
    LegacyFallout,
}

/// Pass A for a record with `NVNM` or `MNAM` (FO76 and Skyrim sources). On a geometry error the record's fields
/// are already drained, so it keeps no subrecords; the caller turns the error into the `<game>_navm:` warning.
pub fn rewrite_record(rec: &mut TRec, kinds: &mut Vec<Kind>, mapper: &mut Mapper, cx: &Context, cleanup: Cleanup) -> Result<(), Error> {
    if !rec.subs.iter().any(|s| s.sig == *b"NVNM" || s.sig == *b"MNAM") {
        return Ok(());
    }
    let mut triangle_count = None;
    let mut triangle_remap = None;
    let mut k = 0;
    while k < rec.subs.len() {
        if rec.subs[k].sig != *b"NVNM" || !kinds[k].is_bytes() {
            k += 1;
            continue;
        }
        if rec.subs[k].data.is_empty() {
            rec.remove_sub(k);
            kinds.remove(k);
            continue;
        }
        let mut data = std::mem::take(&mut rec.subs[k].data);
        match rewrite_geometry(&mut data, mapper, cx, cleanup) {
            Ok(report) => {
                rec.subs[k].data = data;
                triangle_count = Some(report.triangle_count);
                triangle_remap = report.triangle_remap;
                k += 1;
            }
            Err(error) => {
                while !rec.subs.is_empty() {
                    rec.remove_sub(0);
                }
                kinds.clear();
                return Err(error);
            }
        }
    }
    let mut k = 0;
    while k < rec.subs.len() {
        if rec.subs[k].sig != *b"MNAM" || !kinds[k].is_bytes() {
            k += 1;
            continue;
        }
        let mut data = std::mem::take(&mut rec.subs[k].data);
        match rewrite_precut_mnam(&mut data, mapper, cx, triangle_count, triangle_remap.as_deref()) {
            Ok(()) => {
                rec.subs[k].data = data;
                k += 1;
            }
            Err(error) => {
                rec.remove_sub(k);
                kinds.remove(k);
                rec.warnings.push(Warning::new("fo76_mnam_dropped", error));
            }
        }
    }
    Ok(())
}

struct GeometryReport {
    triangle_count: usize,
    triangle_remap: Option<Vec<Option<usize>>>,
}

fn rewrite_geometry(data: &mut Vec<u8>, mapper: &mut Mapper, cx: &Context, cleanup: Cleanup) -> Result<GeometryReport, Error> {
    if data.len() < 16 {
        return Err(malformed(format!("geometry payload is {} bytes; expected at least 16", data.len())));
    }
    let payload = data.as_mut_slice();
    let parent_world = read_u32(payload, 8, "pathing cell parent world")?;
    rewrite_formid_at(payload, 8, b"WRLD", mapper, cx)?;
    if parent_world == 0 {
        rewrite_parent_cell_at(payload, 12, mapper, cx)?;
    }

    let cleaned = cleanup_geometry(data, cleanup)?;

    let payload = data.as_mut_slice();
    let mut offset = 16;
    skip_counted_rows(payload, &mut offset, 12, "vertices")?;
    let table = normalize_triangle_edge_slots(payload, &mut offset)?;
    let edge_links = rewrite_edge_links(payload, &mut offset, mapper, cx)?;
    clear_invalid_triangle_extra_info_flags(payload, table, edge_links)?;
    rewrite_door_links(payload, &mut offset, mapper, cx)?;
    skip_counted_rows(payload, &mut offset, 8, "cover array")?;
    skip_counted_rows(payload, &mut offset, 4, "cover triangle mappings")?;
    skip_counted_rows(payload, &mut offset, 18, "waypoints")?;
    Ok(cleaned)
}

#[derive(Clone, Copy)]
struct Vertex {
    x: f32,
    y: f32,
    z: f32,
}

#[derive(Clone)]
struct TriangleRow {
    vertices: [u16; 3],
    links: [i16; 3],
    tail: [u8; 9],
}

impl TriangleRow {
    fn flags(&self) -> u16 {
        u16::from_le_bytes([self.tail[5], self.tail[6]])
    }

    fn set_flags(&mut self, flags: u16) {
        self.tail[5..7].copy_from_slice(&flags.to_le_bytes());
    }

    fn has_edge_extra_info(&self, slot: usize) -> bool {
        self.flags() & EDGE_EXTRA_INFO_FLAGS[slot] != 0
    }

    fn clear_edge_extra_info(&mut self, slot: usize) {
        self.set_flags(self.flags() & !EDGE_EXTRA_INFO_FLAGS[slot]);
    }
}

struct Grid {
    fixed: [u8; 36],
    cells: Vec<Vec<i16>>,
}

struct Geometry {
    header: [u8; 16],
    vertices: Vec<Vertex>,
    triangles: Vec<TriangleRow>,
    edge_links: Vec<[u8; 11]>,
    door_links: Vec<[u8; 10]>,
    cover_array: Vec<[u8; 8]>,
    cover_triangle_mappings: Vec<[u8; 4]>,
    waypoints: Vec<[u8; 18]>,
    grid: Option<Grid>,
    trailing: Vec<u8>,
}

impl Geometry {
    fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.len() < 16 {
            return Err(malformed(format!("geometry payload is {} bytes; expected at least 16", data.len())));
        }
        let mut offset = 16;
        let vertices = read_vertices(data, &mut offset)?;
        let triangles = read_triangles(data, &mut offset)?;
        let edge_links = read_fixed_rows::<11>(data, &mut offset, "edge links")?;
        let door_links = read_fixed_rows::<10>(data, &mut offset, "door links")?;
        let cover_array = read_fixed_rows::<8>(data, &mut offset, "cover array")?;
        let cover_triangle_mappings = read_fixed_rows::<4>(data, &mut offset, "cover triangle mappings")?;
        let waypoints = read_fixed_rows::<18>(data, &mut offset, "waypoints")?;
        let grid = if offset < data.len() && data.len() - offset >= 36 { Some(read_grid(data, &mut offset)?) } else { None };
        Ok(Geometry {
            header: data[0..16].try_into().unwrap(),
            vertices,
            triangles,
            edge_links,
            door_links,
            cover_array,
            cover_triangle_mappings,
            waypoints,
            grid,
            trailing: data[offset..].to_vec(),
        })
    }

    fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.header);
        push_count(&mut out, self.vertices.len(), "vertices")?;
        for v in &self.vertices {
            out.extend_from_slice(&v.x.to_le_bytes());
            out.extend_from_slice(&v.y.to_le_bytes());
            out.extend_from_slice(&v.z.to_le_bytes());
        }
        push_count(&mut out, self.triangles.len(), "triangles")?;
        for t in &self.triangles {
            for v in t.vertices {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for l in t.links {
                out.extend_from_slice(&l.to_le_bytes());
            }
            out.extend_from_slice(&t.tail);
        }
        append_rows(&mut out, &self.edge_links)?;
        append_rows(&mut out, &self.door_links)?;
        append_rows(&mut out, &self.cover_array)?;
        append_rows(&mut out, &self.cover_triangle_mappings)?;
        append_rows(&mut out, &self.waypoints)?;
        if let Some(grid) = &self.grid {
            out.extend_from_slice(&grid.fixed);
            for cell in &grid.cells {
                push_count(&mut out, cell.len(), "navmesh grid cell")?;
                for t in cell {
                    out.extend_from_slice(&t.to_le_bytes());
                }
            }
        }
        out.extend_from_slice(&self.trailing);
        Ok(out)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Bucket(i32, i32, i32);

fn cleanup_geometry(data: &mut Vec<u8>, cleanup: Cleanup) -> Result<GeometryReport, Error> {
    let mut g = Geometry::parse(data.as_slice())?;
    let vertex_remap = weld_remap(&g.vertices)?;
    let mut vertices_changed = false;
    for t in &mut g.triangles {
        for v in &mut t.vertices {
            let Some(&r) = vertex_remap.get(*v as usize) else { continue };
            if *v != r {
                *v = r;
                vertices_changed = true;
            }
        }
    }
    let mut winding_changed = false;
    for t in &mut g.triangles {
        if downfacing(t, &g.vertices) {
            flip_winding(t);
            winding_changed = true;
        }
    }
    let original = g.triangles.clone();
    let slivers = overlap_slivers(&original, &g.vertices, cleanup);
    let mut remap = vec![None; original.len()];
    let mut kept_old = Vec::new();
    let mut kept = Vec::new();
    for (old, t) in original.iter().enumerate() {
        if slivers[old] || degenerate(t, &g.vertices, cleanup) {
            continue;
        }
        remap[old] = Some(kept.len());
        kept_old.push(old);
        kept.push(t.clone());
    }
    if kept.len() == original.len() && !vertices_changed {
        if winding_changed {
            *data = g.encode()?;
        }
        return Ok(GeometryReport { triangle_count: original.len(), triangle_remap: None });
    }
    for row in &mut g.cover_array {
        for off in [0usize, 2] {
            let old = u16::from_le_bytes(row[off..off + 2].try_into().unwrap());
            if let Some(&new) = vertex_remap.get(old as usize) {
                row[off..off + 2].copy_from_slice(&new.to_le_bytes());
            }
        }
    }
    remap_triangle_rows(&mut g.door_links, 0, &remap)?;
    remap_triangle_rows(&mut g.cover_triangle_mappings, 2, &remap)?;
    remap_triangle_rows(&mut g.waypoints, 12, &remap)?;
    if let Some(grid) = &mut g.grid {
        for cell in &mut grid.cells {
            let mut out = Vec::with_capacity(cell.len());
            for t in cell.drain(..) {
                if let Some(new) = remap_triangle(t, &remap)? {
                    out.push(new);
                }
            }
            *cell = out;
        }
    }
    rebuild_links(&mut kept, &original, &kept_old, g.edge_links.len())?;
    g.triangles = kept;
    let triangle_count = g.triangles.len();
    *data = g.encode()?;
    Ok(GeometryReport { triangle_count, triangle_remap: Some(remap) })
}

fn read_vertices(data: &[u8], offset: &mut usize) -> Result<Vec<Vertex>, Error> {
    let count = read_count(data, offset, "vertices")?;
    let start = *offset;
    let end = rows_end(start, count, 12, data.len(), "vertices")?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let row = start + i * 12;
        out.push(Vertex { x: read_f32(data, row, "vertex x")?, y: read_f32(data, row + 4, "vertex y")?, z: read_f32(data, row + 8, "vertex z")? });
    }
    *offset = end;
    Ok(out)
}

fn read_triangles(data: &[u8], offset: &mut usize) -> Result<Vec<TriangleRow>, Error> {
    let count = read_count(data, offset, "triangles")?;
    let start = *offset;
    let end = rows_end(start, count, 21, data.len(), "triangles")?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let row = start + i * 21;
        out.push(TriangleRow {
            vertices: [read_u16(data, row, "triangle vertex 0")?, read_u16(data, row + 2, "triangle vertex 1")?, read_u16(data, row + 4, "triangle vertex 2")?],
            links: [read_i16(data, row + 6, "triangle edge 0")?, read_i16(data, row + 8, "triangle edge 1")?, read_i16(data, row + 10, "triangle edge 2")?],
            tail: data[row + 12..row + 21].try_into().unwrap(),
        });
    }
    *offset = end;
    Ok(out)
}

fn read_fixed_rows<const N: usize>(data: &[u8], offset: &mut usize, label: &'static str) -> Result<Vec<[u8; N]>, Error> {
    let count = read_count(data, offset, label)?;
    let start = *offset;
    let end = rows_end(start, count, N, data.len(), label)?;
    let out = (0..count).map(|i| data[start + i * N..start + (i + 1) * N].try_into().unwrap()).collect();
    *offset = end;
    Ok(out)
}

fn read_grid(data: &[u8], offset: &mut usize) -> Result<Grid, Error> {
    let start = *offset;
    let fixed_end = start + 36;
    if fixed_end > data.len() {
        return Err(malformed(format!("navmesh grid fixed block exceeds payload: offset={start} len={}", data.len())));
    }
    let fixed: [u8; 36] = data[start..fixed_end].try_into().unwrap();
    let divisor = u32::from_le_bytes(fixed[0..4].try_into().unwrap()) as usize;
    let cell_count = divisor.checked_mul(divisor).ok_or_else(|| malformed("navmesh grid cell count overflow"))?;
    *offset = fixed_end;
    let mut cells = Vec::with_capacity(cell_count);
    for _ in 0..cell_count {
        let n = read_count(data, offset, "navmesh grid cell")?;
        let rs = *offset;
        let re = rows_end(rs, n, 2, data.len(), "navmesh grid cell")?;
        let mut cell = Vec::with_capacity(n);
        for i in 0..n {
            cell.push(read_i16(data, rs + i * 2, "navmesh grid cell triangle")?);
        }
        *offset = re;
        cells.push(cell);
    }
    Ok(Grid { fixed, cells })
}

fn append_rows<const N: usize>(out: &mut Vec<u8>, rows: &[[u8; N]]) -> Result<(), Error> {
    push_count(out, rows.len(), "row array")?;
    for row in rows {
        out.extend_from_slice(row);
    }
    Ok(())
}

fn push_count(out: &mut Vec<u8>, count: usize, label: &'static str) -> Result<(), Error> {
    let count = u32::try_from(count).map_err(|_| malformed(format!("{label} count exceeds u32")))?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

fn weld_remap(vertices: &[Vertex]) -> Result<Vec<u16>, Error> {
    let mut buckets: FxHashMap<Bucket, Vec<usize>> = FxHashMap::default();
    let mut remap = Vec::with_capacity(vertices.len());
    let to_u16 = |i: usize| u16::try_from(i).map_err(|_| malformed("NVNM vertex index exceeds u16"));
    for (index, v) in vertices.iter().enumerate() {
        let index16 = to_u16(index)?;
        let Some(b) = bucket(*v) else {
            remap.push(index16);
            continue;
        };
        let mut rep = None;
        'search: for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let Some(candidates) = buckets.get(&Bucket(b.0 + dx, b.1 + dy, b.2 + dz)) else { continue };
                    rep = candidates.iter().copied().find(|c| within_weld(*v, vertices[*c]));
                    if rep.is_some() {
                        break 'search;
                    }
                }
            }
        }
        match rep {
            Some(r) => remap.push(to_u16(r)?),
            None => {
                remap.push(index16);
                buckets.entry(b).or_default().push(index);
            }
        }
    }
    Ok(remap)
}

fn bucket(v: Vertex) -> Option<Bucket> {
    if !(v.x.is_finite() && v.y.is_finite() && v.z.is_finite()) {
        return None;
    }
    Some(Bucket((v.x / VERTEX_WELD_EPSILON).floor() as i32, (v.y / VERTEX_WELD_EPSILON).floor() as i32, (v.z / VERTEX_WELD_EPSILON).floor() as i32))
}

fn within_weld(a: Vertex, b: Vertex) -> bool {
    (a.x - b.x).abs() <= VERTEX_WELD_EPSILON && (a.y - b.y).abs() <= VERTEX_WELD_EPSILON && (a.z - b.z).abs() <= VERTEX_WELD_EPSILON
}

fn degenerate(t: &TriangleRow, vertices: &[Vertex], cleanup: Cleanup) -> bool {
    let [a, b, c] = t.vertices;
    if a == b || b == c || c == a {
        return true;
    }
    let (Some(a), Some(b), Some(c)) = (vertices.get(a as usize), vertices.get(b as usize), vertices.get(c as usize)) else { return true };
    let area = projected_area(*a, *b, *c);
    !area.is_finite()
        || match cleanup {
            Cleanup::Fo76 => area < MIN_PROJECTED_TRIANGLE_AREA,
            Cleanup::LegacyFallout => area <= 0.0,
        }
}

fn downfacing(t: &TriangleRow, vertices: &[Vertex]) -> bool {
    let [a, b, c] = t.vertices;
    let (Some(a), Some(b), Some(c)) = (vertices.get(a as usize), vertices.get(b as usize), vertices.get(c as usize)) else { return false };
    cross_z(*a, *b, *c) < 0.0
}

fn flip_winding(t: &mut TriangleRow) {
    t.vertices.swap(1, 2);
    t.links = [t.links[2], t.links[1], t.links[0]];
    let flags = t.flags();
    let mut out = flags & !0x0007;
    if flags & EDGE_EXTRA_INFO_FLAGS[0] != 0 {
        out |= EDGE_EXTRA_INFO_FLAGS[2];
    }
    if flags & EDGE_EXTRA_INFO_FLAGS[1] != 0 {
        out |= EDGE_EXTRA_INFO_FLAGS[1];
    }
    if flags & EDGE_EXTRA_INFO_FLAGS[2] != 0 {
        out |= EDGE_EXTRA_INFO_FLAGS[0];
    }
    t.set_flags(out);
}

fn projected_area(a: Vertex, b: Vertex, c: Vertex) -> f32 {
    (cross_z(a, b, c).abs() * 0.5) as f32
}

/// Upfacing triangles that emit the same oriented edge overlap in projection (FO76 sliver fans; the CK
/// links them and logs errors without repairing): drop the smallest of each conflict, greedily.
fn overlap_slivers(triangles: &[TriangleRow], vertices: &[Vertex], cleanup: Cleanup) -> Vec<bool> {
    let mut removed = vec![false; triangles.len()];
    loop {
        let mut owners: FxHashMap<[u16; 2], Vec<usize>> = FxHashMap::default();
        for (i, t) in triangles.iter().enumerate() {
            if removed[i] || degenerate(t, vertices, cleanup) {
                continue;
            }
            for slot in 0..3 {
                owners.entry(edge_vertices(t.vertices, slot)).or_default().push(i);
            }
        }
        let mut victim = None;
        let mut victim_area = f32::INFINITY;
        for list in owners.values() {
            if list.len() < 2 {
                continue;
            }
            for &i in list {
                let area = triangle_area(triangles[i].vertices, vertices);
                if area < victim_area {
                    victim_area = area;
                    victim = Some(i);
                }
            }
        }
        match victim {
            Some(i) => removed[i] = true,
            None => return removed,
        }
    }
}

fn triangle_area(indices: [u16; 3], vertices: &[Vertex]) -> f32 {
    let (Some(a), Some(b), Some(c)) = (vertices.get(indices[0] as usize), vertices.get(indices[1] as usize), vertices.get(indices[2] as usize)) else {
        return f32::INFINITY;
    };
    projected_area(*a, *b, *c)
}

fn cross_z(a: Vertex, b: Vertex, c: Vertex) -> f64 {
    let (abx, aby) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let (acx, acy) = ((c.x - a.x) as f64, (c.y - a.y) as f64);
    abx * acy - aby * acx
}

fn remap_triangle_rows<const N: usize>(rows: &mut Vec<[u8; N]>, at: usize, remap: &[Option<usize>]) -> Result<(), Error> {
    let mut out = Vec::with_capacity(rows.len());
    for mut row in rows.drain(..) {
        let old = i16::from_le_bytes(row[at..at + 2].try_into().unwrap());
        let Some(new) = remap_triangle(old, remap)? else { continue };
        row[at..at + 2].copy_from_slice(&new.to_le_bytes());
        out.push(row);
    }
    *rows = out;
    Ok(())
}

fn remap_triangle(old: i16, remap: &[Option<usize>]) -> Result<Option<i16>, Error> {
    if old < 0 {
        return Ok(Some(old));
    }
    let Some(Some(new)) = remap.get(old as usize) else { return Ok(None) };
    Ok(Some(triangle_index(*new)?))
}

fn rebuild_links(triangles: &mut [TriangleRow], original: &[TriangleRow], kept_old: &[usize], edge_links: usize) -> Result<(), Error> {
    let mut external = vec![[None; 3]; triangles.len()];
    for (new, &old) in kept_old.iter().enumerate() {
        for slot in 0..3 {
            let t = &original[old];
            if t.has_edge_extra_info(slot) && t.links[slot] >= 0 && (t.links[slot] as usize) < edge_links {
                external[new][slot] = Some(t.links[slot]);
            }
        }
    }
    for (i, t) in triangles.iter_mut().enumerate() {
        for slot in 0..3 {
            if external[i][slot].is_none() {
                t.clear_edge_extra_info(slot);
            }
        }
        t.links = [-1; 3];
    }
    let mut edges: FxHashMap<[u16; 2], Vec<(usize, usize)>> = FxHashMap::default();
    for (i, t) in triangles.iter().enumerate() {
        for slot in 0..3 {
            let e = edge_vertices(t.vertices, slot);
            edges.entry(if e[0] <= e[1] { e } else { [e[1], e[0]] }).or_default().push((i, slot));
        }
    }
    for list in edges.values() {
        if list.len() != 2 {
            continue;
        }
        let ((lt, ls), (rt, rs)) = (list[0], list[1]);
        triangles[lt].links[ls] = triangle_index(rt)?;
        triangles[rt].links[rs] = triangle_index(lt)?;
    }
    for (i, slots) in external.into_iter().enumerate() {
        for (slot, link) in slots.into_iter().enumerate() {
            if triangles[i].links[slot] < 0
                && let Some(link) = link
            {
                triangles[i].links[slot] = link;
            }
        }
    }
    Ok(())
}

fn triangle_index(i: usize) -> Result<i16, Error> {
    i16::try_from(i).map_err(|_| malformed("NVNM triangle index exceeds i16"))
}

#[derive(Clone, Copy)]
struct EdgeSlots {
    vertices: [u16; 3],
    links: [i16; 3],
    flags: u16,
    row: usize,
}

#[derive(Clone, Copy)]
struct TriangleTable {
    start: usize,
    count: usize,
}

fn normalize_triangle_edge_slots(data: &mut [u8], offset: &mut usize) -> Result<TriangleTable, Error> {
    let count = read_count(data, offset, "triangles")?;
    let start = *offset;
    let end = rows_end(start, count, TRIANGLE_ROW_SIZE, data.len(), "triangles")?;
    let mut tris = Vec::with_capacity(count);
    for i in 0..count {
        let row = start + i * TRIANGLE_ROW_SIZE;
        tris.push(EdgeSlots {
            vertices: [read_u16(data, row, "triangle vertex 0")?, read_u16(data, row + 2, "triangle vertex 1")?, read_u16(data, row + 4, "triangle vertex 2")?],
            links: [read_i16(data, row + 6, "triangle edge 0")?, read_i16(data, row + 8, "triangle edge 1")?, read_i16(data, row + 10, "triangle edge 2")?],
            flags: read_u16(data, row + TRIANGLE_FLAGS_OFFSET, "triangle flags")?,
            row,
        });
    }
    for index in 0..tris.len() {
        let original = tris[index].links;
        let mut normalized = original;
        let mut moves = Vec::<(usize, usize, i16)>::with_capacity(3);
        let mut stable = [false; 3];
        for slot in 0..3 {
            if tris[index].flags & EDGE_EXTRA_INFO_FLAGS[slot] != 0 || original[slot] < 0 {
                continue;
            }
            let linked = original[slot] as usize;
            if linked >= tris.len() {
                continue;
            }
            let l = tris[linked];
            if !l.links.contains(&(index as i16)) {
                continue;
            }
            let Some(actual) = shared_edge_slot(tris[index].vertices, l.vertices) else { continue };
            if actual == slot {
                stable[slot] = true;
                continue;
            }
            if original[actual] == original[slot] {
                continue;
            }
            moves.push((slot, actual, original[slot]));
        }
        if moves.is_empty() {
            continue;
        }
        let mut moved_from = [false; 3];
        for (from, _, _) in &moves {
            moved_from[*from] = true;
            normalized[*from] = -1;
        }
        for &(_, to, link) in &moves {
            if stable[to] || (original[to] >= 0 && !moved_from[to]) {
                continue;
            }
            normalized[to] = link;
        }
        for slot in 0..3 {
            if normalized[slot] != original[slot] {
                write_i16(data, tris[index].row + TRIANGLE_LINKS_OFFSET + slot * 2, normalized[slot], "triangle edge")?;
            }
        }
        tris[index].links = normalized;
    }
    *offset = end;
    Ok(TriangleTable { start, count })
}

fn clear_invalid_triangle_extra_info_flags(data: &mut [u8], table: TriangleTable, edge_links: usize) -> Result<(), Error> {
    for i in 0..table.count {
        let row = table.start + i * TRIANGLE_ROW_SIZE;
        let original = read_u16(data, row + TRIANGLE_FLAGS_OFFSET, "triangle flags")?;
        let mut flags = original;
        for (slot, bit) in EDGE_EXTRA_INFO_FLAGS.into_iter().enumerate() {
            if flags & bit == 0 {
                continue;
            }
            let link = read_i16(data, row + TRIANGLE_LINKS_OFFSET + slot * 2, "triangle edge")?;
            if link < 0 || link as usize >= edge_links {
                flags &= !bit;
            }
        }
        if flags != original {
            write_u16(data, row + TRIANGLE_FLAGS_OFFSET, flags, "triangle flags")?;
        }
    }
    Ok(())
}

fn shared_edge_slot(current: [u16; 3], linked: [u16; 3]) -> Option<usize> {
    let mut found = None;
    for cs in 0..3 {
        let ce = edge_vertices(current, cs);
        for ls in 0..3 {
            let le = edge_vertices(linked, ls);
            if (ce[0] == le[0] && ce[1] == le[1]) || (ce[0] == le[1] && ce[1] == le[0]) {
                if found.is_some() {
                    return None;
                }
                found = Some(cs);
            }
        }
    }
    found
}

fn edge_vertices(v: [u16; 3], slot: usize) -> [u16; 2] {
    match slot {
        0 => [v[0], v[1]],
        1 => [v[1], v[2]],
        _ => [v[2], v[0]],
    }
}

fn rewrite_edge_links(data: &mut [u8], offset: &mut usize, mapper: &mut Mapper, cx: &Context) -> Result<usize, Error> {
    let count = read_count(data, offset, "edge links")?;
    let start = *offset;
    let end = rows_end(start, count, 11, data.len(), "edge links")?;
    for i in 0..count {
        rewrite_formid_at(data, start + i * 11 + 4, b"NAVM", mapper, cx)?;
    }
    *offset = end;
    Ok(count)
}

fn rewrite_door_links(data: &mut [u8], offset: &mut usize, mapper: &mut Mapper, cx: &Context) -> Result<(), Error> {
    let count = read_count(data, offset, "door links")?;
    let start = *offset;
    let end = rows_end(start, count, 10, data.len(), "door links")?;
    for i in 0..count {
        rewrite_formid_at(data, start + i * 10 + 6, b"REFR", mapper, cx)?;
    }
    *offset = end;
    Ok(())
}

fn rewrite_parent_cell_at(data: &mut [u8], offset: usize, mapper: &mut Mapper, cx: &Context) -> Result<(), Error> {
    let raw = read_u32(data, offset, "parent cell")?;
    if raw == NAVMESH_GEN_CELL_LOCAL {
        let target = cx.target_raw(FormKey { plugin: cx.fallout4, local: NAVMESH_GEN_CELL_LOCAL });
        return write_u32(data, offset, target, "parent cell");
    }
    rewrite_formid_at(data, offset, b"CELL", mapper, cx)
}

fn rewrite_precut_mnam(data: &mut Vec<u8>, mapper: &mut Mapper, cx: &Context, triangle_count: Option<usize>, remap: Option<&[Option<usize>]>) -> Result<(), Error> {
    let mut offset = 0;
    let mut out = Vec::with_capacity(data.len());
    while offset < data.len() {
        if offset + 6 > data.len() {
            return Err(malformed(format!("MNAM entry header exceeds payload: offset={offset} len={}", data.len())));
        }
        let raw = read_u32(data, offset, "MNAM reference")?;
        let target = mapped_raw(raw, b"REFR", mapper, cx);
        let count = read_u16(data, offset + 4, "MNAM triangle count")? as usize;
        let start = offset + 6;
        let end = rows_end(start, count, 2, data.len(), "MNAM triangle list")?;
        let mut tris = Vec::with_capacity(count);
        for i in 0..count {
            let old = read_u16(data, start + i * 2, "MNAM triangle index")? as usize;
            let new = match (remap, triangle_count) {
                (Some(remap), _) => remap.get(old).and_then(|v| *v),
                (None, Some(n)) => (old < n).then_some(old),
                (None, None) => Some(old),
            };
            let Some(new) = new else { continue };
            tris.push(u16::try_from(new).map_err(|_| malformed("MNAM triangle index exceeds u16"))?);
        }
        let n = u16::try_from(tris.len()).map_err(|_| malformed("MNAM triangle count exceeds u16"))?;
        out.extend_from_slice(&target.to_le_bytes());
        out.extend_from_slice(&n.to_le_bytes());
        for t in tris {
            out.extend_from_slice(&t.to_le_bytes());
        }
        offset = end;
    }
    *data = out;
    Ok(())
}

fn rewrite_formid_at(data: &mut [u8], offset: usize, sig: &Sig, mapper: &mut Mapper, cx: &Context) -> Result<(), Error> {
    let label = String::from_utf8_lossy(sig);
    let raw = read_u32(data, offset, &label)?;
    let target = mapped_raw(raw, sig, mapper, cx);
    write_u32(data, offset, target, &label)
}

fn mapped_raw(raw: u32, sig: &Sig, mapper: &mut Mapper, cx: &Context) -> u32 {
    let Some(source) = cx.source_key(raw) else { return raw };
    let target = mapper.lookup(source).unwrap_or_else(|| mapper.allocate_or_resolve(source, None, *sig));
    cx.target_raw(target)
}

fn skip_counted_rows(data: &[u8], offset: &mut usize, row: usize, label: &'static str) -> Result<(), Error> {
    let count = read_count(data, offset, label)?;
    *offset = rows_end(*offset, count, row, data.len(), label)?;
    Ok(())
}

fn read_count(data: &[u8], offset: &mut usize, label: &str) -> Result<usize, Error> {
    let n = read_u32(data, *offset, label)? as usize;
    *offset += 4;
    Ok(n)
}

fn rows_end(offset: usize, count: usize, row: usize, len: usize, label: &str) -> Result<usize, Error> {
    let bytes = count.checked_mul(row).ok_or_else(|| malformed(format!("{label} row byte count overflow")))?;
    let end = offset.checked_add(bytes).ok_or_else(|| malformed(format!("{label} row end overflow")))?;
    if end > len {
        return Err(malformed(format!("{label} rows exceed payload: offset={offset} count={count} row_size={row} len={len}")));
    }
    Ok(end)
}

fn bytes_at<const N: usize>(data: &[u8], offset: usize, label: &str, what: &str) -> Result<[u8; N], Error> {
    data.get(offset..offset + N).map(|b| b.try_into().unwrap()).ok_or_else(|| malformed(format!("{label} {what} at offset {offset} exceeds len {}", data.len())))
}

fn read_u16(data: &[u8], offset: usize, label: &str) -> Result<u16, Error> {
    bytes_at::<2>(data, offset, label, "u16").map(u16::from_le_bytes)
}

fn read_i16(data: &[u8], offset: usize, label: &str) -> Result<i16, Error> {
    bytes_at::<2>(data, offset, label, "i16").map(i16::from_le_bytes)
}

fn read_f32(data: &[u8], offset: usize, label: &str) -> Result<f32, Error> {
    bytes_at::<4>(data, offset, label, "f32").map(f32::from_le_bytes)
}

fn read_u32(data: &[u8], offset: usize, label: &str) -> Result<u32, Error> {
    bytes_at::<4>(data, offset, label, "u32").map(u32::from_le_bytes)
}

fn write_at<const N: usize>(data: &mut [u8], offset: usize, bytes: [u8; N], label: &str, what: &str) -> Result<(), Error> {
    let len = data.len();
    data.get_mut(offset..offset + N).ok_or_else(|| malformed(format!("{label} {what} at offset {offset} exceeds len {len}")))?.copy_from_slice(&bytes);
    Ok(())
}

fn write_u32(data: &mut [u8], offset: usize, value: u32, label: &str) -> Result<(), Error> {
    write_at(data, offset, value.to_le_bytes(), label, "u32")
}

fn write_i16(data: &mut [u8], offset: usize, value: i16, label: &str) -> Result<(), Error> {
    write_at(data, offset, value.to_le_bytes(), label, "i16")
}

fn write_u16(data: &mut [u8], offset: usize, value: u16, label: &str) -> Result<(), Error> {
    write_at(data, offset, value.to_le_bytes(), label, "u16")
}

pub struct SkyrimNavmeshes {
    pub converted: FxHashMap<u32, Vec<u8>>,
    pub failures: FxHashMap<u32, String>,
}

impl SkyrimNavmeshes {
    pub fn prepare(source: &Plugin) -> Self {
        let mut payloads = Vec::new();
        let mut failures = FxHashMap::default();
        for &id in source.form_ids(b"NAVM") {
            let Some(rec) = source.read(id) else {
                failures.insert(id, "record decode failed".to_string());
                continue;
            };
            match rec.first(b"NVNM") {
                Some(bytes) if !bytes.is_empty() => payloads.push((id, bytes.to_vec())),
                _ => {
                    failures.insert(id, "missing NVNM geometry".to_string());
                }
            }
        }
        let borrowed: Vec<(u32, &[u8])> = payloads.iter().map(|(id, b)| (*id, b.as_slice())).collect();
        let batch = esp_authoring_core::nvnm::convert_skyrim_nvnm_set_to_fo4_lossy(&borrowed);
        for f in batch.failures {
            failures.insert(f.form_id, f.error.to_string());
        }
        let mut converted: FxHashMap<u32, Vec<u8>> = batch.converted.into_iter().map(|c| (c.form_id, c.bytes)).collect();
        esp_authoring_core::nvnm::fill_headroom(&mut converted);
        SkyrimNavmeshes { converted, failures }
    }

    pub fn install(&self, rec: &mut TRec, kinds: &[Kind], source_raw: u32, source_key: FormKey) -> Result<(), ConversionError> {
        let bytes = self.converted.get(&source_raw).ok_or_else(|| {
            self.failures.get(&source_raw).cloned().unwrap_or_else(|| format!("no converted v15 geometry for Skyrim NAVM {:06X}", source_key.local))
        })?;
        let at = rec.position(b"NVNM").ok_or(ConversionError::InvalidData("translated Skyrim NAVM has no NVNM field".into()))?;
        if !kinds[at].is_bytes() {
            return Err(ConversionError::InvalidData("translated Skyrim NAVM NVNM field is not raw bytes".into()));
        }
        rec.replace_data(at, bytes.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_triangle(vertices: [(f32, f32, f32); 3], triangle: [u16; 3]) -> Vec<u8> {
        let mut data = vec![0_u8; 16];
        data.extend_from_slice(&3_u32.to_le_bytes());
        for (x, y, z) in vertices {
            for v in [x, y, z] {
                data.extend_from_slice(&v.to_le_bytes());
            }
        }
        data.extend_from_slice(&1_u32.to_le_bytes());
        let mut row = [0_u8; 21];
        for (i, v) in triangle.iter().enumerate() {
            row[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
        row[6..12].fill(0xFF);
        data.extend_from_slice(&row);
        for _ in 0..5 {
            data.extend_from_slice(&0_u32.to_le_bytes());
        }
        data
    }

    /// A one-triangle Skyrim NVNM v12 in exterior cell (0, 1) of worldspace 0x3C.
    fn skyrim_v12(vertices: [(f32, f32, f32); 3]) -> Vec<u8> {
        let mut b = Vec::new();
        for v in [12u32, 0, 0x3C] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&0i16.to_le_bytes());
        b.extend_from_slice(&1i16.to_le_bytes());
        b.extend_from_slice(&3u32.to_le_bytes());
        vertices.iter().flat_map(|&(x, y, z)| [x, y, z]).for_each(|v| b.extend_from_slice(&v.to_le_bytes()));
        b.extend_from_slice(&1u32.to_le_bytes());
        for v in [0u16, 1, 2, 0xFFFF, 0xFFFF, 0xFFFF, 0x0800, 0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&[0; 12]); // no edge links, doors or cover triangles
        b.extend_from_slice(&1u32.to_le_bytes());
        for v in [1000.0f32, 1000.0, 0.0, 0.0, 0.0, 1000.0, 1000.0, 1000.0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&0i16.to_le_bytes());
        b
    }

    #[test]
    fn skyrim_ground_navmesh_under_a_separate_upper_one_gets_its_headroom() {
        use conv_core::plugin::{Rec, Sub};
        let navm = |form_id, nvnm| Rec { sig: *b"NAVM", form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![Sub { sig: *b"NVNM", data: nvnm }] };
        let ground = skyrim_v12([(0.0, 0.0, 0.0), (400.0, 0.0, 10.0), (0.0, 400.0, 20.0)]);
        let deck = skyrim_v12([(100.0, 100.0, 500.0), (380.0, 100.0, 500.0), (100.0, 380.0, 510.0)]);
        let source = Plugin::from_records("Skyrim.esm", &[], &[navm(0x800, ground), navm(0x801, deck)]).unwrap();
        let navmeshes = SkyrimNavmeshes::prepare(&source);
        assert!(navmeshes.failures.is_empty(), "{:?}", navmeshes.failures);
        let height = |id: u32| {
            let payload = esp_authoring_core::nvnm::parse_nvnm(&navmeshes.converted[&id]).unwrap();
            f32::from_le_bytes(payload.triangles[0].cover_marker[0..4].try_into().unwrap())
        };
        assert_eq!(height(0x800), 480.0, "the deck's lowest vertex minus the ground's highest");
        assert_eq!(height(0x801), f32::MAX, "nothing over the deck");
    }

    #[test]
    fn legacy_cleanup_keeps_a_subunit_triangle_the_fo76_policy_drops_and_drops_degenerate_ones() {
        let geometry = one_triangle([(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0)], [0, 1, 2]);
        let count = |cleanup| cleanup_geometry(&mut geometry.clone(), cleanup).unwrap().triangle_count;
        assert_eq!(count(Cleanup::LegacyFallout), 1);
        assert_eq!(count(Cleanup::Fo76), 0);
        let repeated = one_triangle([(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0)], [0, 1, 1]);
        let flat = one_triangle([(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (2.0, 0.0, 0.0)], [0, 1, 2]);
        for mut geometry in [repeated, flat] {
            assert_eq!(cleanup_geometry(&mut geometry, Cleanup::LegacyFallout).unwrap().triangle_count, 0);
        }
    }
}
