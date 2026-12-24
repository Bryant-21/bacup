//! Phase `starfield_navmesh`: FO4 `NAVM` to Starfield `NAVM` + `NAVI`; [`to_fo4`] runs the same geometry back ([`Direction`]).
//! Runs after `starfield_cells`: every mesh is parented to a CELL that phase wrote.
//!
//! NVNM v17 is FO4's v15 plus a per-vertex border flag, 12-byte cover rows and a `u16,u16` trailer. Only traversal
//! bits 0x2/0x4 carry over. Edge links are type 0 only; FO4's type-1/2 ledge links become NAVI jump traversals.
//! Starfield keeps each exterior vertex inside its parent's 100 m square, so every FO4 mesh is clipped to that lattice
//! (one NAVM per cell) and all links and cover rows are rebuilt from the clipped geometry.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use bytes::Bytes;
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::FormKey;
use conv_world::navi::nvmi::{NAVI_NVMI_FLAG_IS_ISLAND, encode_navmesh_island_data, navmesh_island_data};
use esp_authoring_core::nvnm::{
    NvnmCoverTriangleMapping, NvnmDoorRef, NvnmEdgeLink, NvnmGrid, NvnmGridCell, NvnmParent, NvnmPayload, NvnmTriangle, NvnmVertex,
    NvnmWaypoint, STARFIELD_NVNM_TRAILER, STARFIELD_NVNM_VERSION, StarfieldNvnm, parse_nvnm, write_nvnm, write_starfield_nvnm,
};
use std::sync::atomic::AtomicBool;
use esp_authoring_core::plugin_runtime::{
    FO4_PATHING_CELL_CRC_HASH, NativePluginSlot, effective_subrecords_for_record, ParsedGroup, ParsedItem, ParsedRecord, ParsedSubrecord, WriteEffect,
    plugin_handle_store_ref,
};
use conv_rules_starfield::translate::navmesh::cover::{
    FO4_COVER_CONTINUOUS, FO4_COVER_HEIGHT, FO4_COVER_START, SF_COVER_CONTINUOUS, SF_COVER_EXTRA_DEFAULT, SF_COVER_UNKNOWN_SET,
    sf_connected_height, sf_cover_height,
};
use rustc_hash::FxHashMap;

use super::starfield_cells::{SF_EXTERIOR_CELL_DATA_FLAGS, encode_exterior_grid_label, exterior_grid_payload, group, raw_form_id_map};
use crate::game::Game;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::run::ConversionRun;
use conv_core::converter_ids::{ConverterKey, form};
use crate::window_ids::WindowIds;

const FO4_TO_SF: f32 = 1.0 / 69.99125;
const SF_CELL_METERS: f32 = 100.0;
const DOOR_PORTAL_CRC: u32 = 0xE48B_73F3;
const TRI_EDGE_LINK_BITS: u16 = 0x0007;
const TRI_DOOR: u16 = 0x0400;
const TRAVERSAL_SHARED_BITS: u8 = 0x06;
/// NAVM record flag 31: the CK's navmesh-generation scratch mesh, never loaded as geometry.
const NAVMESH_GEN_CELL_FLAG: u32 = 0x8000_0000;
const STARFIELD_NAVI_OBJECT_ID: u32 = 0x0FF1;
const MIN_TRIANGLE_AREA: f32 = 1e-6;
/// Vertices within a piece weld at 1 mm; edges match across pieces at 1 cm.
const WELD_SCALE: f32 = 1000.0;
const LINK_SCALE: f32 = 100.0;
/// Limits in metres for two edges on one Starfield cut line: sideways gap, step in height, shortest common stretch.
/// Of the 163,000 links the source stores, 98 % are within 1 cm sideways and all but 40 within 0.4 m in height.
const SEAM_GAP: f32 = 0.02;
const SEAM_STEP: f32 = 0.5;
const SEAM_OVERLAP: f32 = 0.05;

/// The traversal type every vanilla Starfield jump row carries.
const SF_TRAVERSAL_TYPE: u32 = 0xDAF9_4F6D;
const SF_TRAVERSAL_FLAGS_JUMP: u32 = 0x4;
/// `TraversalJumpDefault` in `Starfield.esm`.
const SF_TRAVERSAL_JUMP_OBJECT_ID: u32 = 0xAFF2;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StarfieldNavmeshReport {
    pub source_navmeshes: u32,
    pub source_navmeshes_unparsed: u32,
    pub source_navmeshes_unparented: u32,
    pub navmeshes_emitted: u32,
    pub source_triangles: u32,
    pub triangles_emitted: u32,
    pub source_triangles_dropped: u32,
    pub internal_links: u32,
    pub edge_links: u32,
    pub open_edges: u32,
    pub ambiguous_edges: u32,
    pub doors_kept: u32,
    pub doors_dropped: u32,
    pub waypoints_kept: u32,
    pub waypoints_dropped: u32,
    pub cover_rows_source: u32,
    pub cover_rows_emitted: u32,
    /// Source rows that reached no piece (an undecodable span, or a piece out of `u16` vertices).
    pub cover_rows_dropped: u32,
    pub cover_map_rows: u32,
    pub traversals_kept: u32,
    pub traversals_dropped: u32,
    pub door_links_set: u32,
    pub door_links_dropped: u32,
    pub cells_created: u32,
    pub navi_infos: u32,
}

type Point = [f32; 3];

#[derive(Debug, Clone, Copy, PartialEq)]
struct TriAttrs {
    height: f32,
    traversal: u8,
    flags: u16,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame {
    scale: f32,
    cell: f32,
    /// Target units per metre; scales every metre-tuned tolerance.
    metre: f32,
}

const TO_STARFIELD: Frame = Frame { scale: FO4_TO_SF, cell: SF_CELL_METERS, metre: 1.0 };

impl Frame {
    fn point(self, v: &NvnmVertex) -> Point {
        [v.x * self.scale, v.y * self.scale, v.z * self.scale]
    }

    fn index(self, c: f32) -> i32 {
        (c / self.cell).floor() as i32
    }
}

fn source_attrs(triangle: &NvnmTriangle, frame: Frame) -> TriAttrs {
    let height = f32::from_le_bytes(triangle.cover_marker[0..4].try_into().unwrap());
    TriAttrs {
        // FLT_MAX marks "no ceiling" and must stay unscaled.
        height: if height < f32::MAX { height * frame.scale } else { height },
        traversal: triangle.cover_marker[4] & TRAVERSAL_SHARED_BITS,
        flags: triangle.flags & !(TRI_EDGE_LINK_BITS | TRI_DOOR),
    }
}

/// One output NAVM: the part of one source mesh inside one Starfield cell (interiors: the whole mesh).
#[derive(Debug)]
pub(crate) struct Piece {
    pub source: u32,
    pub cell: Option<(i32, i32)>,
    vertices: Vec<Point>,
    triangles: Vec<([u16; 3], TriAttrs)>,
    /// (piece triangle, source door ref raw FormID)
    doors: Vec<(u16, u32)>,
    /// (source triangle, piece triangle) for every source triangle whose first fragment is here.
    homes: Vec<(u16, u16)>,
    waypoints: Vec<NvnmWaypoint>,
    cover: Vec<CoverRow>,
    jumps: Vec<Jump>,
    weld: FxHashMap<[i32; 3], u16>,
    metre: f32,
}

/// One cover row of a piece. A `continuous` end is a `u16` fraction of the span, else a piece vertex.
#[derive(Debug, Clone, Copy)]
struct CoverRow {
    ends: [u16; 2],
    continuous: [bool; 2],
    /// Whether each end is the source row's own end (a cell cut makes a new, unconnected end).
    original: [bool; 2],
    points: [Point; 2],
    /// FO4 `uiData`.
    data: u32,
}

/// An FO4 ledge edge link (edge-link type 1/2), carried as a Starfield NAVI jump traversal.
#[derive(Debug, Clone, Copy)]
struct Jump {
    from: Point,
    to: Point,
    target: (u32, Option<(i32, i32)>),
}

fn quantize(p: Point, scale: f32) -> [i32; 3] {
    p.map(|c| (c * scale).round() as i32)
}

fn area(p: [Point; 3]) -> f32 {
    let (u, v) = (sub(p[1], p[0]), sub(p[2], p[0]));
    let c = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
    0.5 * (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt()
}

/// Twice the signed XY area (positive = counter-clockwise from above), in f64 like the NVNM validator.
fn cross_z(p: [Point; 3]) -> f64 {
    let d = |i: usize, axis: usize| (p[i][axis] - p[0][axis]) as f64;
    d(1, 0) * d(2, 1) - d(1, 1) * d(2, 0)
}

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

impl Piece {
    fn new(source: u32, cell: Option<(i32, i32)>, metre: f32) -> Self {
        Self { source, cell, vertices: Vec::new(), triangles: Vec::new(), doors: Vec::new(), homes: Vec::new(), waypoints: Vec::new(), cover: Vec::new(), jumps: Vec::new(), weld: FxHashMap::default(), metre }
    }

    fn vertex(&mut self, p: Point) -> Option<u16> {
        let key = quantize(p, WELD_SCALE / self.metre);
        if let Some(&index) = self.weld.get(&key) {
            return Some(index);
        }
        let index = u16::try_from(self.vertices.len()).ok()?;
        self.vertices.push(p);
        self.weld.insert(key, index);
        Some(index)
    }

    fn push_triangle(&mut self, p: [Point; 3], attrs: TriAttrs, up: bool) -> Option<u16> {
        if area(p) < MIN_TRIANGLE_AREA * self.metre * self.metre || self.triangles.len() >= i16::MAX as usize {
            return None;
        }
        // An edge under the link tolerance can never be linked.
        let q = p.map(|c| quantize(c, LINK_SCALE / self.metre));
        if q[0] == q[1] || q[1] == q[2] || q[0] == q[2] {
            return None;
        }
        let v = [self.vertex(p[0])?, self.vertex(p[1])?, self.vertex(p[2])?];
        if v[0] == v[1] || v[1] == v[2] || v[0] == v[2] {
            return None;
        }
        // A near-vertical sliver can flip winding when clipped or welded; the engine reads that as a
        // downfacing normal.
        if up && cross_z(v.map(|i| self.vertices[i as usize])) < 0.0 {
            return None;
        }
        self.triangles.push((v, attrs));
        Some((self.triangles.len() - 1) as u16)
    }
}

/// The edge point at `axis == bound`, from ordered endpoints so triangles sharing the edge get the identical point.
fn intersect(a: Point, b: Point, axis: usize, bound: f32) -> Point {
    let (a, b) = if a.partial_cmp(&b) == Some(std::cmp::Ordering::Greater) { (b, a) } else { (a, b) };
    let t = (bound - a[axis]) / (b[axis] - a[axis]);
    let mut p = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]), a[2] + t * (b[2] - a[2])];
    p[axis] = bound;
    p
}

/// Sutherland-Hodgman against one axis-aligned half-plane.
fn clip(poly: &[Point], axis: usize, bound: f32, keep_above: bool) -> Vec<Point> {
    let inside = |p: &Point| if keep_above { p[axis] >= bound } else { p[axis] <= bound };
    let mut out = Vec::with_capacity(poly.len() + 2);
    for (i, &a) in poly.iter().enumerate() {
        let b = poly[(i + 1) % poly.len()];
        if inside(&a) {
            out.push(a);
        }
        if inside(&a) != inside(&b) {
            out.push(intersect(a, b, axis, bound));
        }
    }
    out
}

fn clip_to_cells(p: [Point; 3], frame: Frame) -> Vec<((i32, i32), Vec<Point>)> {
    let range = |axis: usize| {
        let (lo, hi) = (p.iter().map(|v| v[axis]).fold(f32::MAX, f32::min), p.iter().map(|v| v[axis]).fold(f32::MIN, f32::max));
        frame.index(lo)..=frame.index(hi)
    };
    let (xs, ys) = (range(0), range(1));
    if xs.start() == xs.end() && ys.start() == ys.end() {
        return vec![((*xs.start(), *ys.start()), p.to_vec())];
    }
    let size = frame.cell;
    let mut out = Vec::new();
    for x in xs {
        for y in ys.clone() {
            let (x0, y0) = (x as f32 * size, y as f32 * size);
            let mut poly = clip(&p, 0, x0, true);
            poly = clip(&poly, 0, x0 + size, false);
            poly = clip(&poly, 1, y0, true);
            poly = clip(&poly, 1, y0 + size, false);
            if poly.len() >= 3 {
                out.push(((x, y), poly));
            }
        }
    }
    out
}

/// Clipped half-plane by half-plane like [`clip_to_cells`] so cuts land on bit-identical points.
fn clip_segment_to_cells(a: Point, b: Point, frame: Frame) -> Vec<((i32, i32), [Point; 2])> {
    let range = |axis: usize| frame.index(a[axis].min(b[axis]))..=frame.index(a[axis].max(b[axis]));
    let size = frame.cell;
    let half = |s: [Point; 2], axis: usize, bound: f32, keep_above: bool| -> Option<[Point; 2]> {
        let inside = |p: &Point| if keep_above { p[axis] >= bound } else { p[axis] <= bound };
        match (inside(&s[0]), inside(&s[1])) {
            (true, true) => Some(s),
            (false, false) => None,
            (true, false) => Some([s[0], intersect(s[0], s[1], axis, bound)]),
            (false, true) => Some([intersect(s[0], s[1], axis, bound), s[1]]),
        }
    };
    let mut out = Vec::new();
    for x in range(0) {
        for y in range(1) {
            let (x0, y0) = (x as f32 * size, y as f32 * size);
            let s = half([a, b], 0, x0, true)
                .and_then(|s| half(s, 0, x0 + size, false))
                .and_then(|s| half(s, 1, y0, true))
                .and_then(|s| half(s, 1, y0 + size, false));
            if let Some(s) = s.filter(|s| s[0] != s[1]) {
                out.push(((x, y), s));
            }
        }
    }
    out
}

struct CoverSpan {
    a: Point,
    b: Point,
    /// (source row, from, to, uiData): the row's ends as fractions of `a -> b`.
    rows: Vec<(usize, f32, f32, u32)>,
}

/// FO4 cover rows as spans: rows from one whose left end is a vertex to the next whose right end is a vertex.
/// Continuous ends in between are fractions along that vertex-to-vertex segment.
fn cover_spans(nvnm: &NvnmPayload, frame: Frame) -> Vec<CoverSpan> {
    let rows: Vec<(u16, u16, u32)> = nvnm.cover_array.iter().map(|c| (c.vertex_1, c.vertex_2, u32::from_le_bytes([c.data_byte_1, c.data_byte_2, c.data_byte_3, c.data_byte_4]))).collect();
    let vertex = |v: u16| nvnm.vertices.get(v as usize).map(|v| frame.point(v));
    let fraction = |v: u16| v as f32 / 65535.0;
    let mut spans = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        let Some(a) = (rows[i].2 & FO4_COVER_CONTINUOUS[0] == 0).then(|| vertex(rows[i].0)).flatten() else {
            i += 1;
            continue;
        };
        let Some(j) = (i..rows.len()).find(|&k| rows[k].2 & FO4_COVER_CONTINUOUS[1] == 0) else { break };
        if let Some(b) = vertex(rows[j].1).filter(|b| *b != a) {
            let rows = (i..=j).map(|k| (k, if k == i { 0.0 } else { fraction(rows[k].0) }, if k == j { 1.0 } else { fraction(rows[k].1) }, rows[k].2)).collect();
            spans.push(CoverSpan { a, b, rows });
        }
        i = j + 1;
    }
    spans
}

fn lerp(a: Point, b: Point, t: f32) -> Point {
    [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]), a[2] + t * (b[2] - a[2])]
}

fn param_on(a: Point, b: Point, p: Point) -> f32 {
    let (d, q) = (sub(b, a), sub(p, a));
    (d[0] * q[0] + d[1] * q[1] + d[2] * q[2]) / (d[0] * d[0] + d[1] * d[1] + d[2] * d[2])
}

/// Re-expresses each source cover span on the pieces it crosses. Cut ends reuse the vertices the triangle clip made,
/// and inner ends are re-fractioned along the shorter span.
fn place_cover(nvnm: &NvnmPayload, pieces: &mut BTreeMap<Option<(i32, i32)>, Piece>, exterior: bool, frame: Frame, report: &mut StarfieldNavmeshReport) {
    let mut placed = vec![false; nvnm.cover_array.len()];
    for span in cover_spans(nvnm, frame) {
        let (a, b) = (span.a, span.b);
        let parts = if exterior { clip_segment_to_cells(a, b, frame).into_iter().map(|(c, s)| (Some(c), s)).collect() } else { vec![(None, [a, b])] };
        for (cell, [p, q]) in parts {
            let Some(piece) = pieces.get_mut(&cell) else { continue };
            // A cover end may be a vertex no triangle uses.
            let (Some(vp), Some(vq)) = (piece.vertex(p), piece.vertex(q)) else { continue };
            let (t0, t1) = (param_on(a, b, p), param_on(a, b, q));
            let first = piece.cover.len();
            for &(row, from, to, data) in &span.rows {
                let (l, r) = (from.max(t0), to.min(t1));
                if r - l <= 1e-6 {
                    continue;
                }
                let end = |t: f32, vertex: u16, at_vertex: bool| if at_vertex { (vertex, false) } else { ((((t - t0) / (t1 - t0)) * 65535.0).round().clamp(0.0, 65535.0) as u16, true) };
                let (left, right) = (end(l, vp, l <= t0 + 1e-6), end(r, vq, r >= t1 - 1e-6));
                piece.cover.push(CoverRow {
                    ends: [left.0, right.0],
                    continuous: [left.1, right.1],
                    original: [l == from, r == to],
                    points: [lerp(a, b, l), lerp(a, b, r)],
                    data,
                });
                placed[row] = true;
            }
            // The engine walks a span from a vertex start to a vertex end; a skipped sliver row would
            // leave a fraction there, so pin both ends to the part's vertices.
            if piece.cover.len() > first {
                let last = piece.cover.len() - 1;
                (piece.cover[first].ends[0], piece.cover[first].continuous[0], piece.cover[first].points[0]) = (vp, false, p);
                (piece.cover[last].ends[1], piece.cover[last].continuous[1], piece.cover[last].points[1]) = (vq, false, q);
            }
        }
    }
    report.cover_rows_source += placed.len() as u32;
    report.cover_rows_dropped += placed.iter().filter(|p| !**p).count() as u32;
}

fn edge_midpoint(nvnm: &NvnmPayload, triangle: usize, slot: usize, frame: Frame) -> Option<Point> {
    let t = nvnm.triangles.get(triangle)?;
    let a = nvnm.vertices.get(*t.vertices.get(slot)? as usize)?;
    let b = nvnm.vertices.get(t.vertices[(slot + 1) % 3] as usize)?;
    Some(lerp(frame.point(a), frame.point(b), 0.5))
}

/// Scales every source mesh of one pathing group to target units and cuts it into pieces (exteriors: one per cell).
pub(crate) fn split_meshes(meshes: &[(u32, &NvnmPayload)], exterior: bool, frame: Frame, report: &mut StarfieldNavmeshReport) -> Vec<Piece> {
    let mut out = Vec::new();
    let by_id: FxHashMap<u32, &NvnmPayload> = meshes.iter().copied().collect();
    let cell_of = |p: Point| exterior.then(|| (frame.index(p[0]), frame.index(p[1])));
    for &(source, nvnm) in meshes {
        let mut pieces: BTreeMap<Option<(i32, i32)>, Piece> = BTreeMap::new();
        let mut home: Vec<Option<(Option<(i32, i32)>, u16)>> = vec![None; nvnm.triangles.len()];
        for (index, triangle) in nvnm.triangles.iter().enumerate() {
            report.source_triangles += 1;
            let corners: Option<Vec<Point>> = triangle.vertices.iter().map(|&v| nvnm.vertices.get(v as usize).map(|v| frame.point(v))).collect();
            let Some(corners) = corners else {
                report.source_triangles_dropped += 1;
                continue;
            };
            let corners: [Point; 3] = corners.try_into().unwrap();
            let attrs = source_attrs(triangle, frame);
            let up = cross_z(triangle.vertices.map(|v| nvnm.vertices[v as usize]).map(|v| [v.x, v.y, v.z])) >= 0.0;
            let polygons = if exterior { clip_to_cells(corners, frame).into_iter().map(|(cell, poly)| (Some(cell), poly)).collect() } else { vec![(None, corners.to_vec())] };
            for (cell, poly) in polygons {
                let piece = pieces.entry(cell).or_insert_with(|| Piece::new(source, cell, frame.metre));
                for k in 1..poly.len() - 1 {
                    if let Some(t) = piece.push_triangle([poly[0], poly[k], poly[k + 1]], attrs, up) {
                        home[index].get_or_insert((cell, t));
                    }
                }
            }
            match home[index] {
                Some((cell, t)) => pieces.get_mut(&cell).unwrap().homes.push((index as u16, t)),
                None => report.source_triangles_dropped += 1,
            }
        }
        for door in &nvnm.door_refs {
            match usize::try_from(door.triangle_index).ok().and_then(|t| home.get(t).copied().flatten()) {
                Some((cell, t)) => pieces.get_mut(&cell).unwrap().doors.push((t, door.door_ref_form_id)),
                None => report.doors_dropped += 1,
            }
        }
        for waypoint in &nvnm.waypoints {
            match usize::try_from(waypoint.triangle).ok().and_then(|t| home.get(t).copied().flatten()) {
                Some((cell, t)) => {
                    let p = frame.point(&NvnmVertex { x: waypoint.x, y: waypoint.y, z: waypoint.z });
                    pieces.get_mut(&cell).unwrap().waypoints.push(NvnmWaypoint { x: p[0], y: p[1], z: p[2], triangle: t as i16, flags: waypoint.flags });
                    report.waypoints_kept += 1;
                }
                None => report.waypoints_dropped += 1,
            }
        }
        for (index, triangle) in nvnm.triangles.iter().enumerate() {
            for slot in (0..3).filter(|s| triangle.flags & (1 << s) != 0) {
                let Some(row) = usize::try_from(triangle.links[slot]).ok().and_then(|l| nvnm.edge_links.get(l)).map(|e| e.row) else { continue };
                if u32::from_le_bytes(row[0..4].try_into().unwrap()) == 0 {
                    continue; // a plain portal: relinked from geometry
                }
                let target = u32::from_le_bytes(row[4..8].try_into().unwrap());
                let to = by_id.get(&target).and_then(|m| edge_midpoint(m, i16::from_le_bytes([row[8], row[9]]) as u16 as usize, row[10] as usize, frame));
                let from = edge_midpoint(nvnm, index, slot, frame);
                match (from, to) {
                    (Some(from), Some(to)) if pieces.contains_key(&cell_of(from)) => {
                        pieces.get_mut(&cell_of(from)).unwrap().jumps.push(Jump { from, to, target: (target, cell_of(to)) });
                    }
                    _ => report.traversals_dropped += 1,
                }
            }
        }
        place_cover(nvnm, &mut pieces, exterior, frame, report);
        out.extend(pieces.into_values().filter(|piece| !piece.triangles.is_empty()));
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HalfEdge {
    piece: u32,
    triangle: u16,
    slot: u8,
}

pub(crate) struct BuiltMesh {
    pub nvnm: StarfieldNvnm,
    /// Other NAVMs this one has edge links into, sorted.
    pub linked: Vec<u32>,
    pub doors: Vec<u32>,
    /// Jump traversals: (from, to, target NAVM).
    pub jumps: Vec<(Point, Point, u32)>,
}

fn edge_link_row(navmesh: u32, triangle: u16, slot: u8) -> NvnmEdgeLink {
    let mut row = [0u8; 11];
    row[4..8].copy_from_slice(&navmesh.to_le_bytes());
    row[8..10].copy_from_slice(&triangle.to_le_bytes());
    row[10] = slot;
    NvnmEdgeLink { row }
}

// Cover bit layouts of both games: `conv_rules_starfield::translate::navmesh::cover`.
fn starfield_cover_row(row: &CoverRow) -> [u8; 12] {
    let d = row.data;
    let mut data = sf_cover_height(d & FO4_COVER_HEIGHT) | SF_COVER_UNKNOWN_SET;
    let mut extra = SF_COVER_EXTRA_DEFAULT;
    for side in 0..2 {
        if row.continuous[side] {
            data |= SF_COVER_CONTINUOUS[side];
        }
        data |= (d >> (14 + 3 * side) & 7) << (11 + 3 * side); // LOS
        if row.original[side] {
            data |= sf_connected_height(d >> (8 + 3 * side) & 7) << (17 + 4 * side);
            extra |= (d >> (20 + side) & 1) << (8 + side); // extend edge
        }
    }
    if row.original[0] {
        data |= d & FO4_COVER_START;
    }
    let mut out = [0u8; 12];
    out[0..2].copy_from_slice(&row.ends[0].to_le_bytes());
    out[2..4].copy_from_slice(&row.ends[1].to_le_bytes());
    out[4..8].copy_from_slice(&data.to_le_bytes());
    out[8..12].copy_from_slice(&extra.to_le_bytes());
    out
}

/// Whether a cover row lies along the edge `p -> q` (within 2 cm, overlapping it).
fn cover_on_edge(row: &CoverRow, p: Point, q: Point, metre: f32) -> bool {
    let (ux, uy) = (q[0] - p[0], q[1] - p[1]);
    let len2 = ux * ux + uy * uy;
    if len2 < 1e-8 {
        return false;
    }
    let off = |c: Point| ((c[0] - p[0]) * uy - (c[1] - p[1]) * ux).abs() / len2.sqrt();
    let along = |c: Point| ((c[0] - p[0]) * ux + (c[1] - p[1]) * uy) / len2;
    let (a, b) = (along(row.points[0]), along(row.points[1]));
    off(row.points[0]) < 0.02 * metre && off(row.points[1]) < 0.02 * metre && a.max(b).min(1.0) - a.min(b).max(0.0) > 1e-4
}

/// Launch (horizontal speed, vertical speed, angle) of a vanilla-shaped jump arc (g = 9.8).
// shortcut: vanilla's apex choice varies per jump (the CK fits it to geometry); this uses 0.5 m above the
// higher end.
fn jump_arc(from: Point, to: Point) -> [f32; 3] {
    const G: f32 = 9.8;
    let (dxy, dz) = (((to[0] - from[0]).powi(2) + (to[1] - from[1]).powi(2)).sqrt(), to[2] - from[2]);
    let vz = (2.0 * G * (dz.max(0.0) + 0.5)).sqrt();
    let t = (vz + (vz * vz - 2.0 * G * dz).max(0.0).sqrt()) / G;
    let vh = dxy / t;
    [vh, vz, vz.atan2(vh)]
}

fn triangle_tail(attrs: TriAttrs, flags: u16) -> [u8; 9] {
    let mut tail = [0u8; 9];
    tail[0..4].copy_from_slice(&attrs.height.to_le_bytes());
    tail[4] = attrs.traversal;
    tail[5..7].copy_from_slice(&flags.to_le_bytes());
    tail
}

/// The divisor approximates vanilla's `floor(sqrt(triangles / 5))` capped at 12; the engine only needs every triangle bucketed.
pub(crate) fn build_grid(vertices: &[NvnmVertex], triangles: &[NvnmTriangle]) -> NvnmGrid {
    let divisor = (((triangles.len() as f32) / 5.0).sqrt().floor() as u32).clamp(1, 12);
    let fold = |f: fn(f32, f32) -> f32, init: f32, c: fn(&NvnmVertex) -> f32| vertices.iter().map(c).fold(init, f);
    let (min_x, min_y, min_z) = (fold(f32::min, f32::MAX, |v| v.x), fold(f32::min, f32::MAX, |v| v.y), fold(f32::min, f32::MAX, |v| v.z));
    let (max_x, max_y, max_z) = (fold(f32::max, f32::MIN, |v| v.x), fold(f32::max, f32::MIN, |v| v.y), fold(f32::max, f32::MIN, |v| v.z));
    let size_x = ((max_x - min_x) / divisor as f32).max(1e-3);
    let size_y = ((max_y - min_y) / divisor as f32).max(1e-3);
    let mut cells = vec![NvnmGridCell::default(); (divisor * divisor) as usize];
    let last = divisor as i32 - 1;
    for (index, triangle) in triangles.iter().enumerate() {
        let v = triangle.vertices.map(|i| vertices[i as usize]);
        let cell = |c: f32, min: f32, size: f32| (((c - min) / size).floor() as i32).clamp(0, last);
        let (x0, x1) = (cell(v[0].x.min(v[1].x).min(v[2].x), min_x, size_x), cell(v[0].x.max(v[1].x).max(v[2].x), min_x, size_x));
        let (y0, y1) = (cell(v[0].y.min(v[1].y).min(v[2].y), min_y, size_y), cell(v[0].y.max(v[1].y).max(v[2].y), min_y, size_y));
        for y in y0..=y1 {
            for x in x0..=x1 {
                cells[(y * divisor as i32 + x) as usize].triangle_indices.push(index as i16);
            }
        }
    }
    NvnmGrid { divisor, grid_size_x: size_x, grid_size_y: size_y, bounds_min_x: min_x, bounds_min_y: min_y, bounds_min_z: min_z, bounds_max_x: max_x, bounds_max_y: max_y, bounds_max_z: max_z, cells }
}

/// The common stretch of `edge` and an opposite edge on the same line, or nothing.
fn seam_overlap([a, b]: [Point; 2], [c, d]: [Point; 2], metre: f32) -> Option<f32> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length = dx.hypot(dy);
    let along = |p: Point| ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length;
    let (from, to) = (along(d), along(c));
    let (start, end) = (from.max(0.0), to.min(length));
    let meets = |at: f32| {
        let (p, q) = (lerp(a, b, at / length), lerp(d, c, (at - from) / (to - from)));
        ((q[0] - p[0]) * dy - (q[1] - p[1]) * dx).abs() / length <= SEAM_GAP * metre && (q[2] - p[2]).abs() <= SEAM_STEP * metre
    };
    (end - start >= SEAM_OVERLAP * metre && meets(start) && meets(end)).then_some(end - start)
}

/// Starfield cuts its navmeshes along lines and joins the sides by itself, so the corners on the two sides need not
/// coincide (up to 25 cm apart). FO4 follows links only: each open edge is paired with the open edge of another piece
/// it shares the longest stretch with.
fn seam_links(pieces: &[Piece], links: &[Vec<[Option<HalfEdge>; 3]>]) -> Vec<(HalfEdge, HalfEdge)> {
    let Some(metre) = pieces.first().map(|p| p.metre) else { return Vec::new() };
    let mut open: Vec<(HalfEdge, [Point; 2])> = Vec::new();
    for (p, piece) in pieces.iter().enumerate() {
        for (t, (v, _)) in piece.triangles.iter().enumerate() {
            for slot in (0..3).filter(|&slot| links[p][t][slot].is_none()) {
                let ends = [v[slot], v[(slot + 1) % 3]].map(|v| piece.vertices[v as usize]);
                if (ends[1][0] - ends[0][0]).hypot(ends[1][1] - ends[0][1]) >= SEAM_OVERLAP * metre {
                    open.push((HalfEdge { piece: p as u32, triangle: t as u16, slot: slot as u8 }, ends));
                }
            }
        }
    }
    // Points every half metre in squares of one metre: edges with a common stretch have points in neighbouring squares.
    let squares = |[a, b]: [Point; 2]| {
        let steps = ((b[0] - a[0]).hypot(b[1] - a[1]) / (0.5 * metre)).ceil();
        let mut out: Vec<(i32, i32)> = (0..=steps as u32).map(|k| lerp(a, b, k as f32 / steps)).map(|p| ((p[0] / metre).floor() as i32, (p[1] / metre).floor() as i32)).collect();
        out.dedup();
        out
    };
    let mut by_square: FxHashMap<(i32, i32), Vec<u32>> = FxHashMap::default();
    for (i, (_, ends)) in open.iter().enumerate() {
        for square in squares(*ends) {
            by_square.entry(square).or_default().push(i as u32);
        }
    }
    let mut pairs: Vec<(f32, u32, u32)> = Vec::new();
    for (i, (half, ends)) in open.iter().enumerate() {
        for (x, y) in squares(*ends) {
            for square in (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (x + dx, y + dy))) {
                for &j in by_square.get(&square).into_iter().flatten().filter(|&&j| j as usize > i) {
                    let (other, other_ends) = open[j as usize];
                    if other.piece != half.piece && let Some(overlap) = seam_overlap(*ends, other_ends, metre) {
                        pairs.push((overlap, i as u32, j));
                    }
                }
            }
        }
    }
    pairs.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    let mut taken = vec![false; open.len()];
    pairs
        .into_iter()
        .filter(|&(_, i, j)| {
            let free = !taken[i as usize] && !taken[j as usize];
            if free {
                (taken[i as usize], taken[j as usize]) = (true, true);
            }
            free
        })
        .map(|(_, i, j)| (open[i as usize].0, open[j as usize].0))
        .collect()
}

/// `ids[i]`/`parents[i]` are piece `i`'s target FormID and parent; `door_target` maps a source door ref to a target ref.
/// `join_seams` links pieces across Starfield's cut lines ([`seam_links`]).
pub(crate) fn assemble(
    pieces: &[Piece],
    ids: &[u32],
    parents: &[NvnmParent],
    door_target: &dyn Fn(u32) -> Option<u32>,
    join_seams: bool,
    report: &mut StarfieldNavmeshReport,
) -> Vec<BuiltMesh> {
    let mut point_ids: FxHashMap<[i32; 3], u32> = FxHashMap::default();
    let global: Vec<Vec<u32>> = pieces
        .iter()
        .map(|piece| {
            piece.vertices.iter().map(|&p| {
                let next = point_ids.len() as u32;
                *point_ids.entry(quantize(p, LINK_SCALE / piece.metre)).or_insert(next)
            }).collect()
        })
        .collect();
    drop(point_ids);
    let piece_index: FxHashMap<(u32, Option<(i32, i32)>), usize> = pieces.iter().enumerate().map(|(i, p)| ((p.source, p.cell), i)).collect();

    // (first, second, ambiguous) per undirected edge: matched within each piece first so overlapping meshes
    // keep their own adjacency, then unmatched border halves are matched across pieces.
    type Match = (HalfEdge, Option<HalfEdge>, bool);
    let add = |e: &mut Match, half: HalfEdge| match e.1 {
        None if (e.0.piece, e.0.triangle) != (half.piece, half.triangle) => e.1 = Some(half),
        _ => e.2 = true,
    };
    let mut local: FxHashMap<(u32, u32, u32), Match> = FxHashMap::default();
    for (p, piece) in pieces.iter().enumerate() {
        for (t, (v, _)) in piece.triangles.iter().enumerate() {
            for slot in 0..3 {
                let (a, b) = (global[p][v[slot] as usize], global[p][v[(slot + 1) % 3] as usize]);
                if a == b {
                    continue;
                }
                let half = HalfEdge { piece: p as u32, triangle: t as u16, slot: slot as u8 };
                local.entry((p as u32, a.min(b), a.max(b))).and_modify(|e| add(e, half)).or_insert((half, None, false));
            }
        }
    }
    let mut links: Vec<Vec<[Option<HalfEdge>; 3]>> = pieces.iter().map(|p| vec![[None; 3]; p.triangles.len()]).collect();
    fn link(links: &mut [Vec<[Option<HalfEdge>; 3]>], a: HalfEdge, b: HalfEdge) {
        links[a.piece as usize][a.triangle as usize][a.slot as usize] = Some(b);
        links[b.piece as usize][b.triangle as usize][b.slot as usize] = Some(a);
    }
    let mut across: FxHashMap<(u32, u32), Match> = FxHashMap::default();
    let mut local: Vec<((u32, u32, u32), Match)> = local.into_iter().collect();
    local.sort_unstable_by_key(|(key, _)| *key);
    for ((_, a, b), (first, second, ambiguous)) in local {
        match (second, ambiguous) {
            (_, true) => report.ambiguous_edges += 1,
            (Some(second), false) => link(&mut links, first, second),
            (None, false) => {
                across.entry((a, b)).and_modify(|e| add(e, first)).or_insert((first, None, false));
            }
        }
    }
    for (a, b, ambiguous) in across.into_values() {
        if ambiguous {
            report.ambiguous_edges += 1;
        } else if let Some(b) = b {
            link(&mut links, a, b);
        }
    }
    if join_seams {
        for (a, b) in seam_links(pieces, &links) {
            link(&mut links, a, b);
        }
    }

    pieces
        .iter()
        .enumerate()
        .map(|(p, piece)| {
            let vertices: Vec<NvnmVertex> = piece.vertices.iter().map(|v| NvnmVertex { x: v[0], y: v[1], z: v[2] }).collect();
            let mut border = vec![0u32; vertices.len()];
            let mut edge_links = Vec::new();
            let mut linked = BTreeSet::new();
            let mut triangles: Vec<NvnmTriangle> = Vec::with_capacity(piece.triangles.len());
            for (t, (v, attrs)) in piece.triangles.iter().enumerate() {
                let (mut out, mut flags) = ([-1i16; 3], attrs.flags);
                for slot in 0..3 {
                    match links[p][t][slot] {
                        Some(h) if h.piece as usize == p => {
                            out[slot] = h.triangle as i16;
                            report.internal_links += 1;
                        }
                        Some(h) if edge_links.len() < i16::MAX as usize => {
                            out[slot] = edge_links.len() as i16;
                            flags |= 1 << slot;
                            edge_links.push(edge_link_row(ids[h.piece as usize], h.triangle, h.slot));
                            linked.insert(ids[h.piece as usize]);
                            report.edge_links += 1;
                        }
                        _ => {
                            border[v[slot] as usize] = 1;
                            border[v[(slot + 1) % 3] as usize] = 1;
                            report.open_edges += 1;
                        }
                    }
                }
                triangles.push(NvnmTriangle { vertices: *v, links: out, cover_marker: triangle_tail(*attrs, flags), flags });
            }
            let mut door_refs = Vec::new();
            let mut doors = Vec::new();
            for &(t, source_door) in &piece.doors {
                match door_target(source_door) {
                    Some(door) => {
                        let tri = &mut triangles[t as usize];
                        tri.flags |= TRI_DOOR;
                        tri.cover_marker[5..7].copy_from_slice(&tri.flags.to_le_bytes());
                        door_refs.push(NvnmDoorRef { triangle_index: t as i16, padding: DOOR_PORTAL_CRC.to_le_bytes(), door_ref_form_id: door });
                        doors.push(door);
                        report.doors_kept += 1;
                    }
                    None => report.doors_dropped += 1,
                }
            }
            let mut cover_map = Vec::new();
            for (t, tri) in triangles.iter_mut().enumerate().take(0x4000) {
                let mut bits = 0u16;
                for slot in 0..3 {
                    if links[p][t][slot].is_some() {
                        continue;
                    }
                    let (a, b) = (piece.vertices[tri.vertices[slot] as usize], piece.vertices[tri.vertices[(slot + 1) % 3] as usize]);
                    if let Some(c) = piece.cover.iter().position(|row| cover_on_edge(row, a, b, piece.metre)) {
                        // The engine walks a mapped row's span forward from its first end, which must be a vertex,
                        // so the map names the span's first row.
                        let c = piece.cover[..=c].iter().rposition(|row| !row.continuous[0]).unwrap_or(c);
                        bits |= 1 << slot;
                        cover_map.push(NvnmCoverTriangleMapping { cover: ((t << 2) | slot) as u16, triangle: c as i16 });
                    }
                }
                tri.cover_marker[7..9].copy_from_slice(&bits.to_le_bytes());
            }
            report.cover_rows_emitted += piece.cover.len() as u32;
            report.cover_map_rows += cover_map.len() as u32;
            let mut jumps = Vec::new();
            for jump in &piece.jumps {
                match piece_index.get(&jump.target) {
                    Some(&target) => {
                        jumps.push((jump.from, jump.to, ids[target]));
                        report.traversals_kept += 1;
                    }
                    None => report.traversals_dropped += 1,
                }
            }
            report.triangles_emitted += triangles.len() as u32;
            let grid = build_grid(&vertices, &triangles);
            let payload = NvnmPayload {
                version: STARFIELD_NVNM_VERSION,
                flags: FO4_PATHING_CELL_CRC_HASH,
                parent: parents[p],
                vertices,
                triangles,
                edge_links,
                door_refs,
                cover_array: Vec::new(),
                cover_triangle_mappings: cover_map,
                waypoints: piece.waypoints.clone(),
                grid,
            };
            let cover_edges = piece.cover.iter().map(starfield_cover_row).collect();
            BuiltMesh { nvnm: StarfieldNvnm { payload, vertex_flags: border, cover_edges, trailer: STARFIELD_NVNM_TRAILER }, linked: linked.into_iter().collect(), doors, jumps }
        })
        .collect()
}

/// Starfield `NVMI` (`struct:I,I,f,f,f,f,B,I,I,h,h,B` plus arrays): FO4's row with a traversal array after the door links
/// and a `u8` + `u32` array after the pathing cell. `starfield` false writes FO4's row without both arrays.
/// `jump` is `TraversalJumpDefault`'s FormID (no traversals without it); `cell` is the mesh's CELL.
fn encode_nvmi(form_id: u32, cell: u32, jump: Option<u32>, mesh: &BuiltMesh, starfield: bool) -> Vec<u8> {
    let p = &mesh.nvnm.payload;
    let vertices: Vec<(f32, f32, f32)> = p.vertices.iter().map(|v| (v.x, v.y, v.z)).collect();
    let n = vertices.len().max(1) as f32;
    let centre = vertices.iter().fold((0.0, 0.0, 0.0), |a, v| (a.0 + v.0 / n, a.1 + v.1 / n, a.2 + v.2 / n));
    let island = navmesh_island_data(vertices, p.triangles.iter().map(|t| t.vertices).collect());
    let mut out = Vec::new();
    let u32s = |out: &mut Vec<u8>, values: &[u32]| values.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
    u32s(&mut out, &[form_id, if island.is_some() { NAVI_NVMI_FLAG_IS_ISLAND } else { 0 }]);
    for v in [centre.0, centre.1, centre.2, 0.0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    u32s(&mut out, &[mesh.linked.len() as u32]);
    u32s(&mut out, &mesh.linked);
    let doors: BTreeSet<u32> = mesh.doors.iter().copied().collect();
    u32s(&mut out, &[0, doors.len() as u32]);
    for door in doors {
        u32s(&mut out, &[DOOR_PORTAL_CRC, door]);
    }
    let jumps: &[(Point, Point, u32)] = if jump.is_some() { &mesh.jumps } else { &[] };
    if starfield {
        u32s(&mut out, &[jumps.len() as u32]);
    }
    for (from, to, target) in jumps.iter().filter(|_| starfield) {
        u32s(&mut out, &[SF_TRAVERSAL_TYPE, cell, jump.unwrap_or(0)]);
        for v in from.iter().chain(to).chain(&jump_arc(*from, *to)) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        u32s(&mut out, &[SF_TRAVERSAL_FLAGS_JUMP, form_id, *target]);
    }
    match &island {
        Some(island) => {
            out.push(1);
            encode_navmesh_island_data(&mut out, island);
        }
        None => out.push(0),
    }
    u32s(&mut out, &[FO4_PATHING_CELL_CRC_HASH]);
    match p.parent {
        NvnmParent::Exterior { world, grid_x, grid_y } => {
            u32s(&mut out, &[world]);
            out.extend_from_slice(&grid_y.to_le_bytes());
            out.extend_from_slice(&grid_x.to_le_bytes());
        }
        NvnmParent::Interior { cell } => u32s(&mut out, &[0, cell]),
    }
    if starfield {
        out.push(0);
        u32s(&mut out, &[0]);
    }
    out
}

const TOP_GROUP: i32 = 0;
const WORLD_CHILDREN_GROUP: i32 = 1;
const EXTERIOR_BLOCK_GROUP: i32 = 4;
const EXTERIOR_SUB_BLOCK_GROUP: i32 = 5;
const CELL_CHILDREN_GROUP: i32 = 6;
const CELL_PERSISTENT_GROUP: i32 = 8;
const CELL_TEMPORARY_GROUP: i32 = 9;

fn subrecord<'a>(record: &'a ParsedRecord, sig: &str) -> Option<&'a [u8]> {
    record.subrecords.iter().find(|s| s.signature.as_str() == sig).map(|s| s.data.as_ref())
}

fn new_subrecord(sig: &str, data: Vec<u8>) -> ParsedSubrecord {
    ParsedSubrecord { signature: sig.into(), data: Bytes::from(data), semantic_type: None }
}

fn new_record(sig: &str, form_id: u32, form_version: Option<u16>, subrecords: Vec<ParsedSubrecord>) -> ParsedRecord {
    ParsedRecord { signature: sig.into(), form_id, flags: 0, version_control: 0, form_version, version2: Some(1), subrecords, raw_payload: None, parse_error: None }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
enum SourceGroup {
    World(u32),
    Interior(u32),
}

/// Source placed refs' `XNDP` (door -> navmesh triangle): (ref, navmesh, triangle).
fn collect_source_door_links(items: &[ParsedItem], out: &mut Vec<(u32, u32, u16)>) {
    for item in items {
        match item {
            ParsedItem::Group(group) => collect_source_door_links(&group.children, out),
            ParsedItem::Record(record) if record.signature.as_str() == "REFR" => {
                let subrecords = effective_subrecords_for_record(record);
                if let Some(x) = subrecords.iter().find(|s| s.signature.as_str() == "XNDP").map(|s| &s.data).filter(|d| d.len() >= 6) {
                    out.push((record.form_id, u32::from_le_bytes(x[0..4].try_into().unwrap()), u16::from_le_bytes([x[4], x[5]])));
                }
            }
            ParsedItem::Record(_) => {}
        }
    }
}

/// Subrecords Starfield's REFR orders after `XNDP`.
const AFTER_XNDP: [&str; 8] = ["XATP", "XSCL", "ONAM", "XLTW", "DATA", "MNAM", "STRV", "XGLB"];

/// Sets each target door ref's `XNDP` to its (NAVM, triangle), before the first subrecord in `after`.
fn write_door_links(items: &mut [ParsedItem], links: &HashMap<u32, (u32, u16)>, after: &[&str], changed: &mut Vec<u32>) {
    for item in items {
        match item {
            ParsedItem::Group(group) => write_door_links(&mut group.children, links, after, changed),
            ParsedItem::Record(record) => {
                let Some(&(navmesh, triangle)) = (record.signature.as_str() == "REFR").then(|| links.get(&record.form_id)).flatten() else { continue };
                if record.subrecords.is_empty() {
                    record.subrecords = effective_subrecords_for_record(record).into_owned();
                }
                record.raw_payload = None;
                let mut data = navmesh.to_le_bytes().to_vec();
                data.extend_from_slice(&triangle.to_le_bytes());
                data.extend_from_slice(&[0, 0]);
                let subs = &mut record.subrecords;
                match subs.iter().position(|s| s.signature.as_str() == "XNDP") {
                    Some(at) => subs[at].data = Bytes::from(data),
                    None => {
                        let at = subs.iter().position(|s| after.contains(&s.signature.as_str())).unwrap_or(subs.len());
                        subs.insert(at, new_subrecord("XNDP", data));
                    }
                }
                changed.push(record.form_id);
            }
        }
    }
}

/// `parse` reads one source NVNM into the FO4-shaped payload (cover rows in FO4's 8-byte layout).
fn collect_source_navmeshes(items: &[ParsedItem], parse: fn(&[u8]) -> Option<NvnmPayload>, out: &mut BTreeMap<SourceGroup, Vec<(u32, NvnmPayload)>>, report: &mut StarfieldNavmeshReport) {
    for item in items {
        match item {
            ParsedItem::Group(group) => collect_source_navmeshes(&group.children, parse, out, report),
            ParsedItem::Record(record) if record.signature.as_str() == "NAVM" && record.flags & NAVMESH_GEN_CELL_FLAG == 0 => {
                report.source_navmeshes += 1;
                // Compressed records are held lazily: decode before reading NVNM.
                let subrecords = effective_subrecords_for_record(record);
                let Some(nvnm) = subrecords.iter().find(|s| s.signature.as_str() == "NVNM").and_then(|s| parse(&s.data)) else {
                    report.source_navmeshes_unparsed += 1;
                    continue;
                };
                let key = match nvnm.parent {
                    NvnmParent::Exterior { world, .. } => SourceGroup::World(world),
                    NvnmParent::Interior { cell } => SourceGroup::Interior(cell),
                };
                out.entry(key).or_default().push((record.form_id, nvnm));
            }
            ParsedItem::Record(_) => {}
        }
    }
}

#[derive(Default)]
struct TargetIndex {
    /// target world -> Starfield grid -> CELL
    exterior: HashMap<u32, HashMap<(i32, i32), u32>>,
    interior: HashSet<u32>,
    placed: HashSet<u32>,
    form_version: Option<u16>,
    has_navmeshes: bool,
    world_editor_ids: HashMap<u32, String>,
    own_index: u32,
}

fn index_target(items: &[ParsedItem], world: Option<u32>, out: &mut TargetIndex) {
    for item in items {
        match item {
            ParsedItem::Group(g) => {
                let world = if g.group_type == WORLD_CHILDREN_GROUP { Some(u32::from_le_bytes(g.label)) } else { world };
                index_target(&g.children, world, out);
            }
            ParsedItem::Record(r) => match r.signature.as_str() {
                "CELL" => {
                    out.form_version = out.form_version.or(r.form_version);
                    match (world, subrecord(r, "XCLC")) {
                        (Some(world), Some(xclc)) if xclc.len() >= 8 => {
                            let grid = (i32::from_le_bytes(xclc[0..4].try_into().unwrap()), i32::from_le_bytes(xclc[4..8].try_into().unwrap()));
                            out.exterior.entry(world).or_default().insert(grid, r.form_id);
                        }
                        (None, _) => {
                            out.interior.insert(r.form_id);
                        }
                        _ => {}
                    }
                }
                "REFR" | "ACHR" => {
                    out.placed.insert(r.form_id);
                }
                "NAVM" => out.has_navmeshes = true,
                "WRLD" => {
                    let edid = subrecord(r, "EDID").unwrap_or_default();
                    let edid = edid.split(|b| *b == 0).next().unwrap_or_default();
                    out.world_editor_ids.insert(r.form_id, String::from_utf8_lossy(edid).into_owned());
                }
                _ => {}
            },
        }
    }
}

fn ensure_group<'a>(children: &'a mut Vec<ParsedItem>, group_type: i32, label: [u8; 4], tail: &Bytes) -> &'a mut ParsedGroup {
    let at = children.iter().position(|i| matches!(i, ParsedItem::Group(g) if g.group_type == group_type && g.label == label)).unwrap_or_else(|| {
        children.push(ParsedItem::Group(group(group_type, label, tail, Vec::new())));
        children.len() - 1
    });
    let ParsedItem::Group(g) = &mut children[at] else { unreachable!("position matched a group") };
    g
}

fn insert_cells(slot: &mut NativePluginSlot, cells: &HashMap<u32, Vec<ParsedRecord>>, tail: &Bytes) {
    let Some(ParsedItem::Group(wrld_top)) = slot.parsed.root_items.iter_mut().find(|i| matches!(i, ParsedItem::Group(g) if g.group_type == TOP_GROUP && g.label == *b"WRLD")) else {
        return;
    };
    for item in &mut wrld_top.children {
        let ParsedItem::Group(world) = item else { continue };
        if world.group_type != WORLD_CHILDREN_GROUP {
            continue;
        }
        for cell in cells.get(&u32::from_le_bytes(world.label)).into_iter().flatten() {
            let xclc = subrecord(cell, "XCLC").unwrap();
            let (x, y) = (i32::from_le_bytes(xclc[0..4].try_into().unwrap()), i32::from_le_bytes(xclc[4..8].try_into().unwrap()));
            let label = |d: i32| encode_exterior_grid_label(x.div_euclid(d) as i16, y.div_euclid(d) as i16);
            let block = ensure_group(&mut world.children, EXTERIOR_BLOCK_GROUP, label(32), tail);
            let sub_block = ensure_group(&mut block.children, EXTERIOR_SUB_BLOCK_GROUP, label(8), tail);
            sub_block.children.push(ParsedItem::Record(cell.clone()));
        }
    }
}

/// Puts each cell's NAVMs first in its temporary (type 9) children group; missing groups are created.
fn attach_navmeshes(items: &mut Vec<ParsedItem>, pending: &mut HashMap<u32, Vec<ParsedRecord>>, tail: &Bytes) {
    let mut i = 0;
    while i < items.len() {
        let cell = match &mut items[i] {
            ParsedItem::Group(g) => {
                attach_navmeshes(&mut g.children, pending, tail);
                None
            }
            ParsedItem::Record(r) if r.signature.as_str() == "CELL" => pending.remove(&r.form_id).map(|navms| (r.form_id, navms)),
            ParsedItem::Record(_) => None,
        };
        if let Some((cell, navms)) = cell {
            let label = cell.to_le_bytes();
            if !matches!(items.get(i + 1), Some(ParsedItem::Group(g)) if g.group_type == CELL_CHILDREN_GROUP && g.label == label) {
                items.insert(i + 1, ParsedItem::Group(group(CELL_CHILDREN_GROUP, label, tail, Vec::new())));
            }
            let ParsedItem::Group(children) = &mut items[i + 1] else { unreachable!() };
            let temporary = match children.children.iter().position(|c| matches!(c, ParsedItem::Group(g) if g.group_type == CELL_TEMPORARY_GROUP)) {
                Some(at) => at,
                None => {
                    let at = children.children.iter().position(|c| !matches!(c, ParsedItem::Group(g) if g.group_type == CELL_PERSISTENT_GROUP)).unwrap_or(children.children.len());
                    children.children.insert(at, ParsedItem::Group(group(CELL_TEMPORARY_GROUP, label, tail, Vec::new())));
                    at
                }
            };
            let ParsedItem::Group(temporary) = &mut children.children[temporary] else { unreachable!() };
            temporary.children.splice(0..0, navms.into_iter().map(ParsedItem::Record));
            i += 1;
        }
        i += 1;
    }
}

fn write_navi(slot: &mut NativePluginSlot, navi: ParsedRecord, tail: &Bytes) {
    let items = &mut slot.parsed.root_items;
    if let Some(ParsedItem::Group(existing)) = items.iter_mut().find(|i| matches!(i, ParsedItem::Group(g) if g.group_type == TOP_GROUP && g.label == *b"NAVI")) {
        existing.children = vec![ParsedItem::Record(navi)];
        return;
    }
    // Every game's group order puts NAVI directly before CELL / WRLD.
    let at = items
        .iter()
        .position(|i| matches!(i, ParsedItem::Group(g) if g.group_type == TOP_GROUP && (g.label == *b"CELL" || g.label == *b"WRLD")))
        .unwrap_or(items.len());
    items.insert(at, ParsedItem::Group(group(TOP_GROUP, *b"NAVI", tail, vec![ParsedItem::Record(navi)])));
}

pub struct StarfieldNavmeshPhase;

fn internal(message: impl Into<String>) -> PhaseError {
    PhaseError::Internal(message.into())
}

/// The clip/weld/relink geometry is shared; the direction picks the codec, lattice, target layout and cell shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Fo4ToStarfield,
    StarfieldToFo4,
}

impl Phase for StarfieldNavmeshPhase {
    fn name(&self) -> &'static str {
        "starfield_navmesh"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        if ctx.run.source != Game::Fo4 || ctx.run.target != Game::Starfield {
            return Ok(PhaseReport::default());
        }
        convert_navmeshes(ctx.run, ctx.cancel, Direction::Fo4ToStarfield)
    }
}

pub(crate) fn convert_navmeshes(run: &mut ConversionRun, cancel: &AtomicBool, direction: Direction) -> Result<PhaseReport, PhaseError> {
    let to_fo4 = direction == Direction::StarfieldToFo4;
    let label = if to_fo4 { "starfield_fo4_navmesh" } else { "starfield_navmesh" };
    if run.mapper_state.is_none() {
        return Err(internal(format!("{label}: mapper_state not initialized; must run after translate")));
    }
    let source_handle = run.source_handle().ok_or_else(|| internal(format!("{label} requires a source plugin")))?;
    let target_handle = run.target_handle_id;
    let mut report = StarfieldNavmeshReport::default();
    let parse: fn(&[u8]) -> Option<NvnmPayload> = if to_fo4 { to_fo4::parse_source } else { |data| parse_nvnm(data).ok() };
    let frame = if to_fo4 { to_fo4::TO_FO4 } else { TO_STARFIELD };

    let (sources, source_door_links, target, tail, source_plugin) = {
        let store = plugin_handle_store_ref().lock().map_err(|_| internal("plugin handle store poisoned"))?;
        let source = store.get(&source_handle).ok_or_else(|| internal(format!("unknown source plugin handle: {source_handle}")))?;
        let mut sources = BTreeMap::new();
        collect_source_navmeshes(&source.parsed.root_items, parse, &mut sources, &mut report);
        let mut source_door_links = Vec::new();
        collect_source_door_links(&source.parsed.root_items, &mut source_door_links);
        let slot = store.get(&target_handle).ok_or_else(|| internal(format!("unknown target plugin handle: {target_handle}")))?;
        let mut target = TargetIndex { own_index: (slot.parsed.header.masters.len() & 0xFF) as u32, ..TargetIndex::default() };
        index_target(&slot.parsed.root_items, None, &mut target);
        (sources, source_door_links, target, Bytes::from(vec![0u8; slot.parsed.header_size.saturating_sub(16)]), source.parsed.plugin_name.to_string())
    };
    // A target that already holds navmeshes was converted; a rerun would duplicate them.
    if sources.is_empty() || target.has_navmeshes {
        return Ok(PhaseReport::default());
    }
    let raw_map = raw_form_id_map(run)?;
    let target_ctx = crate::fo76_navmesh::snapshot_formid_context(target_handle).map_err(|e| internal(e.to_string()))?;
    let door_target = |source: u32| raw_map.get(&source).copied().filter(|t| target.placed.contains(t));
    // starfield:fo4 takes window ids (the mapper does not know the cells `starfield_worldspace` made).
    let mut window_ids = if to_fo4 {
        Some(WindowIds::new(target_handle, run.mapper_state.as_ref(), &run.config.output_plugin_name).map_err(internal)?)
    } else {
        None
    };

    let mut navm_by_cell: HashMap<u32, Vec<ParsedRecord>> = HashMap::new();
    let mut new_cells: HashMap<u32, Vec<ParsedRecord>> = HashMap::new();
    let mut navi_rows: Vec<Vec<u8>> = Vec::new();
    let state = run.mapper_state.as_mut().expect("checked above");
    // The window path resolves keys on a copy of the run's ids and absorbs them back at the end.
    let mut window_converter_ids = state.converter_ids.clone();
    let mut mapper = FormKeyMapper::from_state(state, &run.interner);
    let mut allocate = |key: ConverterKey| -> Result<u32, PhaseError> {
        match window_ids.as_mut() {
            Some(ids) => Ok(target.own_index << 24 | ids.take_keyed(&mut window_converter_ids, &key).map_err(internal)?),
            None => {
                // One synthetic source per key: the mapper keeps the first id a source key took.
                let source = FormKey { plugin: run.interner.intern(&format!("__sf_navmesh__{key}")), local: 1 };
                let id = mapper.allocate_keyed(source, &key).map_err(internal)?;
                Ok(crate::fo76_navmesh::target_form_id(id, &target_ctx, &run.interner))
            }
        }
    };
    let source_identity = |raw: u32| form(&source_plugin, raw).to_string();

    let master_key = |plugin: &str, local| FormKey { plugin: run.interner.intern(plugin), local };
    // Starfield jump traversals have no FO4 form.
    let jump = (!to_fo4 && target_ctx.has_master("Starfield.esm"))
        .then(|| crate::fo76_navmesh::target_form_id(master_key("Starfield.esm", SF_TRAVERSAL_JUMP_OBJECT_ID), &target_ctx, &run.interner));
    let mut created: HashMap<(u32, (i32, i32)), u32> = HashMap::new();
    // (source NAVM, source triangle) -> (target NAVM, piece triangle), and each kept door portal's place.
    let mut triangle_home: FxHashMap<(u32, u16), (u32, u16)> = FxHashMap::default();
    let mut portal_of: HashMap<u32, (u32, u16)> = HashMap::new();
    for (key, meshes) in &sources {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(PhaseError::Cancelled);
        }
        let target_parent = match key {
            SourceGroup::World(w) => raw_map.get(w).filter(|t| target.exterior.contains_key(*t)),
            SourceGroup::Interior(c) => raw_map.get(c).filter(|t| target.interior.contains(*t)),
        };
        let Some(&target_parent) = target_parent else {
            report.source_navmeshes_unparented += meshes.len() as u32;
            continue;
        };
        let refs: Vec<(u32, &NvnmPayload)> = meshes.iter().map(|(id, nvnm)| (*id, nvnm)).collect();
        let pieces = split_meshes(&refs, matches!(key, SourceGroup::World(_)), frame, &mut report);
        let mut ids = Vec::with_capacity(pieces.len());
        let mut parents = Vec::with_capacity(pieces.len());
        let mut cells = Vec::with_capacity(pieces.len());
        for piece in &pieces {
            let grid = piece.cell.map_or_else(|| "interior".to_owned(), |(x, y)| format!("{x}|{y}"));
            ids.push(allocate(ConverterKey::new("NAVM.sf", format!("{}|{grid}", source_identity(piece.source))))?);
            let (parent, cell) = match piece.cell {
                None => (NvnmParent::Interior { cell: target_parent }, target_parent),
                Some((x, y)) => {
                    let existing = target.exterior.get(&target_parent).and_then(|g| g.get(&(x, y))).copied();
                    let cell = match existing.or_else(|| created.get(&(target_parent, (x, y))).copied()) {
                        Some(cell) => cell,
                        None => {
                        let parent_name = target.world_editor_ids.get(&target_parent).map_or_else(|| format!("{:06x}", target_parent & 0x00FF_FFFF), |name| name.to_ascii_lowercase());
                        let id = allocate(ConverterKey::new("CELL.sf_navmesh", format!("{parent_name}|{x}|{y}")))?;
                        let subrecords = match to_fo4 {
                            true => to_fo4::cell_shell(target.world_editor_ids.get(&target_parent).map_or("", String::as_str), x, y),
                            false => vec![
                                new_subrecord("DATA", SF_EXTERIOR_CELL_DATA_FLAGS.to_le_bytes().to_vec()),
                                new_subrecord("XCLC", exterior_grid_payload(x, y)),
                            ],
                        };
                        new_cells.entry(target_parent).or_default().push(new_record("CELL", id, target.form_version, subrecords));
                        report.cells_created += 1;
                        created.insert((target_parent, (x, y)), id);
                        id
                        }
                    };
                    (NvnmParent::Exterior { world: target_parent, grid_x: x as i16, grid_y: y as i16 }, cell)
                }
            };
            parents.push(parent);
            cells.push(cell);
        }
        for (i, piece) in pieces.iter().enumerate() {
            triangle_home.extend(piece.homes.iter().map(|&(source, t)| ((piece.source, source), (ids[i], t))));
        }
        for (i, mesh) in assemble(&pieces, &ids, &parents, &door_target, to_fo4, &mut report).into_iter().enumerate() {
            for door in &mesh.nvnm.payload.door_refs {
                portal_of.entry(door.door_ref_form_id).or_insert((ids[i], door.triangle_index as u16));
            }
            if jump.is_none() {
                report.traversals_dropped += mesh.jumps.len() as u32;
            }
            navi_rows.push(encode_nvmi(ids[i], cells[i], jump, &mesh, !to_fo4));
            let subrecords = match to_fo4 {
                true => vec![new_subrecord("NVNM", write_nvnm(&to_fo4::fo4_payload(&mesh, &pieces[i])))],
                false => vec![new_subrecord("NVNM", write_starfield_nvnm(&mesh.nvnm)), new_subrecord("MNAM", Vec::new())],
            };
            navm_by_cell.entry(cells[i]).or_default().push(new_record("NAVM", ids[i], target.form_version, subrecords));
            report.navmeshes_emitted += 1;
        }
    }
    report.navi_infos = navi_rows.len() as u32;
    let master = if to_fo4 { "Fallout4.esm" } else { "Starfield.esm" };
    let navi_id = match target_ctx.has_master(master) {
        true => crate::fo76_navmesh::target_form_id(master_key(master, STARFIELD_NAVI_OBJECT_ID), &target_ctx, &run.interner),
        false => allocate(ConverterKey::new("NAVI.singleton", "navi"))?,
    };
    drop(mapper);
    if let Some(ids) = window_ids {
        ids.claim_in(run.mapper_state.as_mut(), &run.interner);
        if let Some(state) = run.mapper_state.as_mut() {
            state.converter_ids.absorb(window_converter_ids.resolved().to_vec()).map_err(internal)?;
        }
    }

    // The portal's place wins so XNDP, the NAVM door portal and the NVMI door row agree; a door with no
    // kept portal follows its source XNDP triangle to the piece holding that triangle's first fragment.
    let mut door_links = portal_of;
    for &(source_ref, navmesh, triangle) in &source_door_links {
        match (door_target(source_ref), triangle_home.get(&(navmesh, triangle))) {
            (Some(door), _) if door_links.contains_key(&door) => {}
            (Some(door), Some(&home)) => {
                door_links.insert(door, home);
            }
            _ => report.door_links_dropped += 1,
        }
    }

    if report.navmeshes_emitted > 0 {
        let mut store = plugin_handle_store_ref().lock().map_err(|_| internal("plugin handle store poisoned"))?;
        let slot = store.get_mut(&target_handle).ok_or_else(|| internal(format!("unknown target plugin handle: {target_handle}")))?;
        insert_cells(slot, &new_cells, &tail);
        attach_navmeshes(&mut slot.parsed.root_items, &mut navm_by_cell, &tail);
        let version = if to_fo4 { 15u32 } else { STARFIELD_NVNM_VERSION };
        let mut subrecords = vec![new_subrecord("NVER", version.to_le_bytes().to_vec())];
        subrecords.extend(navi_rows.into_iter().map(|row| new_subrecord("NVMI", row)));
        subrecords.push(new_subrecord("NVPP", vec![0; 8]));
        write_navi(slot, new_record("NAVI", navi_id, target.form_version, subrecords), &tail);
        let mut changed = Vec::new();
        let after: &[&str] = if to_fo4 { &to_fo4::FO4_AFTER_XNDP } else { &AFTER_XNDP };
        write_door_links(&mut slot.parsed.root_items, &door_links, after, &mut changed);
        report.door_links_set = changed.len() as u32;
        slot.clear_record_count_cache();
        slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
        slot.apply_write_effect(&WriteEffect::RecordContents { form_ids: changed.into_iter().collect() });
    }

    let message = format!("{label}: {report:?}");
    run.warnings.push(run.interner.intern(&message));
    let _ = run.event_tx.try_send(PhaseEvent::Log { phase: label, level: LogLevel::Info, message });
    Ok(PhaseReport {
        records_added: report.navmeshes_emitted + report.cells_created + u32::from(report.navmeshes_emitted > 0),
        records_dropped: report.source_navmeshes_unparsed + report.source_navmeshes_unparented,
        ..PhaseReport::default()
    })
}

mod to_fo4;
pub(crate) use to_fo4::convert_to_fo4;

#[cfg(test)]
mod tests;
