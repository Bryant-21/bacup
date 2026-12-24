//! Static solid and porous voxels (`solid`, `porous`): 1 m (70 u) voxels in 8³-voxel bricks, grouped in tiles of 8³
//! bricks. Bit numbering is x + 8(y + 8z) at both levels.

use crate::scene::{Model, Placed};
use previs_native::scene::{Geometry, INSTANCE_OCCLUDER, Instance};
use previs_native::umbra_solve::{Occupancy, SolveParams};
use rayon::prelude::*;
use std::collections::BTreeMap;

pub const VOXEL: f32 = 70.0;
/// 512 voxel bits of a brick: word z holds the 8 x 8 slice z, byte y of it the 8 voxels along x.
pub type Brick = [u64; 8];
/// Bricks by brick coordinate (voxel >> 3), keyed (z, y, x) so iteration runs x fastest.
pub type Bricks = BTreeMap<[i32; 3], Brick>;

/// An occupancy in voxel units: the world is scaled by 1 / 70 so the lattice is 1.0, which the GPU rasterizer takes
/// (it needs a power-of-two voxel); voxel v covers [70 v, 70 (v + 1)) u.
pub fn occupancy() -> Occupancy {
    let params = SolveParams { voxel_size: 1.0, block_size: 8.0, ..SolveParams::default() };
    let mut occupancy = Occupancy::new(&params, None);
    occupancy.use_gpu();
    occupancy
}

pub fn geometry(model: &Model) -> Vec<Geometry> {
    model.shapes.iter().map(|s| Geometry { vertices: s.vertices.clone(), triangles: s.triangles.clone() }).collect()
}

pub fn add(occupancy: &mut Occupancy, placed: &Placed, shapes: &[Geometry]) {
    let r = &placed.rotation;
    let k = placed.scale / VOXEL;
    let transform: [f32; 12] = std::array::from_fn(|i| {
        let (row, col) = (i / 4, i % 4);
        if col == 3 { placed.position[row] / VOXEL } else { r[row][col] * k }
    });
    let instance = Instance { object_id: 0, model_index: 0, transform, flags: INSTANCE_OCCLUDER, vector: [0.0, 0.0, -1.0], bounds: [0.0; 6] };
    for shape in shapes {
        occupancy.add_instance(&instance, shape);
    }
}

pub fn merge(bricks: &mut Bricks, mut occupancy: Occupancy) {
    occupancy.seal();
    for v in occupancy.voxels().0 {
        let brick = bricks.entry([v[2] >> 3, v[1] >> 3, v[0] >> 3]).or_insert([0; 8]);
        let local = v.map(|c| (c & 7) as u32);
        brick[local[2] as usize] |= 1 << (local[0] + 8 * local[1]);
    }
}

/// Tile edge in voxels, and the apron around a tile the seal's region adds on each side.
const TILE: i32 = 64;
const APRON: i32 = 32;
const REGION: usize = (TILE + 2 * APRON) as usize;

/// The seal: empty voxels enclosed on all six sides, so that no 6-connected empty path leads out of the tile's region
/// (the tile plus 32 voxels on each side), turn solid. `ground_top(vx, vy)` is the highest voxel z that reads as ground
/// (solid, not stored) in that column. Returns the number of voxels added.
pub fn seal(bricks: &mut Bricks, ground_top: impl Fn(i32, i32) -> i32 + Sync) -> u64 {
    let mut tiles: Vec<[i32; 3]> = bricks.keys().map(|b| b.map(|c| c >> 3)).collect();
    tiles.dedup();
    tiles.sort_unstable();
    tiles.dedup();
    let source: &Bricks = bricks;
    let filled: Vec<Vec<([i32; 3], Brick)>> = tiles.par_iter().map(|&[tz, ty, tx]| seal_tile(source, [tx, ty, tz], &ground_top)).collect();
    let mut added = 0;
    for (key, bits) in filled.into_iter().flatten() {
        let brick = bricks.entry(key).or_insert([0; 8]);
        for (word, b) in brick.iter_mut().zip(bits) {
            added += u64::from((b & !*word).count_ones());
            *word |= b;
        }
    }
    added
}

fn seal_tile(bricks: &Bricks, tile: [i32; 3], ground_top: &(impl Fn(i32, i32) -> i32 + Sync)) -> Vec<([i32; 3], Brick)> {
    let origin = tile.map(|t| t * TILE - APRON);
    // Rows along x, indexed [z][y]: bit i is voxel origin.x + i.
    let mut solid = vec![0u128; REGION * REGION];
    let brick_lo = origin.map(|o| o >> 3);
    let per_axis = (REGION / 8) as i32;
    for bz in 0..per_axis {
        for by in 0..per_axis {
            for bx in 0..per_axis {
                let Some(brick) = bricks.get(&[brick_lo[2] + bz, brick_lo[1] + by, brick_lo[0] + bx]) else { continue };
                for (lz, word) in brick.iter().enumerate() {
                    for ly in 0..8 {
                        let byte = (word >> (8 * ly)) & 0xFF;
                        if byte != 0 {
                            let (z, y) = (bz as usize * 8 + lz, by as usize * 8 + ly);
                            solid[z * REGION + y] |= u128::from(byte) << (bx * 8);
                        }
                    }
                }
            }
        }
    }
    let mut ground = vec![0u128; REGION * REGION];
    for y in 0..REGION {
        for x in 0..REGION {
            let top = ground_top(origin[0] + x as i32, origin[1] + y as i32) - origin[2];
            for z in 0..=top.min(REGION as i32 - 1) {
                ground[z as usize * REGION + y] |= 1 << x;
            }
        }
    }
    let empty: Vec<u128> = solid.iter().zip(&ground).map(|(s, g)| !(s | g)).collect();
    let outside = flood_outside(&empty);
    let inner = |i: usize| (APRON as usize..(APRON + TILE) as usize).contains(&i);
    let inner_x: u128 = ((1u128 << TILE) - 1) << APRON;
    let mut out: BTreeMap<[i32; 3], Brick> = BTreeMap::new();
    for z in (0..REGION).filter(|&z| inner(z)) {
        for y in (0..REGION).filter(|&y| inner(y)) {
            let pocket = empty[z * REGION + y] & !outside[z * REGION + y] & inner_x;
            if pocket == 0 {
                continue;
            }
            let (vz, vy) = (origin[2] + z as i32, origin[1] + y as i32);
            for bx in (APRON / 8)..((APRON + TILE) / 8) {
                let byte = ((pocket >> (bx * 8)) & 0xFF) as u64;
                if byte != 0 {
                    let vx = origin[0] + bx * 8;
                    let brick = out.entry([vz >> 3, vy >> 3, vx >> 3]).or_insert([0; 8]);
                    brick[(vz & 7) as usize] |= byte << (8 * (vy & 7));
                }
            }
        }
    }
    out.into_iter().collect()
}

/// Empty voxels reachable from the region's faces through empty voxels (6-connected).
fn flood_outside(empty: &[u128]) -> Vec<u128> {
    let n = REGION;
    let edge = 1u128 | 1u128 << (n - 1);
    let mut out: Vec<u128> = (0..n * n)
        .map(|i| {
            let (z, y) = (i / n, i % n);
            if z == 0 || y == 0 || z == n - 1 || y == n - 1 { empty[i] } else { empty[i] & edge }
        })
        .collect();
    loop {
        let mut changed = false;
        // Forward then backward sweeps over (z, y): each row takes its neighbours' latest state.
        for pass in 0..2 {
            for k in 0..n * n {
                let i = if pass == 0 { k } else { n * n - 1 - k };
                let (z, y) = (i / n, i % n);
                let mut seed = out[i];
                if z > 0 {
                    seed |= out[i - n];
                }
                if z + 1 < n {
                    seed |= out[i + n];
                }
                if y > 0 {
                    seed |= out[i - 1];
                }
                if y + 1 < n {
                    seed |= out[i + 1];
                }
                let row = spread(seed & empty[i], empty[i]);
                if row != out[i] {
                    out[i] = row;
                    changed = true;
                }
            }
        }
        if !changed {
            return out;
        }
    }
}

/// Every bit of `open` connected along the row to a bit of `seed` (a subset of `open`).
fn spread(seed: u128, open: u128) -> u128 {
    let (mut up, mut down) = (seed, seed);
    let (mut pu, mut pd) = (open & open << 1, open & open >> 1);
    let mut k = 1;
    while k < 128 {
        up |= (up << k) & pu;
        down |= (down >> k) & pd;
        pu &= pu << k;
        pd &= pd >> k;
        k <<= 1;
    }
    up | down
}

/// Clears porous voxels that are solid (solid wins); drops bricks left empty.
pub fn clear_solid(porous: &mut Bricks, solid: &Bricks) {
    porous.retain(|key, brick| {
        if let Some(s) = solid.get(key) {
            for (p, s) in brick.iter_mut().zip(s) {
                *p &= !s;
            }
        }
        brick.iter().any(|&w| w != 0)
    });
}

pub fn payload(bricks: &Bricks) -> (Vec<u8>, u32, u32) {
    // Tiles keyed (z, y, x); bricks inside a tile in mask-bit order, which (z, y, x) iteration gives.
    let mut tiles: BTreeMap<[i32; 3], (Brick, Vec<&Brick>)> = BTreeMap::new();
    for (key, brick) in bricks {
        if brick.iter().all(|&w| w == 0) {
            continue;
        }
        let tile = tiles.entry(key.map(|c| c >> 3)).or_default();
        let local = key.map(|c| (c & 7) as u32);
        tile.0[local[0] as usize] |= 1 << (local[2] + 8 * local[1]);
        tile.1.push(brick);
    }
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    for &[z, y, x] in tiles.keys() {
        for (a, v) in [x, y, z].into_iter().enumerate() {
            lo[a] = lo[a].min(v);
            hi[a] = hi[a].max(v);
        }
    }
    if tiles.is_empty() {
        (lo, hi) = ([0; 3], [-1; 3]);
    }
    let size: [i32; 3] = std::array::from_fn(|a| hi[a] - lo[a] + 1);
    let mut grid = vec![0u32; size.iter().map(|&s| s as usize).product()];
    let mut records = Vec::with_capacity(tiles.len() * 17);
    let mut brick_words = Vec::new();
    for (index, (&[z, y, x], (mask, list))) in tiles.iter().enumerate() {
        let at = [x - lo[0], y - lo[1], z - lo[2]].map(|c| c as usize);
        grid[at[0] + size[0] as usize * (at[1] + size[1] as usize * at[2])] = index as u32 + 1;
        records.extend(mask.iter().flat_map(|w| [*w as u32, (*w >> 32) as u32]));
        records.push((brick_words.len() / 16) as u32);
        brick_words.extend(list.iter().flat_map(|b| b.iter().flat_map(|w| [*w as u32, (*w >> 32) as u32])));
    }
    let (tile_count, brick_count) = (tiles.len() as u32, (brick_words.len() / 16) as u32);
    let mut out = Vec::with_capacity(36 + (grid.len() + records.len() + brick_words.len()) * 4);
    out.extend(tile_count.to_le_bytes());
    out.extend(brick_count.to_le_bytes());
    out.extend(VOXEL.to_le_bytes());
    for v in lo.iter().chain(&size) {
        out.extend(v.to_le_bytes());
    }
    for w in grid.iter().chain(&records).chain(&brick_words) {
        out.extend(w.to_le_bytes());
    }
    (out, tile_count, brick_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lookup over a payload: None = unknown (outside the grid), else solid.
    fn lookup(payload: &[u8], v: [i32; 3]) -> Option<bool> {
        let word = |i: usize| u32::from_le_bytes(payload[i * 4..i * 4 + 4].try_into().unwrap());
        let int = |i: usize| word(i) as i32;
        let (tiles, origin, size) = (word(0) as usize, [int(3), int(4), int(5)], [int(6), int(7), int(8)]);
        let cells = (size[0] * size[1] * size[2]) as usize;
        let b = v.map(|c| c >> 3);
        let t: [i32; 3] = std::array::from_fn(|a| (b[a] >> 3) - origin[a]);
        if (0..3).any(|a| t[a] < 0 || t[a] >= size[a]) {
            return None;
        }
        let record = word(9 + (t[0] + size[0] * (t[1] + size[1] * t[2])) as usize) as usize;
        if record == 0 {
            return Some(false);
        }
        let r = 9 + cells + (record - 1) * 17;
        let bit = ((b[0] & 7) + 8 * ((b[1] & 7) + 8 * (b[2] & 7))) as usize;
        if word(r + bit / 32) >> (bit % 32) & 1 == 0 {
            return Some(false);
        }
        let below: u32 = (0..bit / 32).map(|k| word(r + k).count_ones()).sum::<u32>() + (word(r + bit / 32) & ((1u32 << (bit % 32)) - 1)).count_ones();
        let brick = 9 + cells + tiles * 17 + (word(r + 16) + below) as usize * 16;
        let vbit = ((v[0] & 7) + 8 * ((v[1] & 7) + 8 * (v[2] & 7))) as usize;
        Some(word(brick + vbit / 32) >> (vbit % 32) & 1 != 0)
    }

    /// A box from `lo` to `hi` (u), outward-wound, without its top and/or bottom face when asked.
    fn cube(lo: [f32; 3], hi: [f32; 3], top: bool, bottom: bool) -> Geometry {
        let vertices: Vec<[f32; 3]> =
            (0..8).map(|i| [if i & 1 == 0 { lo[0] } else { hi[0] }, if i & 2 == 0 { lo[1] } else { hi[1] }, if i & 4 == 0 { lo[2] } else { hi[2] }]).collect();
        let mut faces = vec![[0, 1, 3, 2], [0, 4, 5, 1], [1, 5, 7, 3], [3, 7, 6, 2], [2, 6, 4, 0]];
        faces[0] = [0, 2, 3, 1];
        let mut quads: Vec<[u32; 4]> = faces[1..].to_vec();
        if bottom {
            quads.push(faces[0]);
        }
        if top {
            quads.push([4, 5, 7, 6]);
        }
        Geometry { vertices, triangles: quads.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]).collect() }
    }

    fn bake(shape: &Geometry, ground: i32) -> Bricks {
        let placed = Placed { model: 0, angles: [0.0; 3], rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], scale: 1.0, position: [0.0; 3] };
        let mut occupancy = occupancy();
        add(&mut occupancy, &placed, std::slice::from_ref(shape));
        let mut bricks = Bricks::new();
        merge(&mut bricks, occupancy);
        seal(&mut bricks, |_, _| ground);
        bricks
    }

    #[test]
    fn a_closed_box_seals_and_the_lookup_reads_it_at_negative_coordinates() {
        let bricks = bake(&cube([-1400.0, -700.0, -350.0], [-700.0, 0.0, 350.0], true, true), i32::MIN);
        let (payload, tiles, count) = payload(&bricks);
        assert!(tiles >= 1 && count >= 1);
        assert_eq!(lookup(&payload, [-15, -5, 0]), Some(true), "inside the box: sealed");
        assert_eq!(lookup(&payload, [-20, -10, 4]), Some(true), "on its surface");
        assert_eq!(lookup(&payload, [-25, -5, 0]), Some(false), "beside it");
        assert_eq!(lookup(&payload, [600, 0, 0]), None, "outside the grid: unknown");
        assert_eq!(payload, super::payload(&bake(&cube([-1400.0, -700.0, -350.0], [-700.0, 0.0, 350.0], true, true), i32::MIN)).0);
    }

    #[test]
    fn an_open_box_stays_hollow_unless_the_ground_closes_it() {
        let open = bake(&cube([0.0, 0.0, 0.0], [700.0, 700.0, 700.0], false, false), i32::MIN);
        assert_eq!(lookup(&payload(&open).0, [5, 5, 5]), Some(false), "no lid and no floor: open");
        let lidded = bake(&cube([0.0, 0.0, 0.0], [700.0, 700.0, 700.0], true, false), i32::MIN);
        assert_eq!(lookup(&payload(&lidded).0, [5, 5, 5]), Some(false), "open at the bottom, no ground");
        let grounded = bake(&cube([0.0, 0.0, 0.0], [700.0, 700.0, 700.0], true, false), 0);
        assert_eq!(lookup(&payload(&grounded).0, [5, 5, 5]), Some(true), "the ground closes it");
        assert_eq!(lookup(&payload(&grounded).0, [5, 5, 0]), Some(false), "a ground voxel reads solid through the ground rule, not the bake");
        assert_eq!(lookup(&payload(&grounded).0, [20, 5, -1]), Some(false), "ground voxels are never stored");
    }

    #[test]
    fn porous_voxels_under_solid_ones_are_cleared() {
        let solid = bake(&cube([0.0, 0.0, 0.0], [700.0, 700.0, 700.0], true, true), i32::MIN);
        let mut porous = bake(&cube([350.0, 350.0, 350.0], [1050.0, 1050.0, 1050.0], true, true), i32::MIN);
        clear_solid(&mut porous, &solid);
        let p = payload(&porous).0;
        assert_eq!(lookup(&p, [5, 5, 5]), Some(false), "solid wins");
        assert_eq!(lookup(&p, [14, 14, 14]), Some(true));
    }
}
