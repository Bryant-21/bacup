//! Oblivion's remastered trees model every leaf and needle with real triangles (one to five million a tree) and their
//! leaf textures have no alpha. FO4 gets the trunk and limbs as simplified geometry, and branch cards for the rest:
//! clumps of the real leaves and twigs rendered into an alpha-tested atlas, placed where the clumps stand.
use std::collections::HashMap;

use nif_core_native::operations::collision::eigenvectors_ascending;

use super::{Mesh, Section};

type V3 = [f32; 3];

pub(super) struct Geometry {
    pub positions: Vec<V3>,
    pub normals: Vec<V3>,
    pub uvs: Vec<[f32; 2]>,
    /// Material slot, then the corners.
    pub triangles: Vec<[u32; 4]>,
}

/// One material slot's converted textures (RGBA8).
pub(super) struct SlotTextures {
    pub base: directxtex_native::DdsRgbaImage,
    pub rmaos: directxtex_native::DdsRgbaImage,
    pub alpha_test: Option<u8>,
}

pub(super) struct Atlas {
    pub size: usize,
    /// Alpha is the covered share of the texel.
    pub base: Vec<u8>,
    pub normal: Vec<u8>,
    pub rmaos: Vec<u8>,
}

pub(super) struct Tree {
    /// The wood sections keep their material slot; the last section draws the cards with slot `slots.len()`.
    pub mesh: Mesh,
    pub atlas: Option<Atlas>,
    /// The whole tree from four sides on two crossed planes, for FO4's distant LOD; it draws slot `slots.len()`.
    pub distant: (Mesh, Atlas),
}

const TILES: usize = 4;
const SUPERSAMPLE: usize = 2;

fn sub(a: V3, b: V3) -> V3 { std::array::from_fn(|i| a[i] - b[i]) }
fn add_scaled(a: V3, b: V3, s: f32) -> V3 { std::array::from_fn(|i| a[i] + b[i] * s) }
fn dot(a: V3, b: V3) -> f32 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
fn cross(a: V3, b: V3) -> V3 { [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]] }
fn normalize(a: V3) -> V3 {
    let length = dot(a, a).sqrt();
    if length > 1e-12 { a.map(|v| v / length) } else { [0.0, 0.0, 1.0] }
}

impl Geometry {
    pub(super) fn parse(bytes: &[u8], vertices: usize, triangles: usize, slots: usize) -> Result<Self, String> {
        let split = vertices.checked_mul(32).filter(|split| triangles.checked_mul(16).and_then(|t| t.checked_add(*split)) == Some(bytes.len()))
            .ok_or("Nanite geometry size does not match its manifest")?;
        let words = |range: &[u8]| -> Vec<[u8; 4]> { range.chunks_exact(4).map(|w| w.try_into().unwrap()).collect() };
        let mut geometry = Self { positions: Vec::with_capacity(vertices), normals: Vec::with_capacity(vertices), uvs: Vec::with_capacity(vertices),
            triangles: Vec::with_capacity(triangles) };
        for vertex in words(&bytes[..split]).chunks_exact(8) {
            let f: [f32; 8] = std::array::from_fn(|i| f32::from_le_bytes(vertex[i]));
            if f.iter().any(|v| !v.is_finite()) { return Err("Nanite geometry has a nonfinite vertex".into()); }
            geometry.positions.push([f[0], f[1], f[2]]);
            geometry.normals.push(normalize([f[3], f[4], f[5]]));
            geometry.uvs.push([f[6], f[7]]);
        }
        for triangle in words(&bytes[split..]).chunks_exact(4) {
            let t: [u32; 4] = std::array::from_fn(|i| u32::from_le_bytes(triangle[i]));
            if t[0] as usize >= slots || t[1..].iter().any(|&i| i as usize >= vertices) { return Err("Nanite geometry has an invalid index".into()); }
            geometry.triangles.push(t);
        }
        if geometry.triangles.is_empty() { return Err("Nanite geometry is empty".into()); }
        Ok(geometry)
    }
}

/// A connected piece of the source mesh: a trunk, a twig or a single leaf.
struct Piece {
    triangles: Vec<u32>,
    centre: V3,
    area: f32,
    diagonal: f32,
}

fn pieces(geometry: &Geometry) -> Vec<Piece> {
    fn root(parents: &mut [u32], mut i: u32) -> u32 {
        while parents[i as usize] != i {
            parents[i as usize] = parents[parents[i as usize] as usize];
            i = parents[i as usize];
        }
        i
    }
    // Clusters repeat the vertices along their borders, so connectivity goes by position.
    let mut ids = HashMap::with_capacity(geometry.positions.len());
    let welded: Vec<u32> = geometry.positions.iter().map(|p| {
        let next = ids.len() as u32;
        *ids.entry(p.map(|v| (v * 100.0).round() as i32)).or_insert(next)
    }).collect();
    let mut parents: Vec<u32> = (0..ids.len() as u32).collect();
    for t in &geometry.triangles {
        for corner in [t[2], t[3]] {
            let (a, b) = (root(&mut parents, welded[t[1] as usize]), root(&mut parents, welded[corner as usize]));
            parents[a.max(b) as usize] = a.min(b);
        }
    }
    let mut order = HashMap::new();
    let mut groups: Vec<Vec<u32>> = Vec::new();
    for (index, t) in geometry.triangles.iter().enumerate() {
        let group = *order.entry((root(&mut parents, welded[t[1] as usize]), t[0])).or_insert(groups.len());
        if group == groups.len() { groups.push(Vec::new()); }
        groups[group].push(index as u32);
    }
    groups.into_iter().map(|triangles| {
        let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        let (mut centre, mut area) = ([0.0; 3], 0.0);
        for &index in &triangles {
            let p = corners(geometry, index);
            let size = dot(cross(sub(p[1], p[0]), sub(p[2], p[0])), cross(sub(p[1], p[0]), sub(p[2], p[0]))).sqrt() / 2.0;
            area += size;
            for corner in p {
                centre = add_scaled(centre, corner, size / 3.0);
                for i in 0..3 { min[i] = min[i].min(corner[i]); max[i] = max[i].max(corner[i]); }
            }
        }
        let centre = if area > 0.0 { centre.map(|v| v / area) } else { std::array::from_fn(|i| (min[i] + max[i]) / 2.0) };
        Piece { triangles, centre, area, diagonal: dot(sub(max, min), sub(max, min)).sqrt() }
    }).collect()
}

fn corners(geometry: &Geometry, triangle: u32) -> [V3; 3] {
    let t = geometry.triangles[triangle as usize];
    [1, 2, 3].map(|i| geometry.positions[t[i] as usize])
}

/// Groups pieces by position (k-means from evenly spread seeds, so the same tree always gives the same clumps).
fn clumps<'a>(pieces: &[&'a Piece], count: usize) -> Vec<Vec<&'a Piece>> {
    let mut ordered = pieces.to_vec();
    let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for piece in pieces { for i in 0..3 { min[i] = min[i].min(piece.centre[i]); max[i] = max[i].max(piece.centre[i]); } }
    let extent = (0..3).map(|i| max[i] - min[i]).fold(1e-3, f32::max);
    ordered.sort_by_cached_key(|piece| {
        let cell: [u64; 3] = std::array::from_fn(|i| ((piece.centre[i] - min[i]) / extent * 1023.0) as u64);
        (0..10).fold(0u64, |key, bit| (0..3).fold(key, |key, axis| key | (cell[axis] >> bit & 1) << (bit * 3 + axis)))
    });
    let count = count.min(ordered.len());
    let mut centres: Vec<V3> = (0..count).map(|i| ordered[(2 * i + 1) * ordered.len() / (2 * count)].centre).collect();
    let mut members = Vec::new();
    for _ in 0..8 {
        members = vec![Vec::new(); count];
        for &piece in &ordered {
            let nearest = (0..count).map(|i| (i, dot(sub(piece.centre, centres[i]), sub(piece.centre, centres[i]))))
                .min_by(|a, b| a.1.total_cmp(&b.1)).unwrap().0;
            members[nearest].push(piece);
        }
        for (centre, members) in centres.iter_mut().zip(&members) {
            if !members.is_empty() { *centre = std::array::from_fn(|i| members.iter().map(|p| p.centre[i]).sum::<f32>() / members.len() as f32); }
        }
    }
    members.retain(|members| !members.is_empty());
    members
}

/// A rectangle in the plane of `right` and `up`, seen from `front`.
struct Card<'a> {
    clump: Vec<&'a Piece>,
    centre: V3,
    right: V3,
    up: V3,
    front: V3,
    half: [f32; 2],
    depth: f32,
    density: f32,
}

/// Two crossed cards per clump: the plane the clump fills most, and the one across it.
fn clump_cards<'a>(geometry: &Geometry, clump: &[&'a Piece], crown: V3) -> Vec<Card<'a>> {
    let points: Vec<V3> = clump.iter().flat_map(|piece| &piece.triangles).flat_map(|&t| corners(geometry, t)).collect();
    let mean: [f64; 3] = std::array::from_fn(|i| points.iter().map(|p| f64::from(p[i])).sum::<f64>() / points.len() as f64);
    let mut covariance = [[0.0; 3]; 3];
    for p in &points { for i in 0..3 { for j in 0..3 { covariance[i][j] += (f64::from(p[i]) - mean[i]) * (f64::from(p[j]) - mean[j]) / points.len() as f64; } } }
    let vectors = eigenvectors_ascending(covariance);
    let axis = |column: usize| normalize(std::array::from_fn(|row| vectors[row][column] as f32));
    let outward = normalize(sub(mean.map(|v| v as f32), crown));
    let facing = |v: V3| if dot(v, outward) < 0.0 { v.map(|c| -c) } else { v };
    let up = facing(axis(2));
    let area: f32 = clump.iter().map(|piece| piece.area).sum();
    [0, 1].map(|column| {
        let front = facing(axis(column));
        let right = cross(up, front);
        // A stray needle must not stretch the card: 1% of the points may fall outside.
        let range = |direction: V3| {
            let mut values: Vec<f32> = points.iter().map(|p| dot(*p, direction)).collect();
            let skip = values.len() / 100;
            let last = values.len() - 1 - skip;
            let low = *values.select_nth_unstable_by(skip, f32::total_cmp).1;
            let high = *values.select_nth_unstable_by(last, f32::total_cmp).1;
            ((low + high) / 2.0, ((high - low) / 2.0).max(0.5))
        };
        let ((x, half_x), (y, half_y), (z, depth)) = (range(right), range(up), range(front));
        Card { clump: clump.to_vec(), centre: add_scaled(add_scaled(right.map(|v| v * x), up, y), front, z), right, up, front,
            half: [half_x, half_y], depth, density: area / (4.0 * half_x * half_y) }
    }).into()
}

#[derive(Clone, Copy)]
struct Texel { depth: f32, base: [f32; 3], normal: [f32; 3], rmaos: [f32; 4] }

fn sample(image: &directxtex_native::DdsRgbaImage, uv: [f32; 2]) -> [u8; 4] {
    let (width, height) = (image.width as usize, image.height as usize);
    let at = |v: f32, size: usize| ((v.rem_euclid(1.0) * size as f32) as usize).min(size - 1);
    let offset = (at(uv[1], height) * width + at(uv[0], width)) * 4;
    image.rgba[offset..offset + 4].try_into().unwrap()
}

fn render(geometry: &Geometry, slots: &[Option<SlotTextures>], card: &Card, size: usize) -> Result<Vec<Option<Texel>>, String> {
    let mut tile = vec![None; size * size];
    for &index in card.clump.iter().flat_map(|piece| &piece.triangles) {
        let t = geometry.triangles[index as usize];
        let textures = slots[t[0] as usize].as_ref().ok_or("Nanite geometry draws a material slot the mesh does not use")?;
        let projected = corners(geometry, index).map(|p| {
            let local = sub(p, card.centre);
            // One transparent texel is kept around every tile.
            let scale = (size as f32 - 2.0 * SUPERSAMPLE as f32) / 2.0;
            [size as f32 / 2.0 + dot(local, card.right) / card.half[0] * scale, size as f32 / 2.0 - dot(local, card.up) / card.half[1] * scale, dot(local, card.front)]
        });
        let [a, b, c] = projected;
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if area.abs() < 1e-9 { continue; }
        let limit = |axis: usize| {
            let low = a[axis].min(b[axis]).min(c[axis]).ceil().max(SUPERSAMPLE as f32);
            let high = a[axis].max(b[axis]).max(c[axis]).floor().min((size - SUPERSAMPLE - 1) as f32);
            (low, high)
        };
        let ((x0, x1), (y0, y1)) = (limit(0), limit(1));
        if x0 > x1 || y0 > y1 { continue; }
        for y in y0 as usize..=y1 as usize { for x in x0 as usize..=x1 as usize {
            let (px, py) = (x as f32, y as f32);
            let w1 = ((px - a[0]) * (c[1] - a[1]) - (py - a[1]) * (c[0] - a[0])) / area;
            let w2 = ((b[0] - a[0]) * (py - a[1]) - (b[1] - a[1]) * (px - a[0])) / area;
            let weights = [1.0 - w1 - w2, w1, w2];
            if weights.iter().any(|&w| w < 0.0) { continue; }
            let mix = |f: &dyn Fn(usize) -> f32| (0..3).map(|i| f(i) * weights[i]).sum::<f32>();
            let depth = mix(&|i| projected[i][2]);
            let texel = &mut tile[y * size + x];
            if texel.as_ref().is_some_and(|t: &Texel| t.depth >= depth) { continue; }
            let uv = [0, 1].map(|k| mix(&|i| geometry.uvs[t[i + 1] as usize][k]));
            let base = sample(&textures.base, uv);
            if textures.alpha_test.is_some_and(|threshold| base[3] < threshold) { continue; }
            let normal: V3 = std::array::from_fn(|k| mix(&|i| geometry.normals[t[i + 1] as usize][k]));
            // Leaves are drawn from both sides, so the visible side's normal faces the viewer.
            let normal = normalize(if dot(normal, card.front) < 0.0 { normal.map(|v| -v) } else { normal });
            let mut rmaos = sample(&textures.rmaos, uv).map(f32::from);
            // Deep leaves stand in the shade of the ones in front.
            rmaos[2] *= 0.75 + 0.25 * (depth / card.depth).clamp(-1.0, 1.0);
            *texel = Some(Texel { depth, base: [0, 1, 2].map(|i| f32::from(base[i])),
                normal: [dot(normal, card.right), -dot(normal, card.up), dot(normal, card.front)], rmaos });
        } }
    }
    Ok(tile)
}

/// Fills uncovered texels with the colour of the nearest covered ones, so filtering never bleeds in black.
fn flood(size: usize, pixels: &mut [[f32; 4]], weights: &[f32]) {
    let mut levels = vec![(size, pixels.iter().zip(weights).map(|(p, w)| (p.map(|v| v * w), *w)).collect::<Vec<_>>())];
    while levels.last().unwrap().0 > 1 {
        let (size, finer) = levels.last().unwrap();
        let half = size / 2;
        let coarser = (0..half * half).map(|i| {
            let (x, y) = (i % half * 2, i / half * 2);
            [0, 1, *size, size + 1].iter().fold(([0.0; 4], 0.0), |sum, offset| {
                let (color, weight) = finer[y * size + x + offset];
                (std::array::from_fn(|c| sum.0[c] + color[c]), sum.1 + weight)
            })
        }).collect();
        levels.push((half, coarser));
    }
    for (index, pixel) in pixels.iter_mut().enumerate() {
        if weights[index] > 0.0 { continue; }
        if let Some((color, weight)) = levels.iter().enumerate().map(|(level, (width, texels))| texels[((index / size) >> level) * width + ((index % size) >> level)])
            .find(|(_, weight)| *weight > 0.0) {
            *pixel = color.map(|v| v / weight);
        }
    }
}

fn bake(geometry: &Geometry, slots: &[Option<SlotTextures>], tiles: &[&Card], columns: usize, size: usize) -> Result<Atlas, String> {
    let tile_size = size / columns;
    let mut coverage = vec![0.0; size * size];
    let [mut base, mut normal, mut rmaos] = [0; 3].map(|_| vec![[0.0f32; 4]; size * size]);
    for (index, card) in tiles.iter().enumerate() {
        let fine = render(geometry, slots, card, tile_size * SUPERSAMPLE)?;
        for y in 0..tile_size { for x in 0..tile_size {
            let target = (index / columns * tile_size + y) * size + index % columns * tile_size + x;
            let covered: Vec<&Texel> = (0..SUPERSAMPLE * SUPERSAMPLE)
                .filter_map(|s| fine[(y * SUPERSAMPLE + s / SUPERSAMPLE) * tile_size * SUPERSAMPLE + x * SUPERSAMPLE + s % SUPERSAMPLE].as_ref()).collect();
            if covered.is_empty() { continue; }
            coverage[target] = covered.len() as f32 / (SUPERSAMPLE * SUPERSAMPLE) as f32;
            let mean = |f: &dyn Fn(&Texel) -> f32| covered.iter().map(|t| f(t)).sum::<f32>() / covered.len() as f32;
            let n = normalize(std::array::from_fn(|c| mean(&|t| t.normal[c])));
            base[target] = std::array::from_fn(|c| if c < 3 { mean(&|t| t.base[c]) } else { 255.0 });
            normal[target] = [(n[0] + 1.0) * 127.5, (n[1] + 1.0) * 127.5, 255.0, 255.0];
            rmaos[target] = std::array::from_fn(|c| mean(&|t| t.rmaos[c]));
        } }
    }
    let bytes = |mut pixels: Vec<[f32; 4]>| {
        flood(size, &mut pixels, &coverage);
        pixels.iter().flatten().map(|v| v.round().clamp(0.0, 255.0) as u8).collect::<Vec<u8>>()
    };
    let (mut base, normal, rmaos) = (bytes(base), bytes(normal), bytes(rmaos));
    for (pixel, covered) in base.chunks_exact_mut(4).zip(&coverage) { pixel[3] = (covered * 255.0).round() as u8; }
    Ok(Atlas { size, base, normal, rmaos })
}

fn simplified(geometry: &Geometry, triangles: &[u32], target: usize) -> Buffers {
    let mut ids = HashMap::new();
    let mut smooth = HashMap::<[u32; 3], V3>::new();
    let (mut positions, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new());
    for &triangle in triangles {
        for &corner in &geometry.triangles[triangle as usize][1..] {
            let (position, uv) = (geometry.positions[corner as usize], geometry.uvs[corner as usize]);
            let key = position.map(f32::to_bits);
            let next = ids.len() as u32;
            // Each cluster rounds its own UVs; a finer comparison would leave a seam around every cluster.
            let index = *ids.entry((key, uv.map(|v| (v * 512.0).round() as i32))).or_insert_with(|| { positions.push(position); uvs.push(uv); next });
            let normal = smooth.entry(key).or_insert([0.0; 3]);
            *normal = add_scaled(*normal, geometry.normals[corner as usize], 1.0);
            indices.push(index);
        }
    }
    let adapter = meshopt::VertexDataAdapter::new(meshopt::typed_to_bytes(&positions), 12, 0).expect("packed positions");
    let indices = if indices.len() / 3 > target { meshopt::simplify(&indices, &adapter, target * 3, 0.05, meshopt::SimplifyOptions::None, None) } else { indices };
    let normals = positions.iter().map(|p| normalize(smooth[&p.map(f32::to_bits)])).collect();
    (positions, normals, uvs, indices)
}

/// Quads of `cards`, each with its atlas tile and whether that is mirrored; `normal` shades a corner.
fn card_geometry<'a>(cards: impl Iterator<Item = (&'a Card<'a>, usize, bool)>, columns: usize, winding: f32, normal: &dyn Fn(V3, &Card) -> V3) -> Buffers {
    let (mut positions, mut normals, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (card, tile, mirrored) in cards {
        let first = positions.len() as u32;
        for (x, y) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let position = add_scaled(add_scaled(card.centre, card.right, x * card.half[0]), card.up, y * card.half[1]);
            normals.push(normal(position, card));
            positions.push(position);
            let u = if mirrored { -x } else { x };
            uvs.push([((tile % columns) as f32 + (u + 1.0) / 2.0) / columns as f32, ((tile / columns) as f32 + (1.0 - y) / 2.0) / columns as f32]);
        }
        // Every card has right x up along its front, so only the source's own winding decides.
        indices.extend(if winding > 0.0 { [0, 1, 2, 0, 2, 3] } else { [0, 2, 1, 0, 3, 2] }.map(|i| first + i));
    }
    (positions, normals, uvs, indices)
}

fn distant(geometry: &Geometry, slots: &[Option<SlotTextures>], pieces: &[Piece], min: V3, max: V3, winding: f32) -> Result<(Mesh, Atlas), String> {
    let middle: V3 = std::array::from_fn(|i| (min[i] + max[i]) / 2.0);
    // The planes cross at the foot of the trunk, or a leaning tree would show two trunks.
    let foot: Vec<&V3> = geometry.positions.iter().filter(|p| p[2] <= min[2] + (max[2] - min[2]) * 0.05).collect();
    let foot: V3 = std::array::from_fn(|i| foot.iter().map(|p| p[i]).sum::<f32>() / foot.len() as f32);
    let up = [0.0, 0.0, 1.0];
    let cards = [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0]].map(|front| {
        let right = cross(up, front);
        let half = |axis: V3| ((0..3).map(|i| (max[i] - min[i]) * axis[i].abs()).sum::<f32>() / 2.0).max(0.5);
        let centre = add_scaled(middle, front, dot(sub(foot, middle), front));
        Card { clump: pieces.iter().collect(), centre, right, up, front, half: [half(right), half(up)], depth: half(front), density: 1.0 }
    });
    let atlas = bake(geometry, slots, &cards.each_ref(), 2, 512)?;
    let mut mesh = empty_mesh();
    add_section(&mut mesh, slots.len(), card_geometry(cards.iter().enumerate().map(|(tile, card)| (card, tile, false)), 2, winding,
        &|_, card| normalize(add_scaled(card.front, up, 1.0))));
    Ok((mesh, atlas))
}

/// Positions, normals, UVs and indices.
type Buffers = (Vec<V3>, Vec<V3>, Vec<[f32; 2]>, Vec<u32>);

fn empty_mesh() -> Mesh {
    Mesh { coordinate_space: "unreal-local".into(), positions: vec![], normals: vec![], uv_sets: vec![vec![]], vertex_colors: vec![], indices: vec![], sections: vec![] }
}

fn add_section(mesh: &mut Mesh, slot: usize, (positions, normals, uvs, indices): Buffers) {
    if indices.is_empty() { return; }
    let first = mesh.positions.len() as u32;
    mesh.sections.push(Section { material_index: slot, first_index: mesh.indices.len(), num_triangles: indices.len() / 3 });
    mesh.positions.extend(positions);
    mesh.normals.extend(normals);
    mesh.uv_sets[0].extend(uvs);
    mesh.indices.extend(indices.iter().map(|i| i + first));
}

/// `metres`: the length of one metre in the geometry's units.
pub(super) fn build(geometry: &Geometry, slots: &[Option<SlotTextures>], metres: f32) -> Result<Tree, String> {
    let mut mesh = empty_mesh();
    let mut pieces = pieces(geometry);
    pieces.sort_by(|a, b| b.diagonal.total_cmp(&a.diagonal));
    let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for p in &geometry.positions { for i in 0..3 { min[i] = min[i].min(p[i]); max[i] = max[i].max(p[i]); } }
    let diagonal = dot(sub(max, min), sub(max, min)).sqrt();
    let size = diagonal / metres;
    // A limb shorter than a tenth of the tree is as small as a clump of leaves, so the cards draw it.
    let wood_count = pieces.iter().take(160).take_while(|piece| piece.diagonal > diagonal * 0.1).count();
    let (wood, foliage) = pieces.split_at(wood_count);
    let wood_triangles: usize = wood.iter().map(|piece| piece.triangles.len()).sum();
    let wood_budget = (400.0 + size * 100.0).min(2200.0);
    // The cards must wind like the source's own triangles.
    let winding: f32 = geometry.triangles.iter().take(50_000).map(|t| {
        let [a, b, c] = [1, 2, 3].map(|i| geometry.positions[t[i] as usize]);
        dot(cross(sub(b, a), sub(c, a)), geometry.normals[t[1] as usize]).signum()
    }).sum();
    let distant = distant(geometry, slots, &pieces, min, max, winding)?;
    for slot in 0..slots.len() {
        let triangles: Vec<u32> = wood.iter().flat_map(|piece| &piece.triangles).copied().filter(|&t| geometry.triangles[t as usize][0] as usize == slot).collect();
        if triangles.is_empty() { continue; }
        let target = (wood_budget * triangles.len() as f32 / wood_triangles as f32).ceil() as usize;
        add_section(&mut mesh, slot, simplified(geometry, &triangles, target));
    }
    let foliage: Vec<&Piece> = foliage.iter().filter(|piece| piece.area > 0.0).collect();
    if foliage.is_empty() { return Ok(Tree { mesh, atlas: None, distant }); }
    let total: f32 = foliage.iter().map(|piece| piece.area).sum();
    let crown: V3 = std::array::from_fn(|i| foliage.iter().map(|piece| piece.centre[i] * piece.area).sum::<f32>() / total);
    let count = (20.0 + size * 24.0).min(560.0) as usize;
    let cards: Vec<Card> = clumps(&foliage, count).iter().flat_map(|clump| clump_cards(geometry, clump, crown)).collect();
    // The atlas holds clumps from sparse to dense; every card borrows the tile most like its own clump.
    let mut by_density: Vec<&Card> = cards.iter().collect();
    by_density.sort_by(|a, b| a.density.total_cmp(&b.density));
    let unlike = |card: &Card, tile: &Card| (0..2).map(|i| (card.half[i] / tile.half[i]).ln().abs()).sum::<f32>() + (card.density / tile.density).ln().abs();
    let nearest = |card: &Card, tiles: &[&Card]| (0..tiles.len()).map(|i| (i, unlike(card, tiles[i]))).min_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    const TYPICAL: usize = TILES * TILES - 4;
    let mut tiles: Vec<&Card> = (0..TYPICAL).map(|i| by_density[(2 * i + 1) * by_density.len() / (2 * TYPICAL)]).collect();
    // The last tiles go to the clumps the others fit worst, whose leaves would otherwise be stretched.
    while tiles.len() < TILES * TILES {
        tiles.push(cards.iter().max_by(|a, b| nearest(a, &tiles).1.total_cmp(&nearest(b, &tiles).1)).unwrap());
    }
    let atlas = bake(geometry, slots, &tiles, TILES, if size > 5.0 { 2048 } else { 1024 })?;
    let placed = cards.iter().enumerate().map(|(number, card)| (card, nearest(card, &tiles).0, number % 4 >= 2));
    // Leaning the normals away from the crown's middle shades the cards as one round crown.
    add_section(&mut mesh, slots.len(), card_geometry(placed, TILES, winding, &|position, card| normalize(add_scaled(normalize(sub(position, crown)), card.front, 0.6))));
    Ok(Tree { mesh, atlas: Some(atlas), distant })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(rgba: [u8; 4]) -> directxtex_native::DdsRgbaImage {
        directxtex_native::DdsRgbaImage { width: 1, height: 1, rgba: rgba.to_vec(), dxgi_format: 0 }
    }

    fn tree(leaves: usize) -> Geometry {
        let mut g = Geometry { positions: vec![], normals: vec![], uvs: vec![], triangles: vec![] };
        let mut add = |slot: u32, points: [V3; 3]| {
            let first = g.positions.len() as u32;
            let normal = normalize(cross(sub(points[1], points[0]), sub(points[2], points[0])));
            for p in points { g.positions.push(p); g.normals.push(normal); g.uvs.push([0.5; 2]); }
            g.triangles.push([slot, first, first + 1, first + 2]);
        };
        add(0, [[0.0, 0.0, 0.0], [30.0, 0.0, 0.0], [0.0, 0.0, 1000.0]]);
        for i in 0..leaves {
            let angle = i as f32 * 2.4;
            let (x, y, z) = (angle.cos() * 200.0, angle.sin() * 200.0, 600.0 + (i % 50) as f32 * 10.0);
            add(1, [[x, y, z], [x + 10.0, y, z], [x, y + 7.0, z + 10.0]]);
        }
        g
    }

    #[test]
    fn wood_stays_geometry_and_leaves_become_alpha_tested_cards() {
        let slots = [[90, 60, 30, 255], [20, 200, 20, 255]].map(|base| Some(SlotTextures { base: image(base), rmaos: image([200, 0, 255, 10]), alpha_test: None }));
        let built = build(&tree(2000), &slots, 100.0).unwrap();
        assert_eq!(built.mesh.sections.iter().map(|s| s.material_index).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(built.mesh.sections[0].num_triangles, 1);
        let (far, far_atlas) = &built.distant;
        assert_eq!((far.sections.len(), far.sections[0].num_triangles, far.sections[0].material_index), (1, 8, 2));
        assert!(far_atlas.base.chunks_exact(4).any(|p| p[..3] == [90, 60, 30] && p[3] == 255), "the distant tree shows its trunk");
        let cards = &built.mesh.sections[1];
        assert!(cards.num_triangles < 2000 && cards.num_triangles % 4 == 0, "{}", cards.num_triangles);
        for index in cards.first_index..cards.first_index + cards.num_triangles * 3 {
            let p = built.mesh.positions[built.mesh.indices[index] as usize];
            assert!(p[2] > 500.0 && p[2] < 1200.0 && p[0].abs() < 350.0, "a card strays from the leaves: {p:?}");
        }
        for t in built.mesh.indices[cards.first_index..].chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|i| built.mesh.positions[t[i] as usize]);
            assert!(dot(cross(sub(b, a), sub(c, a)), built.mesh.normals[t[0] as usize]) > -1e-3, "a card winds against its normal");
        }
        let atlas = built.atlas.unwrap();
        assert!(atlas.base.chunks_exact(4).all(|p| p[..3] == [20, 200, 20]), "uncovered texels take the leaf colour");
        let covered = atlas.base.chunks_exact(4).filter(|p| p[3] > 0).count() as f32 / (atlas.size * atlas.size) as f32;
        assert!((0.005..0.9).contains(&covered), "{covered}");
    }

    #[test]
    fn geometry_must_match_its_manifest() {
        let mut bytes = vec![0u8; 3 * 32 + 16];
        assert!(Geometry::parse(&bytes, 3, 1, 1).is_ok());
        assert!(Geometry::parse(&bytes, 3, 2, 1).is_err());
        bytes[3 * 32] = 1;
        assert!(Geometry::parse(&bytes, 3, 1, 1).is_err(), "slot 1 of 1");
    }
}
