use super::*;

use conv_rules_starfield::translate::navmesh::cover::SF_COVER_HEIGHT_MAX;
use esp_authoring_core::nvnm::{NvnmCoverEntry, parse_starfield_nvnm};

/// One FO4 triangle row: vertices, links, height (units), traversal byte, flags.
fn fo4_triangle(vertices: [u16; 3], height: f32, traversal: u8, flags: u16) -> NvnmTriangle {
    let mut cover_marker = [0u8; 9];
    cover_marker[0..4].copy_from_slice(&height.to_le_bytes());
    cover_marker[4] = traversal;
    cover_marker[5..7].copy_from_slice(&flags.to_le_bytes());
    cover_marker[7..9].copy_from_slice(&3u16.to_le_bytes()); // cover bits: must not survive
    NvnmTriangle { vertices, links: [-1; 3], cover_marker, flags }
}

fn fo4_mesh(parent: NvnmParent, vertices: &[(f32, f32, f32)], triangles: Vec<NvnmTriangle>) -> NvnmPayload {
    NvnmPayload {
        version: 15,
        flags: FO4_PATHING_CELL_CRC_HASH,
        parent,
        vertices: vertices.iter().map(|&(x, y, z)| NvnmVertex { x, y, z }).collect(),
        triangles,
        edge_links: vec![],
        door_refs: vec![],
        cover_array: vec![],
        cover_triangle_mappings: vec![],
        waypoints: vec![],
        grid: NvnmGrid::default(),
    }
}

fn edge_target(row: &NvnmEdgeLink) -> (u32, usize, usize) {
    (u32::from_le_bytes(row.row[4..8].try_into().unwrap()), i16::from_le_bytes(row.row[8..10].try_into().unwrap()) as usize, row.row[10] as usize)
}

/// Structural validity of a converted set: byte roundtrip, indices in range, reciprocal links, grid coverage, door flags.
pub(super) fn check_meshes(meshes: &[(u32, &StarfieldNvnm)]) -> Result<(), String> {
    check_meshes_in(meshes, SF_CELL_METERS)
}

/// [`check_meshes`] on a lattice of `cell` target units.
pub(super) fn check_meshes_in(meshes: &[(u32, &StarfieldNvnm)], cell: f32) -> Result<(), String> {
    let by_id: HashMap<u32, &StarfieldNvnm> = meshes.iter().map(|(id, m)| (*id, *m)).collect();
    for &(id, mesh) in meshes {
        let p = &mesh.payload;
        let bytes = write_starfield_nvnm(mesh);
        if parse_starfield_nvnm(&bytes).map_err(|e| e.to_string())? != *mesh {
            return Err(format!("{id:08X}: roundtrip mismatch"));
        }
        if mesh.vertex_flags.len() != p.vertices.len() {
            return Err(format!("{id:08X}: vertex flag count"));
        }
        for (t, tri) in p.triangles.iter().enumerate() {
            if tri.vertices.iter().any(|&v| v as usize >= p.vertices.len()) {
                return Err(format!("{id:08X}/{t}: vertex index out of range"));
            }
            let bits = u16::from_le_bytes([tri.cover_marker[7], tri.cover_marker[8]]);
            let mapped = p.cover_triangle_mappings.iter().filter(|m| m.cover as usize >> 2 == t).fold(0u16, |b, m| b | 1 << (m.cover & 3));
            if bits != mapped {
                return Err(format!("{id:08X}/{t}: cover edge bits {bits:#x} vs cover map {mapped:#x}"));
            }
            for slot in 0..3 {
                let link = tri.links[slot];
                if tri.flags & (1 << slot) != 0 {
                    let row = p.edge_links.get(link as usize).ok_or(format!("{id:08X}/{t}: edge link {link} out of range"))?;
                    let (other, ot, os) = edge_target(row);
                    let other_mesh = by_id.get(&other).ok_or(format!("{id:08X}/{t}: links unknown navmesh {other:08X}"))?;
                    let back = other_mesh.payload.triangles.get(ot).ok_or(format!("{id:08X}/{t}: linked triangle out of range"))?;
                    let back_row = (back.flags & (1 << os) != 0).then(|| &other_mesh.payload.edge_links[back.links[os] as usize]);
                    if back_row.map(edge_target) != Some((id, t, slot)) {
                        return Err(format!("{id:08X}/{t}/{slot}: edge link not reciprocal"));
                    }
                } else if link >= 0 {
                    let back = p.triangles.get(link as usize).ok_or(format!("{id:08X}/{t}: link {link} out of range"))?;
                    if !(0..3).any(|s| back.flags & (1 << s) == 0 && back.links[s] as usize == t) {
                        return Err(format!("{id:08X}/{t}: internal link not reciprocal"));
                    }
                }
            }
        }
        let mut covered = vec![false; p.triangles.len()];
        for cell in &p.grid.cells {
            cell.triangle_indices.iter().for_each(|&t| covered[t as usize] = true);
        }
        if p.grid.cells.len() != (p.grid.divisor * p.grid.divisor) as usize || covered.contains(&false) {
            return Err(format!("{id:08X}: grid does not cover every triangle"));
        }
        if let NvnmParent::Exterior { grid_x, grid_y, .. } = p.parent {
            let (x0, y0) = (grid_x as f32 * cell, grid_y as f32 * cell);
            if let Some(v) = p.vertices.iter().find(|v| v.x < x0 - 1e-3 || v.x > x0 + cell + 1e-3 || v.y < y0 - 1e-3 || v.y > y0 + cell + 1e-3) {
                return Err(format!("{id:08X}: vertex {v:?} outside cell ({grid_x},{grid_y})"));
            }
        }
        for door in &p.door_refs {
            let tri = p.triangles.get(door.triangle_index as usize).ok_or(format!("{id:08X}: door triangle out of range"))?;
            if tri.flags & TRI_DOOR == 0 || door.padding != DOOR_PORTAL_CRC.to_le_bytes() {
                return Err(format!("{id:08X}: door portal triangle not flagged"));
            }
        }
        for m in &p.cover_triangle_mappings {
            if m.triangle as usize >= mesh.cover_edges.len() || m.cover & 3 == 3 {
                return Err(format!("{id:08X}: cover map row {m:?} out of range"));
            }
        }
        for (c, row) in mesh.cover_edges.iter().enumerate() {
            let data = u32::from_le_bytes(row[4..8].try_into().unwrap());
            for side in 0..2 {
                let end = u16::from_le_bytes([row[2 * side], row[2 * side + 1]]);
                if data & SF_COVER_CONTINUOUS[side] == 0 && end as usize >= p.vertices.len() {
                    return Err(format!("{id:08X}: cover row {c} end {side} vertex {end} out of range"));
                }
            }
        }
        if p.waypoints.iter().any(|w| w.triangle as usize >= p.triangles.len()) {
            return Err(format!("{id:08X}: waypoint triangle out of range"));
        }
    }
    Ok(())
}

fn exterior_parents(pieces: &[Piece], world: u32) -> Vec<NvnmParent> {
    pieces.iter().map(|p| {
        let (x, y) = p.cell.unwrap();
        NvnmParent::Exterior { world, grid_x: x as i16, grid_y: y as i16 }
    }).collect()
}

fn convert(meshes: &[(u32, &NvnmPayload)], exterior: bool, report: &mut StarfieldNavmeshReport) -> (Vec<Piece>, Vec<u32>, Vec<BuiltMesh>) {
    let pieces = split_meshes(meshes, exterior, TO_STARFIELD, report);
    let ids: Vec<u32> = (0..pieces.len() as u32).map(|i| 0x0100_0800 + i).collect();
    let parents = if exterior { exterior_parents(&pieces, 0x0100_0050) } else { vec![NvnmParent::Interior { cell: 0x0100_0080 }; pieces.len()] };
    let built = assemble(&pieces, &ids, &parents, &|door| Some(door | 0x0100_0000), false, report);
    (pieces, ids, built)
}

#[test]
fn clip_splits_a_triangle_across_the_100m_lattice_and_keeps_its_area() {
    let tri = [[90.0, 10.0, 1.0], [130.0, 10.0, 2.0], [90.0, 50.0, 3.0]];
    let parts = clip_to_cells(tri, TO_STARFIELD);
    assert_eq!(parts.iter().map(|(c, _)| *c).collect::<Vec<_>>(), [(0, 0), (1, 0)]);
    let fan_area = |poly: &[Point]| (1..poly.len() - 1).map(|k| area([poly[0], poly[k], poly[k + 1]])).sum::<f32>();
    let total: f32 = parts.iter().map(|(_, poly)| fan_area(poly)).sum();
    assert!((total - area(tri)).abs() < 1e-3, "{total} vs {}", area(tri));
    for ((x, _), poly) in &parts {
        assert!(poly.iter().all(|p| p[0] >= *x as f32 * 100.0 - 1e-4 && p[0] <= (*x + 1) as f32 * 100.0 + 1e-4));
    }
    let cut = parts[0].1.iter().find(|p| p[0] == 100.0 && p[1] == 10.0).unwrap();
    assert!((cut[2] - 1.25).abs() < 1e-5);
}

#[test]
fn exterior_meshes_are_cut_per_starfield_cell_and_relinked_from_geometry() {
    let u = 69.99125f32; // one metre in FO4 units
    let parent = NvnmParent::Exterior { world: 0x3C, grid_x: 0, grid_y: 0 };
    let quad = |x0: f32, x1: f32| [(x0 * u, 10.0 * u, 0.0), (x1 * u, 10.0 * u, 0.0), (x1 * u, 30.0 * u, 0.0), (x0 * u, 30.0 * u, 0.0)];
    let tris = || vec![fo4_triangle([0, 1, 2], 170.0, 0, 0x0800), fo4_triangle([0, 2, 3], 170.0, 0, 0x0800)];
    let mut a = fo4_mesh(parent, &quad(60.0, 95.0), tris());
    a.door_refs.push(NvnmDoorRef { triangle_index: 0, padding: DOOR_PORTAL_CRC.to_le_bytes(), door_ref_form_id: 0x77 });
    a.waypoints.push(NvnmWaypoint { x: 70.0 * u, y: 12.0 * u, z: 0.0, triangle: 0, flags: 0 });
    let b = fo4_mesh(parent, &quad(95.0, 140.0), tris());
    let mut report = StarfieldNavmeshReport::default();
    let (pieces, ids, built) = convert(&[(0xA, &a), (0xB, &b)], true, &mut report);

    assert_eq!(pieces.iter().map(|p| (p.source, p.cell.unwrap())).collect::<Vec<_>>(), [(0xA, (0, 0)), (0xB, (0, 0)), (0xB, (1, 0))]);
    let meshes: Vec<(u32, &StarfieldNvnm)> = ids.iter().copied().zip(built.iter().map(|b| &b.nvnm)).collect();
    check_meshes(&meshes).unwrap();
    assert_eq!(report.edge_links, 6);
    assert_eq!(built[0].linked, [ids[1]]);
    assert_eq!(built[1].linked, [ids[0], ids[2]]);
    assert_eq!(built[0].doors, [0x0100_0077]);
    assert_eq!(built[0].nvnm.payload.waypoints.len(), 1);
    assert!((built[0].nvnm.payload.waypoints[0].x - 70.0).abs() < 1e-3);
    assert!(built[0].nvnm.vertex_flags.iter().all(|&f| f == 1), "every vertex of A lies on an open edge");
    let inner: Vec<_> = built[1].nvnm.payload.vertices.iter().zip(&built[1].nvnm.vertex_flags).filter(|(_, f)| **f == 0).map(|(v, _)| (v.x, v.y)).collect();
    assert_eq!(inner.len(), 1);
    assert!((inner[0].0 - 100.0).abs() < 1e-4 && (inner[0].1 - (10.0 + 20.0 * 5.0 / 45.0)).abs() < 1e-3, "{inner:?}");
    let piece = &built[2].nvnm.payload;
    assert!(piece.vertices.iter().all(|v| v.x >= 100.0 && v.x <= 140.0 + 1e-3));
}

#[test]
fn interior_meshes_keep_one_navmesh_each_and_link_across_meshes() {
    let parent = NvnmParent::Interior { cell: 0x80 };
    let a = fo4_mesh(parent, &[(0.0, 0.0, 0.0), (699.9125, 0.0, 0.0), (0.0, 699.9125, 0.0)], vec![fo4_triangle([0, 1, 2], 170.0, 0, 0x0800)]);
    let b = fo4_mesh(parent, &[(699.9125, 0.0, 0.0), (699.9125, 699.9125, 0.0), (0.0, 699.9125, 0.0)], vec![fo4_triangle([0, 1, 2], 170.0, 0, 0x0800)]);
    let mut report = StarfieldNavmeshReport::default();
    let (pieces, ids, built) = convert(&[(0xA, &a), (0xB, &b)], false, &mut report);
    assert_eq!(pieces.len(), 2);
    let meshes: Vec<(u32, &StarfieldNvnm)> = ids.iter().copied().zip(built.iter().map(|b| &b.nvnm)).collect();
    check_meshes(&meshes).unwrap();
    assert_eq!((report.edge_links, report.internal_links, report.open_edges), (2, 0, 4));
    assert!((built[0].nvnm.payload.vertices[1].x - 10.0).abs() < 1e-3, "699.9125 units is 10 m");
}

#[test]
fn nvmi_row_has_the_starfield_layout() {
    let parent = NvnmParent::Interior { cell: 0x80 };
    let mut a = fo4_mesh(parent, &[(0.0, 0.0, 0.0), (700.0, 0.0, 0.0), (0.0, 700.0, 0.0)], vec![fo4_triangle([0, 1, 2], 170.0, 0, 0x0800)]);
    a.door_refs.push(NvnmDoorRef { triangle_index: 0, padding: DOOR_PORTAL_CRC.to_le_bytes(), door_ref_form_id: 0x77 });
    let mut report = StarfieldNavmeshReport::default();
    let (_, ids, built) = convert(&[(0xA, &a)], false, &mut report);
    let row = encode_nvmi(ids[0], 0x0100_0080, Some(0xAFF2), &built[0], true);
    let u32_at = |at: usize| u32::from_le_bytes(row[at..at + 4].try_into().unwrap());
    assert_eq!((u32_at(0), u32_at(4)), (ids[0], NAVI_NVMI_FLAG_IS_ISLAND));
    // edge links 0, preferred 0, one door link (crc, door), traversals 0, island flag 1
    assert_eq!((u32_at(24), u32_at(28), u32_at(32), u32_at(36), u32_at(40), u32_at(44)), (0, 0, 1, DOOR_PORTAL_CRC, 0x0100_0077, 0));
    assert_eq!(row[48], 1);
    // island: 6 bounds + 1 triangle + 3 vertices, then crc, world 0, cell, u8 0, u32 0
    let after_island = 49 + 24 + 4 + 6 + 4 + 36;
    assert_eq!(row.len(), after_island + 12 + 1 + 4);
    assert_eq!((u32_at(after_island), u32_at(after_island + 4), u32_at(after_island + 8)), (FO4_PATHING_CELL_CRC_HASH, 0, 0x0100_0080));
}

#[test]
#[ignore = "needs Fallout4.esm; converts the whole master (slow in debug)"]
fn every_fallout4_navmesh_converts_cleanly() {
    let data = std::env::var("FO4_DATA_DIR").unwrap_or_else(|_| "C:/Games/Fallout 4/Data".into());
    let plugin = conv_core::plugin::Plugin::open(&std::path::Path::new(&data).join("Fallout4.esm")).expect("Fallout4.esm");
    let mut groups: BTreeMap<SourceGroup, Vec<(u32, NvnmPayload)>> = BTreeMap::new();
    for &id in plugin.form_ids(b"NAVM") {
        let rec = plugin.read(id).unwrap();
        if rec.flags & NAVMESH_GEN_CELL_FLAG != 0 {
            continue;
        }
        let nvnm = parse_nvnm(rec.first(b"NVNM").unwrap()).unwrap();
        let key = match nvnm.parent {
            NvnmParent::Exterior { world, .. } => SourceGroup::World(world),
            NvnmParent::Interior { cell } => SourceGroup::Interior(cell),
        };
        groups.entry(key).or_default().push((id, nvnm));
    }
    let mut total = StarfieldNavmeshReport::default();
    let mut navmeshes = 0;
    for (key, meshes) in &groups {
        let refs: Vec<(u32, &NvnmPayload)> = meshes.iter().map(|(id, n)| (*id, n)).collect();
        let mut report = StarfieldNavmeshReport::default();
        let (_, ids, built) = convert(&refs, matches!(key, SourceGroup::World(_)), &mut report);
        let out: Vec<(u32, &StarfieldNvnm)> = ids.iter().copied().zip(built.iter().map(|b| &b.nvnm)).collect();
        check_meshes(&out).unwrap_or_else(|e| panic!("{key:?}: {e}"));
        navmeshes += built.len();
        if let SourceGroup::World(w) = key {
            println!("world {w:08X}: {} source NAVM -> {} NAVM, {report:?}", meshes.len(), built.len());
        }
        let t = &mut total;
        t.source_triangles += report.source_triangles;
        t.triangles_emitted += report.triangles_emitted;
        t.source_triangles_dropped += report.source_triangles_dropped;
        t.internal_links += report.internal_links;
        t.edge_links += report.edge_links;
        t.open_edges += report.open_edges;
        t.ambiguous_edges += report.ambiguous_edges;
        t.doors_kept += report.doors_kept;
        t.doors_dropped += report.doors_dropped;
        t.waypoints_kept += report.waypoints_kept;
        t.waypoints_dropped += report.waypoints_dropped;
        t.cover_rows_source += report.cover_rows_source;
        t.cover_rows_emitted += report.cover_rows_emitted;
        t.cover_rows_dropped += report.cover_rows_dropped;
        t.cover_map_rows += report.cover_map_rows;
        t.traversals_kept += report.traversals_kept;
        t.traversals_dropped += report.traversals_dropped;
    }
    let sources: usize = groups.values().map(Vec::len).sum();
    println!("all: {sources} source NAVM in {} groups -> {navmeshes} NAVM; {total:?}", groups.len());
}


fn cover_entry(v0: u16, v1: u16, data: u32) -> NvnmCoverEntry {
    let d = data.to_le_bytes();
    NvnmCoverEntry { vertex_1: v0, vertex_2: v1, data_byte_1: d[0], data_byte_2: d[1], data_byte_3: d[2], data_byte_4: d[3] }
}

#[test]
fn cover_span_is_cut_at_the_cell_line_and_refractioned() {
    let u = 69.99125f32;
    let parent = NvnmParent::Exterior { world: 0x3C, grid_x: 0, grid_y: 0 };
    let verts = [(60.0 * u, 10.0 * u, 0.0), (140.0 * u, 10.0 * u, 0.0), (140.0 * u, 30.0 * u, 0.0), (60.0 * u, 30.0 * u, 0.0)];
    let mut a = fo4_mesh(parent, &verts, vec![fo4_triangle([0, 1, 2], 170.0, 0, 0x0800), fo4_triangle([0, 2, 3], 170.0, 0, 0x0800)]);
    let quarter = (0.25f32 * 65535.0).round() as u16;
    // Row 0: vertex 0 -> 0.25 (continuous right), 64-unit high; row 1: 0.25 -> vertex 1, max high, LOS L 2.
    a.cover_array = vec![cover_entry(0, quarter, FO4_COVER_START | 0x2 | 64), cover_entry(quarter, 1, 0x1 | 0xF8 | (2 << 14) | (1 << 21))];
    let mut report = StarfieldNavmeshReport::default();
    let (pieces, ids, built) = convert(&[(0xA, &a)], true, &mut report);
    assert_eq!(pieces.iter().map(|p| p.cell.unwrap()).collect::<Vec<_>>(), [(0, 0), (1, 0)]);
    let meshes: Vec<(u32, &StarfieldNvnm)> = ids.iter().copied().zip(built.iter().map(|b| &b.nvnm)).collect();
    check_meshes(&meshes).unwrap();
    assert_eq!((report.cover_rows_source, report.cover_rows_emitted, report.cover_rows_dropped), (2, 3, 0));

    let row = |m: &StarfieldNvnm, c: usize| {
        let r = m.cover_edges[c];
        (u16::from_le_bytes([r[0], r[1]]), u16::from_le_bytes([r[2], r[3]]), u32::from_le_bytes(r[4..8].try_into().unwrap()), u32::from_le_bytes(r[8..12].try_into().unwrap()))
    };
    let vertex_at = |m: &StarfieldNvnm, x: f32| m.payload.vertices.iter().position(|v| (v.x - x).abs() < 1e-3 && (v.y - 10.0).abs() < 1e-3).unwrap() as u16;
    let (m0, m1) = (&built[0].nvnm, &built[1].nvnm);
    assert_eq!(m0.cover_edges.len(), 2);
    let half = (0.5f32 * 65535.0).round() as u16;
    let (v0, e0, d0, x0) = row(m0, 0);
    assert_eq!((v0, e0), (vertex_at(m0, 60.0), half));
    assert_eq!(d0 & 0x7F, 12, "64 units");
    assert_eq!(d0 & (SF_COVER_CONTINUOUS[0] | SF_COVER_CONTINUOUS[1] | FO4_COVER_START), SF_COVER_CONTINUOUS[1] | FO4_COVER_START);
    assert_eq!(x0, SF_COVER_EXTRA_DEFAULT);
    let (v1, e1, d1, x1) = row(m0, 1);
    assert_eq!((v1, e1), (half, vertex_at(m0, 100.0)), "the cut end is the clip vertex");
    assert_eq!(d1 & 0x7F, SF_COVER_HEIGHT_MAX);
    assert_eq!(d1 & (SF_COVER_CONTINUOUS[0] | SF_COVER_CONTINUOUS[1]), SF_COVER_CONTINUOUS[0]);
    assert_eq!(d1 >> 11 & 7, 2, "LOS left carried");
    assert_eq!(x1 >> 9 & 1, 0, "extend-right belongs to the original right end, now in the other piece");
    let (v2, e2, d2, x2) = row(m1, 0);
    assert_eq!((v2, e2), (vertex_at(m1, 100.0), vertex_at(m1, 140.0)));
    assert_eq!(d2 & (SF_COVER_CONTINUOUS[0] | SF_COVER_CONTINUOUS[1] | FO4_COVER_START), 0);
    assert_eq!(x2 >> 9 & 1, 1, "extend-right carried on the original right end");
    assert!(m0.payload.cover_triangle_mappings.iter().any(|m| m.triangle == 0));
    assert!(m1.payload.cover_triangle_mappings.iter().any(|m| m.triangle == 0));
}

#[test]
fn ledge_edge_links_become_jump_traversals() {
    let parent = NvnmParent::Interior { cell: 0x80 };
    let u = 69.99125f32;
    let mut a = fo4_mesh(parent, &[(0.0, 0.0, 2.0 * u), (10.0 * u, 0.0, 2.0 * u), (0.0, 10.0 * u, 2.0 * u)], vec![fo4_triangle([0, 1, 2], 170.0, 0, 0x0801)]);
    a.triangles[0].links[0] = 0;
    let mut row = [0u8; 11];
    row[0..4].copy_from_slice(&1u32.to_le_bytes());
    row[4..8].copy_from_slice(&0xBu32.to_le_bytes());
    a.edge_links.push(NvnmEdgeLink { row });
    let b = fo4_mesh(parent, &[(0.0, -20.0 * u, 0.0), (10.0 * u, -20.0 * u, 0.0), (0.0, -30.0 * u, 0.0)], vec![fo4_triangle([0, 1, 2], 170.0, 0, 0x0800)]);
    let mut report = StarfieldNavmeshReport::default();
    let (_, ids, built) = convert(&[(0xA, &a), (0xB, &b)], false, &mut report);
    assert_eq!((report.traversals_kept, report.traversals_dropped), (1, 0));
    let (from, to, target) = built[0].jumps[0];
    assert_eq!(target, ids[1]);
    assert!((from[0] - 5.0).abs() < 1e-3 && (to[1] + 20.0).abs() < 1e-3 && (from[2] - to[2] - 2.0).abs() < 1e-3);
    let [vh, vz, angle] = jump_arc(from, to);
    let t = ((to[0] - from[0]).powi(2) + (to[1] - from[1]).powi(2)).sqrt() / vh;
    assert!((vz * t - 4.9 * t * t - (to[2] - from[2])).abs() < 1e-3, "the arc lands on the target");
    assert!((angle - vz.atan2(vh)).abs() < 1e-6);
    let nvmi = encode_nvmi(ids[0], 0x80, Some(0xAFF2), &built[0], true);
    let u32_at = |at: usize| u32::from_le_bytes(nvmi[at..at + 4].try_into().unwrap());
    // no edge links, no preferred, no doors -> traversal count at 36
    assert_eq!((u32_at(36), u32_at(40), u32_at(44), u32_at(48)), (1, SF_TRAVERSAL_TYPE, 0x80, 0xAFF2));
    assert_eq!((u32_at(40 + 48), u32_at(40 + 52), u32_at(40 + 56)), (SF_TRAVERSAL_FLAGS_JUMP, ids[0], ids[1]));
    assert_eq!(encode_nvmi(ids[0], 0x80, None, &built[0], true)[36..40], [0, 0, 0, 0], "no jump form, no traversals");
}

#[test]
#[ignore = "needs Starfield.esm (STARFIELD_DATA_DIR or the default Steam path)"]
fn vanilla_starfield_cover_roundtrips_byte_identical() {
    let data = std::env::var("STARFIELD_DATA_DIR").unwrap_or_else(|_| "C:/Games/Starfield/Data".into());
    let plugin = conv_core::plugin::Plugin::open(&std::path::Path::new(&data).join("Starfield.esm")).expect("Starfield.esm");
    let (mut meshes, mut rows) = (0, 0);
    for &id in plugin.form_ids(b"NAVM") {
        let rec = plugin.read(id).unwrap();
        let Some(bytes) = rec.first(b"NVNM") else { continue };
        let Ok(nvnm) = parse_starfield_nvnm(bytes) else { continue };
        assert_eq!(write_starfield_nvnm(&nvnm), bytes, "{id:08X}");
        meshes += 1;
        rows += nvnm.cover_edges.len();
    }
    println!("{meshes} NAVM, {rows} cover rows byte-identical");
    assert!(meshes > 50_000);
}

/// `XNDP` is written on the piece holding the door triangle's first fragment: inserted before `DATA`, or replaced.
#[test]
fn door_links_follow_the_door_triangle_into_its_clipped_navmesh() {
    let u = 69.99125f32;
    let parent = NvnmParent::Exterior { world: 0x3C, grid_x: 0, grid_y: 0 };
    let quad = [(95.0 * u, 10.0 * u, 0.0), (140.0 * u, 10.0 * u, 0.0), (140.0 * u, 30.0 * u, 0.0), (95.0 * u, 30.0 * u, 0.0)];
    let mut a = fo4_mesh(parent, &quad, vec![fo4_triangle([0, 1, 2], 170.0, 0, 0x0800), fo4_triangle([0, 2, 3], 170.0, 0, 0x0800)]);
    a.door_refs.push(NvnmDoorRef { triangle_index: 1, padding: DOOR_PORTAL_CRC.to_le_bytes(), door_ref_form_id: 0x77 });
    let mut report = StarfieldNavmeshReport::default();
    let (pieces, ids, built) = convert(&[(0xA, &a)], true, &mut report);
    let ids_ref = &ids;
    let home: HashMap<(u32, u16), (u32, u16)> = pieces.iter().enumerate().flat_map(|(i, p)| p.homes.iter().map(move |&(s, t)| ((p.source, s), (ids_ref[i], t)))).collect();
    assert_eq!(home.len(), 2, "every source triangle has a home");
    let (navmesh, triangle) = home[&(0xA, 1)];
    let portal = built.iter().zip(&ids).find_map(|(b, id)| b.nvnm.payload.door_refs.first().map(|d| (*id, d.triangle_index as u16))).unwrap();
    assert_eq!(portal, (navmesh, triangle), "XNDP and the door portal agree");

    let refr = |id: u32, subs: Vec<ParsedSubrecord>| ParsedItem::Record(new_record("REFR", id, None, subs));
    let mut items = vec![
        refr(0x0100_0077, vec![new_subrecord("NAME", vec![0; 4]), new_subrecord("DATA", vec![0; 24])]),
        refr(0x0100_0078, vec![new_subrecord("XNDP", vec![9; 8])]),
    ];
    let links: HashMap<u32, (u32, u16)> = [(0x0100_0077, (navmesh, triangle)), (0x0100_0078, (0x0100_0900, 7))].into();
    let mut changed = Vec::new();
    write_door_links(&mut items, &links, &AFTER_XNDP, &mut changed);
    assert_eq!(changed, [0x0100_0077, 0x0100_0078]);
    let subs = |i: usize| match &items[i] { ParsedItem::Record(r) => r.subrecords.clone(), _ => unreachable!() };
    let first = subs(0);
    assert_eq!(first.iter().map(|s| s.signature.as_str().to_string()).collect::<Vec<_>>(), ["NAME", "XNDP", "DATA"]);
    let mut want = navmesh.to_le_bytes().to_vec();
    want.extend_from_slice(&triangle.to_le_bytes());
    want.extend_from_slice(&[0, 0]);
    assert_eq!(first[1].data.as_ref(), want.as_slice());
    assert_eq!(subs(1)[0].data.as_ref(), &[0x00, 0x09, 0x00, 0x01, 7, 0, 0, 0]);
}
