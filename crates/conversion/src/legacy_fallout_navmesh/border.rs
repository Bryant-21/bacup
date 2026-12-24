//! FNV/FO3 navmesh border re-tessellation, run on the lowered FO4 payloads before finalization. FO4 links whole edges where
//! Gamebryo links edge to triangle, so for every facing pair of border edges this pass splits each edge at the projections of the
//! other's endpoints and snaps the facing vertices to their mean, so the finalizer's coincident-edge rule links them.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use esp_authoring_core::nvnm::{NvnmPayload, NvnmVertex, parse_nvnm, write_nvnm};

/// Furthest apart two facing vertices may be to snap together (game units, across and up).
const SNAP_TOLERANCE: f32 = 32.0;
const SNAP_HEIGHT_TOLERANCE: f32 = 64.0;
/// Closest a split point lands to an edge end or to another split point.
const MIN_SPLIT_SPACING: f32 = 1.0;
/// Twice the smallest projected triangle area a snap may leave (unless the triangle was smaller).
const MIN_CROSS_Z: f64 = 1.0;
/// Twice the translator's vertex-weld epsilon: a snapped vertex must stay this far from its neighbours.
const WELD_CLEARANCE: f32 = 0.0625;
const EDGE_FLAGS: u16 = 0x0007;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BorderReport {
    pub facing_pairs: usize,
    /// Facing pairs that share at least one sub-edge with coincident endpoints.
    pub pairs_meeting: usize,
    pub split_vertices: usize,
    pub snapped_groups: usize,
    pub rejected_groups: usize,
    pub navmeshes_changed: usize,
}

/// A border edge: navmesh and its two vertex indices, low first.
type EdgeKey = (u32, u16, u16);
type VertexKey = (u32, u16);

pub(crate) fn retessellate_borders(converted: &mut HashMap<u32, Vec<u8>>) -> BorderReport {
    // The parsed payloads replace their bytes during the pass and are written back at the end; an untouched one is byte-identical.
    let mut meshes: BTreeMap<u32, NvnmPayload> = BTreeMap::new();
    for id in converted.keys().copied().collect::<Vec<_>>() {
        let bytes = converted.remove(&id).unwrap();
        match parse_nvnm(&bytes) {
            // A triangle naming a vertex past the vertex list (corrupt source NAVM) would panic below, so leave the mesh as is.
            Ok(payload) if !payload.edge_links.is_empty() && vertices_in_range(&payload) => {
                meshes.insert(id, payload);
            }
            _ => {
                converted.insert(id, bytes);
            }
        }
    }
    let pairs = facing_pairs(&meshes);
    let mut report = BorderReport { facing_pairs: pairs.len(), ..BorderReport::default() };

    let mut splits: BTreeMap<EdgeKey, Vec<f32>> = BTreeMap::new();
    for &(e, f) in &pairs {
        for (edge, other) in [(e, f), (f, e)] {
            let [q0, q1] = edge_points(&meshes, other);
            let [p0, p1] = edge_points(&meshes, edge);
            let entry = splits.entry(edge).or_default();
            entry.extend([q0, q1].into_iter().filter_map(|q| split_param(p0, p1, q)));
        }
    }

    let mut changed: BTreeSet<u32> = BTreeSet::new();
    let mut chains: HashMap<EdgeKey, Vec<u16>> = HashMap::new();
    // `splits` is ordered by navmesh, so one edge-owner map at a time.
    let mut owner: (u32, HashMap<(u16, u16), usize>) = (0, HashMap::new());
    for (edge, mut params) in splits {
        let (mesh_id, lo, hi) = edge;
        let mesh = meshes.get_mut(&mesh_id).expect("edge of a parsed navmesh");
        if owner.0 != mesh_id || owner.1.is_empty() {
            owner = (mesh_id, directed_edge_owners(mesh));
        }
        let chain = split_edge(mesh, &mut owner.1, lo, hi, &mut params);
        if chain.len() > 2 {
            report.split_vertices += chain.len() - 2;
            changed.insert(mesh_id);
        }
        chains.insert(edge, chain);
    }

    let (groups, merging) = snap_groups(&meshes, &pairs, &chains);
    let (accepted, rejected) = validate_snaps(&meshes, groups);
    report.rejected_groups = merging + rejected;
    for (members, target) in &accepted {
        let mut moved = false;
        for &(mesh_id, vertex) in members {
            let v = &mut meshes.get_mut(&mesh_id).unwrap().vertices[vertex as usize];
            if *v != *target {
                *v = *target;
                moved = true;
                changed.insert(mesh_id);
            }
        }
        report.snapped_groups += moved as usize;
    }

    let at = |mesh: u32, v: u16| {
        let p = meshes[&mesh].vertices[v as usize];
        [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()]
    };
    report.pairs_meeting = pairs
        .iter()
        .filter(|(e, f)| {
            let facing: BTreeSet<_> = chains[f].windows(2).map(|w| (at(f.0, w[1]), at(f.0, w[0]))).collect();
            chains[e].windows(2).any(|w| facing.contains(&(at(e.0, w[0]), at(e.0, w[1]))) || facing.contains(&(at(e.0, w[1]), at(e.0, w[0]))))
        })
        .count();
    report.navmeshes_changed = changed.len();
    converted.extend(meshes.into_iter().map(|(id, mesh)| (id, write_nvnm(&mesh))));
    report
}

fn vertices_in_range(mesh: &NvnmPayload) -> bool {
    mesh.triangles.iter().all(|triangle| triangle.vertices.iter().all(|&v| usize::from(v) < mesh.vertices.len()))
}

/// Every external link, reciprocal or not, as an unordered pair of border edges in distinct navmeshes.
fn facing_pairs(meshes: &BTreeMap<u32, NvnmPayload>) -> Vec<(EdgeKey, EdgeKey)> {
    let mut out = BTreeSet::new();
    for (&id, mesh) in meshes {
        for triangle in &mesh.triangles {
            for slot in 0..3 {
                if triangle.flags & (1 << slot) == 0 || triangle.links[slot] < 0 {
                    continue;
                }
                let Some(row) = mesh.edge_links.get(triangle.links[slot] as usize).map(|l| l.row) else { continue };
                let other_id = u32::from_le_bytes(row[4..8].try_into().unwrap());
                let other_triangle = i16::from_le_bytes(row[8..10].try_into().unwrap());
                let other_slot = row[10] as usize;
                let Some(other) = meshes.get(&other_id).filter(|_| other_id != id) else { continue };
                let Some(target) = usize::try_from(other_triangle).ok().and_then(|t| other.triangles.get(t)) else { continue };
                if other_slot >= 3 {
                    continue;
                }
                let e = edge_key(id, triangle.vertices, slot);
                let f = edge_key(other_id, target.vertices, other_slot);
                out.insert(if e <= f { (e, f) } else { (f, e) });
            }
        }
    }
    out.into_iter().collect()
}

fn edge_key(mesh: u32, vertices: [u16; 3], slot: usize) -> EdgeKey {
    let (a, b) = (vertices[slot], vertices[(slot + 1) % 3]);
    (mesh, a.min(b), a.max(b))
}

fn edge_points(meshes: &BTreeMap<u32, NvnmPayload>, (mesh, lo, hi): EdgeKey) -> [NvnmVertex; 2] {
    let vertices = &meshes[&mesh].vertices;
    [vertices[lo as usize], vertices[hi as usize]]
}

/// Where `q` projects onto `p0 -> p1` (0..1, XY), when it lands inside with spacing and within the snap tolerance of the edge.
fn split_param(p0: NvnmVertex, p1: NvnmVertex, q: NvnmVertex) -> Option<f32> {
    let (dx, dy) = (p1.x - p0.x, p1.y - p0.y);
    let length = (dx * dx + dy * dy).sqrt();
    if !(length > 2.0 * MIN_SPLIT_SPACING) {
        return None;
    }
    let t = ((q.x - p0.x) * dx + (q.y - p0.y) * dy) / (length * length);
    let along = t * length;
    if !(along >= MIN_SPLIT_SPACING && along <= length - MIN_SPLIT_SPACING) {
        return None;
    }
    snap_distance(lerp(p0, p1, t), q).map(|_| t)
}

/// Whether `q` projects onto `p0 -> p1` (XY) no further than the split spacing past either end.
fn projects_within(p0: NvnmVertex, p1: NvnmVertex, q: NvnmVertex) -> bool {
    let (dx, dy) = (p1.x - p0.x, p1.y - p0.y);
    let length = (dx * dx + dy * dy).sqrt();
    if !(length > 0.0) {
        return false;
    }
    let along = ((q.x - p0.x) * dx + (q.y - p0.y) * dy) / length;
    along >= -MIN_SPLIT_SPACING && along <= length + MIN_SPLIT_SPACING
}

fn lerp(a: NvnmVertex, b: NvnmVertex, t: f32) -> NvnmVertex {
    NvnmVertex { x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t, z: a.z + (b.z - a.z) * t }
}

/// The XY distance of two vertices close enough to snap.
fn snap_distance(a: NvnmVertex, b: NvnmVertex) -> Option<f32> {
    let across = ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt();
    (across <= SNAP_TOLERANCE && (a.z - b.z).abs() <= SNAP_HEIGHT_TOLERANCE).then_some(across)
}

fn directed_edge_owners(mesh: &NvnmPayload) -> HashMap<(u16, u16), usize> {
    let mut out = HashMap::with_capacity(mesh.triangles.len() * 3);
    for (index, triangle) in mesh.triangles.iter().enumerate() {
        for slot in 0..3 {
            out.insert((triangle.vertices[slot], triangle.vertices[(slot + 1) % 3]), index);
        }
    }
    out
}

/// Splits border edge `lo-hi` at `params` and returns its vertex chain from `lo` to `hi`. An edge that is
/// not a border edge of exactly one triangle, or would overflow the index widths, is left whole.
fn split_edge(mesh: &mut NvnmPayload, owner: &mut HashMap<(u16, u16), usize>, lo: u16, hi: u16, params: &mut Vec<f32>) -> Vec<u16> {
    let whole = vec![lo, hi];
    let (forward, backward) = (owner.get(&(lo, hi)).copied(), owner.get(&(hi, lo)).copied());
    let (triangle, reversed) = match (forward, backward) {
        (Some(t), None) => (t, false),
        (None, Some(t)) => (t, true),
        _ => return whole,
    };
    let (p0, p1) = (mesh.vertices[lo as usize], mesh.vertices[hi as usize]);
    let length = ((p1.x - p0.x).powi(2) + (p1.y - p0.y).powi(2)).sqrt();
    params.sort_by(f32::total_cmp);
    let mut kept: Vec<f32> = Vec::new();
    for &t in params.iter() {
        if kept.last().is_none_or(|last| (t - last) * length >= MIN_SPLIT_SPACING) && (1.0 - t) * length >= MIN_SPLIT_SPACING {
            kept.push(t);
        }
    }
    if kept.is_empty()
        || mesh.vertices.len() + kept.len() > u16::MAX as usize
        || mesh.triangles.len() + kept.len() > i16::MAX as usize
    {
        return whole;
    }
    let mut chain = vec![lo];
    for t in kept {
        chain.push(mesh.vertices.len() as u16);
        mesh.vertices.push(lerp(p0, p1, t));
    }
    chain.push(hi);
    let mut fan = chain.clone();
    if reversed {
        fan.reverse();
    }
    fan_split(mesh, owner, triangle, &fan);
    chain
}

/// Replaces `index`'s edge `fan[0] -> fan[last]` by the fan `fan[i], fan[i + 1], opposite`; piece 0 keeps the triangle's index.
fn fan_split(mesh: &mut NvnmPayload, owner: &mut HashMap<(u16, u16), usize>, index: usize, fan: &[u16]) {
    let original = mesh.triangles[index];
    let (first, last) = (fan[0], *fan.last().unwrap());
    let slot = (0..3).find(|&s| original.vertices[s] == first && original.vertices[(s + 1) % 3] == last).unwrap();
    let (next, prev) = ((slot + 1) % 3, (slot + 2) % 3);
    let opposite = original.vertices[prev];
    let pieces = fan.len() - 1;
    let piece_index = |i: usize| if i == 0 { index } else { mesh.triangles.len() + i - 1 };
    let piece_indices: Vec<usize> = (0..pieces).map(piece_index).collect();
    let last_index = piece_indices[pieces - 1];

    owner.remove(&(first, last));
    for i in 0..pieces {
        let mut triangle = original;
        triangle.vertices[slot] = fan[i];
        triangle.vertices[next] = fan[i + 1];
        triangle.links[slot] = -1;
        let mut flags = original.flags & !EDGE_FLAGS;
        if i + 1 == pieces {
            flags |= original.flags & (1 << next);
        } else {
            triangle.links[next] = piece_indices[i + 1] as i16;
        }
        if i == 0 {
            flags |= original.flags & (1 << prev);
        } else {
            triangle.links[prev] = piece_indices[i - 1] as i16;
        }
        triangle.flags = flags;
        triangle.cover_marker[5..7].copy_from_slice(&flags.to_le_bytes());
        for s in 0..3 {
            owner.insert((triangle.vertices[s], triangle.vertices[(s + 1) % 3]), piece_indices[i]);
        }
        if i == 0 {
            mesh.triangles[index] = triangle;
        } else {
            mesh.triangles.push(triangle);
        }
    }

    let far = original.links[next];
    if pieces > 1 && original.flags & (1 << next) == 0 && far >= 0 {
        if let Some(neighbour) = mesh.triangles.get_mut(far as usize) {
            for s in 0..3 {
                if neighbour.links[s] == index as i16 && neighbour.flags & (1 << s) == 0 {
                    let edge = (neighbour.vertices[s], neighbour.vertices[(s + 1) % 3]);
                    if edge == (opposite, last) {
                        neighbour.links[s] = last_index as i16;
                    }
                }
            }
        }
    }

    for cell in &mut mesh.grid.cells {
        if cell.triangle_indices.contains(&(index as i16)) {
            cell.triangle_indices.extend(piece_indices[1..].iter().map(|&i| i as i16));
            cell.triangle_indices.sort_unstable();
        }
    }
}

/// Facing vertices of every pair's chains, joined transitively, with their mean position, and the count of groups dropped for merging two vertices of one navmesh.
fn snap_groups(
    meshes: &BTreeMap<u32, NvnmPayload>,
    pairs: &[(EdgeKey, EdgeKey)],
    chains: &HashMap<EdgeKey, Vec<u16>>,
) -> (Vec<(Vec<VertexKey>, NvnmVertex)>, usize) {
    let mut ids: BTreeMap<VertexKey, usize> = BTreeMap::new();
    let mut parent: Vec<usize> = Vec::new();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let mut id_of = |key: VertexKey, parent: &mut Vec<usize>| {
        *ids.entry(key).or_insert_with(|| {
            parent.push(parent.len());
            parent.len() - 1
        })
    };
    let position = |(mesh, vertex): VertexKey| meshes[&mesh].vertices[vertex as usize];
    // Only the overlap: a vertex facing another edge of this border belongs to that pair.
    let overlap = |from: EdgeKey, to: EdgeKey| -> Vec<u16> {
        let [t0, t1] = edge_points(meshes, to);
        chains[&from].iter().copied().filter(|&v| projects_within(t0, t1, position((from.0, v)))).collect()
    };
    let nearest = |p: NvnmVertex, mesh: u32, candidates: &[u16]| {
        candidates
            .iter()
            .filter_map(|&w| snap_distance(p, position((mesh, w))).map(|d| (d, w)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, w)| w)
    };
    for &(e, f) in pairs {
        let (on_e, on_f) = (overlap(e, f), overlap(f, e));
        // Mutual nearest only, so no vertex is pulled onto two of the other side.
        for &a in &on_e {
            let Some(b) = nearest(position((e.0, a)), f.0, &on_f) else { continue };
            if nearest(position((f.0, b)), e.0, &on_e) != Some(a) {
                continue;
            }
            let (ia, ib) = (id_of((e.0, a), &mut parent), id_of((f.0, b), &mut parent));
            let (ra, rb) = (find(&mut parent, ia), find(&mut parent, ib));
            if ra != rb {
                parent[ra.max(rb)] = ra.min(rb);
            }
        }
    }
    let mut members: BTreeMap<usize, Vec<VertexKey>> = BTreeMap::new();
    for (&key, &id) in &ids {
        members.entry(find(&mut parent, id)).or_default().push(key);
    }
    let (groups, merging): (Vec<_>, Vec<_>) = members.into_values().partition(|group| group.windows(2).all(|w| w[0].0 != w[1].0));
    let groups = groups
        .into_iter()
        .map(|group| {
            let n = group.len() as f64;
            let sum = group.iter().map(|&k| position(k)).fold((0.0, 0.0, 0.0), |s, v| (s.0 + v.x as f64, s.1 + v.y as f64, s.2 + v.z as f64));
            (group, NvnmVertex { x: (sum.0 / n) as f32, y: (sum.1 / n) as f32, z: (sum.2 / n) as f32 })
        })
        .collect();
    (groups, merging.len())
}

/// Drops snap groups until every triangle touching a moved vertex keeps its facing and some area, and no
/// moved vertex lands on another vertex of its navmesh. Returns the accepted groups and the rejected count.
fn validate_snaps(
    meshes: &BTreeMap<u32, NvnmPayload>,
    groups: Vec<(Vec<VertexKey>, NvnmVertex)>,
) -> (Vec<(Vec<VertexKey>, NvnmVertex)>, usize) {
    let mut accepted = vec![true; groups.len()];
    let mut group_of: HashMap<VertexKey, usize> = HashMap::new();
    let mut touched: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (g, (members, _)) in groups.iter().enumerate() {
        for &key in members {
            group_of.insert(key, g);
            touched.entry(key.0).or_default().push(g);
        }
    }
    loop {
        let mut rejected_now = false;
        for (&mesh_id, _) in &touched {
            let mesh = &meshes[&mesh_id];
            let moved = |v: u16| group_of.get(&(mesh_id, v)).copied().filter(|&g| accepted[g]);
            let at = |v: u16| moved(v).map_or(mesh.vertices[v as usize], |g| groups[g].1);
            let mut reject: Vec<usize> = Vec::new();
            for triangle in &mesh.triangles {
                if !triangle.vertices.iter().any(|&v| moved(v).is_some()) {
                    continue;
                }
                let [a, b, c] = triangle.vertices.map(|v| mesh.vertices[v as usize]);
                let before = cross_z(a, b, c);
                let after = cross_z(at(triangle.vertices[0]), at(triangle.vertices[1]), at(triangle.vertices[2]));
                let broken = if before == 0.0 {
                    after < 0.0
                } else {
                    after.signum() != before.signum() || after.abs() < MIN_CROSS_Z.min(before.abs())
                };
                if broken {
                    reject.extend(triangle.vertices.iter().filter_map(|&v| moved(v)));
                }
            }
            for v in 0..mesh.vertices.len() as u16 {
                let Some(g) = moved(v) else { continue };
                let p = groups[g].1;
                let crowded = (0..mesh.vertices.len() as u16).any(|w| {
                    let q = at(w);
                    w != v && (p.x - q.x).abs() < WELD_CLEARANCE && (p.y - q.y).abs() < WELD_CLEARANCE && (p.z - q.z).abs() < WELD_CLEARANCE
                });
                if crowded {
                    reject.push(g);
                }
            }
            for g in reject {
                if accepted[g] {
                    accepted[g] = false;
                    rejected_now = true;
                }
            }
        }
        if !rejected_now {
            break;
        }
    }
    let rejected = accepted.iter().filter(|a| !**a).count();
    (groups.into_iter().zip(accepted).filter_map(|(g, a)| a.then_some(g)).collect(), rejected)
}

fn cross_z(a: NvnmVertex, b: NvnmVertex, c: NvnmVertex) -> f64 {
    let (abx, aby) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let (acx, acy) = ((c.x - a.x) as f64, (c.y - a.y) as f64);
    abx * acy - aby * acx
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_authoring_core::nvnm::{NvnmEdgeLink, NvnmGrid, NvnmGridCell, NvnmParent, NvnmTriangle};

    const A: u32 = 0x0000_0A00;
    const B: u32 = 0x0000_0B00;

    fn vertex(x: f32, y: f32) -> NvnmVertex {
        NvnmVertex { x, y, z: 0.0 }
    }

    /// `links` are (slot, edge row) of the triangle's external edges.
    fn triangle(vertices: [u16; 3], links: &[(usize, i16)]) -> NvnmTriangle {
        let mut t = NvnmTriangle { vertices, links: [-1; 3], cover_marker: [0; 9], flags: 0x0800 };
        for &(slot, row) in links {
            t.links[slot] = row;
            t.flags |= 1 << slot;
        }
        t.cover_marker[0..4].copy_from_slice(&f32::MAX.to_le_bytes());
        t.cover_marker[5..7].copy_from_slice(&t.flags.to_le_bytes());
        t
    }

    fn row(navmesh: u32, triangle: i16, slot: u8) -> NvnmEdgeLink {
        let mut row = [0u8; 11];
        row[4..8].copy_from_slice(&navmesh.to_le_bytes());
        row[8..10].copy_from_slice(&triangle.to_le_bytes());
        row[10] = slot;
        NvnmEdgeLink { row }
    }

    fn payload(vertices: Vec<NvnmVertex>, triangles: Vec<NvnmTriangle>, edge_links: Vec<NvnmEdgeLink>, grid: NvnmGrid) -> Vec<u8> {
        write_nvnm(&NvnmPayload {
            version: 15,
            flags: 0,
            parent: NvnmParent::Exterior { world: 0x3C, grid_x: 0, grid_y: 0 },
            vertices,
            triangles,
            edge_links,
            door_refs: Vec::new(),
            cover_array: Vec::new(),
            cover_triangle_mappings: Vec::new(),
            waypoints: Vec::new(),
            grid,
        })
    }

    fn finalized_links(converted: &HashMap<u32, Vec<u8>>) -> usize {
        let payloads: Vec<(u32, &[u8])> = converted.iter().map(|(id, b)| (*id, b.as_slice())).collect();
        let snapshots = conv_world::navi::finalize::collect_portal_snapshots(&payloads).unwrap();
        let (finalized, _) = conv_world::navi::finalize::finalize_navmesh_links_with_stats(&snapshots).unwrap();
        finalized.values().map(|f| f.edge_link_count()).sum()
    }

    fn t_junction() -> HashMap<u32, Vec<u8>> {
        let grid = NvnmGrid {
            divisor: 1,
            grid_size_x: 20.0,
            grid_size_y: 20.0,
            bounds_min_x: -10.0,
            bounds_min_y: 0.0,
            bounds_max_x: 10.0,
            bounds_max_y: 10.0,
            cells: vec![NvnmGridCell { triangle_indices: vec![0] }],
            ..NvnmGrid::default()
        };
        let a = payload(vec![vertex(0.0, 0.0), vertex(0.0, 10.0), vertex(-10.0, 5.0)], vec![triangle([0, 1, 2], &[(0, 0)])], vec![row(B, 0, 0)], grid);
        let b = payload(
            vec![vertex(0.5, 0.0), vertex(0.5, 5.0), vertex(0.5, 10.0), vertex(10.0, 0.0), vertex(10.0, 10.0)],
            vec![triangle([1, 0, 3], &[(0, 0)]), triangle([2, 1, 4], &[(0, 1)])],
            vec![row(A, 0, 0), row(A, 0, 0)],
            NvnmGrid::default(),
        );
        HashMap::from([(A, a), (B, b)])
    }

    #[test]
    fn a_triangle_past_the_vertex_list_is_left_alone_instead_of_panicking() {
        let mut converted = t_junction();
        let mut a = parse_nvnm(&converted[&A]).unwrap();
        a.triangles[0].vertices[1] = 7;
        let corrupt = write_nvnm(&a);
        converted.insert(A, corrupt.clone());
        retessellate_borders(&mut converted);
        assert_eq!(converted[&A], corrupt);
    }

    #[test]
    fn t_junction_at_an_offset_border_is_split_snapped_and_linked() {
        let mut converted = t_junction();
        assert_eq!(finalized_links(&converted), 0);

        let report = retessellate_borders(&mut converted);

        assert_eq!(report.facing_pairs, 2);
        assert_eq!(report.pairs_meeting, 2);
        assert_eq!(report.split_vertices, 1);
        assert_eq!(report.rejected_groups, 0);
        assert_eq!(finalized_links(&converted), 4);
        let a = parse_nvnm(&converted[&A]).unwrap();
        assert_eq!(a.vertices.len(), 4);
        assert_eq!(a.vertices[3], vertex(0.25, 5.0));
        assert_eq!(a.vertices[0], vertex(0.25, 0.0));
        assert_eq!(a.triangles.len(), 2);
        assert_eq!([a.triangles[0].vertices, a.triangles[1].vertices], [[0, 3, 2], [3, 1, 2]]);
        assert_eq!([a.triangles[0].links, a.triangles[1].links], [[-1, 1, -1], [-1, -1, 0]]);
        assert!(a.triangles.iter().all(|t| t.flags & EDGE_FLAGS == 0 && t.flags & 0x0800 != 0));
        assert_eq!(a.grid.cells[0].triangle_indices, [0, 1]);
        for t in &a.triangles {
            let [p, q, r] = t.vertices.map(|v| a.vertices[v as usize]);
            assert!(cross_z(p, q, r) > 0.0);
        }
        let b = parse_nvnm(&converted[&B]).unwrap();
        assert_eq!(b.vertices[..3], [vertex(0.25, 0.0), vertex(0.25, 5.0), vertex(0.25, 10.0)]);
        assert_eq!(b.triangles.len(), 2);
    }

    #[test]
    fn a_snap_that_would_flip_a_triangle_is_not_applied() {
        // B's edge lies 20 units inside A's side, so meeting halfway would turn A's thin triangle over.
        let a = payload(vec![vertex(0.0, 0.0), vertex(0.0, 10.0), vertex(-4.0, 5.0)], vec![triangle([0, 1, 2], &[(0, 0)])], vec![row(B, 0, 0)], NvnmGrid::default());
        let b = payload(vec![vertex(-20.0, 0.0), vertex(-20.0, 10.0), vertex(-30.0, 5.0)], vec![triangle([0, 1, 2], &[(0, 0)])], vec![row(A, 0, 0)], NvnmGrid::default());
        let mut converted = HashMap::from([(A, a.clone()), (B, b.clone())]);

        let report = retessellate_borders(&mut converted);

        assert_eq!(report.facing_pairs, 1);
        assert_eq!(report.rejected_groups, 2);
        assert_eq!(report.snapped_groups, 0);
        assert_eq!(report.navmeshes_changed, 0);
        assert_eq!(converted[&A], a);
        assert_eq!(converted[&B], b);
    }
}
