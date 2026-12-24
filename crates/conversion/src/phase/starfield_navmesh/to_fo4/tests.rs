use super::super::tests::check_meshes_in;
use super::super::*;
use super::*;

use conv_rules_starfield::translate::navmesh::cover;
use esp_authoring_core::nvnm::validate_navmesh_set;

const U: f32 = FO4_UNITS_PER_METER as f32;

fn sf_triangle(vertices: [u16; 3], flags: u16) -> NvnmTriangle {
    let mut cover_marker = [0u8; 9];
    cover_marker[0..4].copy_from_slice(&f32::MAX.to_le_bytes());
    cover_marker[5..7].copy_from_slice(&flags.to_le_bytes());
    NvnmTriangle { vertices, links: [-1; 3], cover_marker, flags }
}

const UNCONNECTED: &str = "unconnected_shared_edge";

/// The esp NVNM validator's `unconnected_shared_edge` count on the source meshes scaled to FO4 units.
fn source_unconnected(meshes: &[(u32, NvnmPayload)]) -> usize {
    let scaled: Vec<(String, NvnmPayload)> = meshes
        .iter()
        .map(|(id, n)| {
            let mut n = n.clone();
            n.vertices.iter_mut().for_each(|v| *v = NvnmVertex { x: v.x * U, y: v.y * U, z: v.z * U });
            (format!("{id:08X}"), n)
        })
        .collect();
    // shortcut: a cell cut through a vanilla unlinked edge reports it once per piece, so up to twice the source
    // count passes (one world: 4 -> 6); match the edges by position if this ever needs to be exact.
    2 * validate_navmesh_set(&scaled).errors.iter().filter(|e| e.kind.as_str() == UNCONNECTED).count()
}

/// FO4 v15 bytes of every piece, with the shared structural checks on the FO4 lattice and the esp NVNM validator: no downfacing
/// triangle or grid gap, and no more unconnected shared edges than `allowed_unconnected`.
fn fo4_checked(pieces: &[Piece], ids: &[u32], built: &[BuiltMesh], allowed_unconnected: usize) -> Result<Vec<NvnmPayload>, String> {
    let shared: Vec<(u32, &StarfieldNvnm)> = ids.iter().copied().zip(built.iter().map(|b| &b.nvnm)).collect();
    check_meshes_in(&shared, TO_FO4.cell)?;
    let mut out = Vec::new();
    for (i, mesh) in built.iter().enumerate() {
        let payload = fo4_payload(mesh, &pieces[i]);
        let bytes = write_nvnm(&payload);
        let parsed = parse_nvnm(&bytes).map_err(|e| format!("{:08X}: {e}", ids[i]))?;
        if parsed != payload || parsed.version != 15 || parsed.cover_array.len() != pieces[i].cover.len() {
            return Err(format!("{:08X}: FO4 roundtrip mismatch", ids[i]));
        }
        // FO4's cover search reads a mapped row's first end as a vertex: every vanilla map points at a span's first row.
        if let Some(m) = parsed.cover_triangle_mappings.iter().find(|m| parsed.cover_array[m.triangle as usize].data_byte_1 as u32 & FO4_COVER_CONTINUOUS[0] != 0) {
            return Err(format!("{:08X}: cover map {m:?} points inside a span", ids[i]));
        }
        out.push(parsed);
    }
    let set: Vec<(String, NvnmPayload)> = ids.iter().map(|id| format!("{id:08X}")).zip(out.iter().cloned()).collect();
    let report = validate_navmesh_set(&set);
    let unconnected = report.errors.iter().filter(|e| e.kind.as_str() == UNCONNECTED).count();
    if let Some(e) = report.errors.iter().find(|e| e.kind.as_str() != UNCONNECTED) {
        return Err(format!("{} validator errors, first {}: {}", report.errors.len(), e.kind.as_str(), e.detail));
    }
    if unconnected > allowed_unconnected {
        let first: Vec<String> = report.errors.iter().take(2).map(|e| format!("{} {}", e.mesh_form_key, e.detail)).collect();
        return Err(format!("{unconnected} unconnected shared edges (source {allowed_unconnected}): {first:?}"));
    }
    Ok(out)
}

fn convert(meshes: &[(u32, &NvnmPayload)], exterior: bool, report: &mut StarfieldNavmeshReport) -> (Vec<Piece>, Vec<u32>, Vec<BuiltMesh>) {
    let pieces = split_meshes(meshes, exterior, TO_FO4, report);
    let ids: Vec<u32> = (0..pieces.len() as u32).map(|i| 0x0100_0800 + i).collect();
    let parents: Vec<NvnmParent> = pieces
        .iter()
        .map(|p| match p.cell {
            Some((x, y)) => NvnmParent::Exterior { world: 0x0100_0050, grid_x: x as i16, grid_y: y as i16 },
            None => NvnmParent::Interior { cell: 0x0100_0080 },
        })
        .collect();
    let built = assemble(&pieces, &ids, &parents, &|door| Some(door | 0x0100_0000), true, report);
    (pieces, ids, built)
}

#[test]
fn a_starfield_quad_across_an_fo4_cell_line_converts_to_two_linked_fo4_navmeshes() {
    let quad = [(50.0, 10.0, 1.0), (70.0, 10.0, 1.0), (70.0, 30.0, 1.0), (50.0, 30.0, 1.0)];
    let data: u32 = 40 | 5 << 11 | 1 << 31;
    let mut cover = [0u8; 12];
    cover[0..2].copy_from_slice(&0u16.to_le_bytes());
    cover[2..4].copy_from_slice(&1u16.to_le_bytes());
    cover[4..8].copy_from_slice(&data.to_le_bytes());
    let sf = StarfieldNvnm {
        payload: NvnmPayload {
            version: STARFIELD_NVNM_VERSION,
            flags: FO4_PATHING_CELL_CRC_HASH,
            parent: NvnmParent::Exterior { world: 0x50, grid_x: 0, grid_y: 0 },
            vertices: quad.iter().map(|&(x, y, z)| NvnmVertex { x, y, z }).collect(),
            triangles: vec![sf_triangle([0, 1, 2], 0x0800), sf_triangle([0, 2, 3], 0x0800)],
            edge_links: vec![],
            door_refs: vec![NvnmDoorRef { triangle_index: 1, padding: DOOR_PORTAL_CRC.to_le_bytes(), door_ref_form_id: 0x77 }],
            cover_array: vec![],
            cover_triangle_mappings: vec![],
            waypoints: vec![],
            grid: NvnmGrid::default(),
        },
        vertex_flags: vec![1; 4],
        cover_edges: vec![cover],
        trailer: STARFIELD_NVNM_TRAILER,
    };
    let source = parse_source(&write_starfield_nvnm(&sf)).unwrap();
    assert_eq!(source.cover_array.len(), 1);
    let mut report = StarfieldNavmeshReport::default();
    let (pieces, ids, built) = convert(&[(0xA, &source)], true, &mut report);
    let fo4 = fo4_checked(&pieces, &ids, &built, 0).unwrap();

    assert_eq!(pieces.iter().map(|p| p.cell.unwrap()).collect::<Vec<_>>(), [(0, 0), (1, 0)]);
    assert!(fo4[0].vertices.iter().all(|v| v.x <= 4096.0) && fo4[1].vertices.iter().all(|v| v.x >= 4096.0));
    assert_eq!((fo4[0].vertices[0].x, fo4[0].vertices[0].y), (50.0 * U, 10.0 * U), "metres to units");
    assert!(report.edge_links >= 2, "the cut links both ways: {report:?}");
    assert_eq!((report.doors_kept, report.door_links_dropped), (1, 0));
    assert_eq!(fo4.iter().map(|p| p.cover_array.len()).sum::<usize>(), 2);
    let data = |p: &NvnmPayload| u32::from_le_bytes([p.cover_array[0].data_byte_1, p.cover_array[0].data_byte_2, p.cover_array[0].data_byte_3, p.cover_array[0].data_byte_4]);
    let height = cover::fo4_cover_height(40);
    assert_eq!(data(&fo4[0]), height | 5 << 14 | FO4_COVER_START, "the first row keeps the span start");
    assert_eq!(data(&fo4[1]), height | 5 << 14);
    assert!(fo4.iter().all(|p| !p.cover_triangle_mappings.is_empty()), "every piece maps its row onto its open edge");

    let nvmi = encode_nvmi(ids[1], 0x0100_0901, None, &built[1], false);
    let linked = u32::from_le_bytes(nvmi[24..28].try_into().unwrap());
    assert_eq!((linked, u32::from_le_bytes(nvmi[28..32].try_into().unwrap())), (1, ids[0]), "NVMI lists the neighbour");
    let tail = &nvmi[nvmi.len() - 12..];
    assert_eq!(tail, [FO4_PATHING_CELL_CRC_HASH.to_le_bytes(), 0x0100_0050u32.to_le_bytes(), [0, 0, 1, 0]].concat(), "FO4 NVMI ends at the parent");
}

/// Starfield's own cut line: the two sides' corners differ along it and in height, and one long edge faces two short ones.
#[test]
fn navmeshes_that_meet_on_a_cut_line_are_linked_without_shared_corners() {
    let mesh = |vertices: &[(f32, f32, f32)], triangles: &[[u16; 3]]| NvnmPayload {
        vertices: vertices.iter().map(|&(x, y, z)| NvnmVertex { x, y, z }).collect(),
        triangles: triangles.iter().map(|&t| sf_triangle(t, 0x0800)).collect(),
        ..parse_source(&write_starfield_nvnm(&StarfieldNvnm {
            payload: NvnmPayload { version: STARFIELD_NVNM_VERSION, flags: FO4_PATHING_CELL_CRC_HASH, parent: NvnmParent::Interior { cell: 0x80 }, vertices: vec![], triangles: vec![], edge_links: vec![], door_refs: vec![], cover_array: vec![], cover_triangle_mappings: vec![], waypoints: vec![], grid: NvnmGrid::default() },
            vertex_flags: vec![],
            cover_edges: vec![],
            trailer: STARFIELD_NVNM_TRAILER,
        }))
        .unwrap()
    };
    let south = mesh(&[(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 2.0, 0.0), (0.0, 2.0, 0.0)], &[[0, 1, 2], [0, 2, 3]]);
    let north = mesh(&[(0.2, 2.0, 0.1), (3.0, 2.0, 0.1), (3.8, 2.0, 0.1), (2.0, 4.0, 0.0)], &[[0, 1, 3], [1, 2, 3]]);
    let upstairs = mesh(&[(0.0, 2.0, 3.0), (4.0, 2.0, 3.0), (2.0, 4.0, 3.0)], &[[0, 1, 2]]);
    let mut report = StarfieldNavmeshReport::default();
    let (pieces, ids, built) = convert(&[(0xA, &south), (0xB, &north), (0xC, &upstairs)], false, &mut report);
    fo4_checked(&pieces, &ids, &built, 0).unwrap();
    assert_eq!(built.iter().map(|b| b.linked.clone()).collect::<Vec<_>>(), [vec![ids[1]], vec![ids[0]], vec![]]);
    let link = built[0].nvnm.payload.edge_links[0].row;
    assert_eq!(i16::from_le_bytes([link[8], link[9]]), 0, "the longer of the two edges that face it");
}

/// An edge on a later cover row must map to the span's first row: FO4 reads a mapped row's first end as a vertex index (CTD otherwise).
#[test]
fn a_triangle_edge_on_a_later_cover_row_maps_to_the_span_start() {
    let verts = [(50.0, 10.0, 1.0), (55.0, 10.0, 1.0), (70.0, 10.0, 1.0), (70.0, 30.0, 1.0), (50.0, 30.0, 1.0)];
    let row = |a: u16, b: u16, data: u32| {
        let mut r = [0u8; 12];
        r[0..2].copy_from_slice(&a.to_le_bytes());
        r[2..4].copy_from_slice(&b.to_le_bytes());
        r[4..8].copy_from_slice(&(40 | data).to_le_bytes());
        r
    };
    let split = (0.2 * 65535.0f32).round() as u16;
    let sf = StarfieldNvnm {
        payload: NvnmPayload {
            version: STARFIELD_NVNM_VERSION,
            flags: FO4_PATHING_CELL_CRC_HASH,
            parent: NvnmParent::Exterior { world: 0x50, grid_x: 0, grid_y: 0 },
            vertices: verts.iter().map(|&(x, y, z)| NvnmVertex { x, y, z }).collect(),
            triangles: vec![sf_triangle([0, 1, 4], 0x0800), sf_triangle([1, 2, 3], 0x0800), sf_triangle([1, 3, 4], 0x0800)],
            edge_links: vec![],
            door_refs: vec![],
            cover_array: vec![],
            cover_triangle_mappings: vec![],
            waypoints: vec![],
            grid: NvnmGrid::default(),
        },
        vertex_flags: vec![1; 5],
        cover_edges: vec![row(0, split, cover::SF_COVER_CONTINUOUS[1] | 1 << 31), row(split, 2, cover::SF_COVER_CONTINUOUS[0])],
        trailer: STARFIELD_NVNM_TRAILER,
    };
    let source = parse_source(&write_starfield_nvnm(&sf)).unwrap();
    let mut report = StarfieldNavmeshReport::default();
    let (pieces, ids, built) = convert(&[(0xA, &source)], true, &mut report);
    let fo4 = fo4_checked(&pieces, &ids, &built, 0).unwrap();
    assert_eq!(fo4[0].cover_array.len(), 2);
    assert!(fo4[0].cover_triangle_mappings.len() >= 2, "both south edges of the west piece map: {:?}", fo4[0].cover_triangle_mappings);
    assert!(fo4[0].cover_triangle_mappings.iter().all(|m| m.triangle == 0));
}

fn starfield_master() -> conv_core::plugin::Plugin {
    let data = std::env::var("STARFIELD_DATA_DIR").unwrap_or_else(|_| "C:/Games/Starfield/Data".into());
    conv_core::plugin::Plugin::open(&std::path::Path::new(&data).join("Starfield.esm")).expect("Starfield.esm")
}

fn source_groups(plugin: &conv_core::plugin::Plugin) -> BTreeMap<SourceGroup, Vec<(u32, NvnmPayload)>> {
    let mut groups: BTreeMap<SourceGroup, Vec<(u32, NvnmPayload)>> = BTreeMap::new();
    for &id in plugin.form_ids(b"NAVM") {
        let rec = plugin.read(id).unwrap();
        if rec.flags & NAVMESH_GEN_CELL_FLAG != 0 {
            continue;
        }
        let Some(nvnm) = rec.first(b"NVNM").and_then(parse_source) else { continue };
        let key = match nvnm.parent {
            NvnmParent::Exterior { world, .. } => SourceGroup::World(world),
            NvnmParent::Interior { cell } => SourceGroup::Interior(cell),
        };
        groups.entry(key).or_default().push((id, nvnm));
    }
    groups
}

fn add(total: &mut StarfieldNavmeshReport, r: &StarfieldNavmeshReport) {
    total.source_triangles += r.source_triangles;
    total.triangles_emitted += r.triangles_emitted;
    total.source_triangles_dropped += r.source_triangles_dropped;
    total.internal_links += r.internal_links;
    total.edge_links += r.edge_links;
    total.open_edges += r.open_edges;
    total.ambiguous_edges += r.ambiguous_edges;
    total.doors_kept += r.doors_kept;
    total.doors_dropped += r.doors_dropped;
    total.waypoints_kept += r.waypoints_kept;
    total.waypoints_dropped += r.waypoints_dropped;
    total.cover_rows_source += r.cover_rows_source;
    total.cover_rows_emitted += r.cover_rows_emitted;
    total.cover_rows_dropped += r.cover_rows_dropped;
    total.cover_map_rows += r.cover_map_rows;
}

#[test]
#[ignore = "needs Starfield.esm; converts the whole master (slow in debug)"]
fn every_starfield_navmesh_converts_to_valid_fo4() {
    let plugin = starfield_master();
    let groups = source_groups(&plugin);
    let (mut total, mut navmeshes, mut failed) = (StarfieldNavmeshReport::default(), 0usize, 0usize);
    for (key, meshes) in &groups {
        let refs: Vec<(u32, &NvnmPayload)> = meshes.iter().map(|(id, n)| (*id, n)).collect();
        let mut report = StarfieldNavmeshReport::default();
        let (pieces, ids, built) = convert(&refs, matches!(key, SourceGroup::World(_)), &mut report);
        if let Err(e) = fo4_checked(&pieces, &ids, &built, source_unconnected(meshes)) {
            failed += 1;
            if failed <= 10 {
                println!("{key:?}: {e}");
            }
        }
        navmeshes += built.len();
        add(&mut total, &report);
    }
    let sources: usize = groups.values().map(Vec::len).sum();
    println!("all: {sources} source NAVM in {} groups -> {navmeshes} FO4 NAVM; {failed} groups failed; {total:?}", groups.len());
    assert_eq!(failed, 0);
}
