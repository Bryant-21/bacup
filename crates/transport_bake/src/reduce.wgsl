// Folds one batch of G-buffer views: the per-sample half of SurfelGrid::AddSample and
// ProbeLinkAccumulator::AddSurfelSample / AddSkySample. One workgroup is a 16x16 tile of one view; it sorts its
// samples by surfel cell, sums every run, and adds each run into the bake's surfel table (`grid`) and its probe's
// link table (`links`), plus the tile's octant totals. The tables key cells packed into 31 bits relative to a base
// and sum 64-bit fixed point through u32 atomics with carry: integer sums do not depend on the order the GPU adds
// them in, so the result is deterministic. A run whose cell does not fit a table (outside the packed range, or a
// full table) becomes an entry the CPU folds instead. `compact_links` lists each probe's occupied link slots.

const CELL: f32 = 70.0;
const TILES_X: u32 = 16u;
const TILES_PER_VIEW: u32 = 144u;
const INVALID: i32 = 0x7fffffff;
const KIND_SKY: u32 = 8u;
const KIND_SURFEL: u32 = 16u;
const NONE: u32 = 0xffffffffu;
// Words per table slot. grid: key, samples, position xyz, normal xyz, albedo rgb (64-bit lo/hi each).
// links: key, weight, direction xyz (64-bit lo/hi each).
const GRID_STRIDE: u32 = 20u;
const LINK_STRIDE: u32 = 9u;
// Fixed-point scales, powers of two so the f32 products are exact; a run sums at most 256 samples.
const POSITION_SCALE: f32 = 65536.0;
const NORMAL_SCALE: f32 = 4194304.0;
const LINK_SCALE: f32 = 137438953472.0;
const MAX_CELLS: u32 = 221184u;

struct Slot {
    dir: vec3<f32>,
    solid_angle: f32,
}

struct View {
    eye: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    forward: vec4<f32>,
}

struct TileStats {
    // Per octant: sky solid angle, surfel solid angle, distance x solid angle, distance^2 x solid angle.
    octant: array<vec4<f32>, 8>,
    // accepted, rejected, sky samples, entry count.
    counts: vec4<u32>,
    // x: first entry.
    base: vec4<u32>,
}

struct Entry {
    // x, y, z, facing.
    key: vec4<i32>,
    // Summed albedo bytes r, g, b and the sample count.
    albedo_samples: vec4<u32>,
    // Positions relative to the cell origin, summed.
    position: vec4<f32>,
    normal: vec4<f32>,
    // Link weight (solid angle) and direction x solid angle of the facing-free cell; zero unless the first entry
    // of that cell in the tile.
    link: vec4<f32>,
}

@group(0) @binding(0) var positions: texture_2d_array<f32>;
@group(0) @binding(1) var albedos: texture_2d_array<f32>;
@group(0) @binding(2) var normals: texture_2d_array<f32>;
@group(0) @binding(3) var<storage, read> slots: array<Slot>;
@group(0) @binding(4) var<storage, read> views: array<View>;
@group(0) @binding(5) var<storage, read_write> stats: array<TileStats>;
@group(0) @binding(6) var<storage, read_write> entries: array<Entry>;
@group(0) @binding(7) var<storage, read_write> counter: atomic<u32>;

struct Merge {
    // xyz: lowest cell; w: 1 when the table is in use.
    link_base: vec4<i32>,
    // xyz: bits per axis; w: slots per probe (a power of two).
    link_bits: vec4<u32>,
    grid_base: vec4<i32>,
    // xyz: bits per axis (facing takes 3 more); w: slots (a power of two).
    grid_bits: vec4<u32>,
    // Cells (x0, y0, x1, y1), inclusive, the surfel grid keeps; the rest are dropped.
    keep: vec4<i32>,
    // x: 1 when `keep` applies.
    keep_on: vec4<u32>,
}

@group(0) @binding(8) var<uniform> merge: Merge;
@group(0) @binding(9) var<storage, read_write> grid: array<atomic<u32>>;
@group(0) @binding(10) var<storage, read_write> links: array<atomic<u32>>;
@group(0) @binding(11) var<storage, read_write> link_out: array<u32>;
@group(0) @binding(12) var<storage, read_write> link_counts: array<atomic<u32>>;

var<workgroup> kx: array<i32, 256>;
var<workgroup> ky: array<i32, 256>;
var<workgroup> kz: array<i32, 256>;
var<workgroup> kf: array<i32, 256>;
var<workgroup> order: array<u32, 256>;
var<workgroup> px: array<f32, 256>;
var<workgroup> py: array<f32, 256>;
var<workgroup> pz: array<f32, 256>;
var<workgroup> nx: array<f32, 256>;
var<workgroup> ny: array<f32, 256>;
var<workgroup> nz: array<f32, 256>;
var<workgroup> rgb: array<u32, 256>;
var<workgroup> lw: array<f32, 256>;
var<workgroup> lx: array<f32, 256>;
var<workgroup> ly: array<f32, 256>;
var<workgroup> lz: array<f32, 256>;
var<workgroup> kind: array<u32, 256>;
var<workgroup> od: array<f32, 256>;
var<workgroup> od2: array<f32, 256>;
var<workgroup> scan: array<u32, 256>;
var<workgroup> tile_base: u32;

fn octant_of(d: vec3<f32>) -> u32 {
    return select(0u, 1u, d.x < 0.0) | select(0u, 2u, d.y < 0.0) | select(0u, 4u, d.z < 0.0);
}

fn same_cell(a: u32, b: u32) -> bool {
    return kx[a] == kx[b] && ky[a] == ky[b] && kz[a] == kz[b];
}

fn same_key(a: u32, b: u32) -> bool {
    return same_cell(a, b) && kf[a] == kf[b];
}

fn mix(k: u32) -> u32 {
    var h = k;
    h ^= h >> 16u;
    h *= 0x7feb352du;
    h ^= h >> 15u;
    h *= 0x846ca68bu;
    h ^= h >> 16u;
    return h;
}

// The cell's offset from `base` in `bits` per axis, or NONE when it falls outside.
fn pack(cell: vec3<i32>, base: vec4<i32>, bits: vec3<u32>) -> u32 {
    if base.w == 0 { return NONE; }
    let d = cell - base.xyz;
    if any(d < vec3<i32>(0)) { return NONE; }
    let u = vec3<u32>(d);
    if any(u >= (vec3<u32>(1u) << bits)) { return NONE; }
    return u.x | (u.y << bits.x) | (u.z << (bits.x + bits.y));
}

fn fixed(v: f32, scale: f32) -> i32 {
    return i32(clamp(round(v * scale), -2147483520.0, 2147483520.0));
}

// Keys are stored + 1 so a cleared (zero) slot is empty.
fn grid_slot(key: u32) -> u32 {
    let mask = merge.grid_bits.w - 1u;
    var i = mix(key) & mask;
    var probed = 0u;
    loop {
        if probed > mask { return NONE; }
        let r = atomicCompareExchangeWeak(&grid[i * GRID_STRIDE], 0u, key);
        if r.exchanged || r.old_value == key { return i; }
        if r.old_value != 0u {
            i = (i + 1u) & mask;
            probed += 1u;
        }
    }
    return NONE;
}

fn link_slot(probe: u32, key: u32) -> u32 {
    let slots = merge.link_bits.w;
    let mask = slots - 1u;
    var i = mix(key) & mask;
    var probed = 0u;
    loop {
        if probed > mask { return NONE; }
        let r = atomicCompareExchangeWeak(&links[(probe * slots + i) * LINK_STRIDE], 0u, key);
        if r.exchanged || r.old_value == key { return probe * slots + i; }
        if r.old_value != 0u {
            i = (i + 1u) & mask;
            probed += 1u;
        }
    }
    return NONE;
}

// 64-bit two's-complement add of `v` at words (at, at + 1).
fn grid_add(at: u32, v: i32) {
    let lo = bitcast<u32>(v);
    let old = atomicAdd(&grid[at], lo);
    let hi = select(0u, 0xffffffffu, v < 0) + select(0u, 1u, old + lo < old);
    if hi != 0u { atomicAdd(&grid[at + 1u], hi); }
}

fn link_add(at: u32, v: i32) {
    let lo = bitcast<u32>(v);
    let old = atomicAdd(&links[at], lo);
    let hi = select(0u, 0xffffffffu, v < 0) + select(0u, 1u, old + lo < old);
    if hi != 0u { atomicAdd(&links[at + 1u], hi); }
}

fn key_less(a: u32, b: u32) -> bool {
    if kx[a] != kx[b] { return kx[a] < kx[b]; }
    if ky[a] != ky[b] { return ky[a] < ky[b]; }
    if kz[a] != kz[b] { return kz[a] < kz[b]; }
    return kf[a] < kf[b];
}

@compute @workgroup_size(256)
fn main(@builtin(local_invocation_index) li: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    let view_index = wg.z;
    let pixel = vec2<u32>(wg.x * 16u + li % 16u, wg.y * 16u + li / 16u);
    let slot = slots[pixel.y * 256u + pixel.x];
    let view = views[view_index];
    let p = textureLoad(positions, pixel, view_index, 0);

    kx[li] = INVALID;
    ky[li] = INVALID;
    kz[li] = INVALID;
    kf[li] = INVALID;
    order[li] = li;
    lw[li] = 0.0;
    lx[li] = 0.0;
    ly[li] = 0.0;
    lz[li] = 0.0;
    kind[li] = 0u;
    od[li] = 0.0;
    od2[li] = 0.0;
    if p.w == 0.0 {
        let d = view.right.xyz * slot.dir.x + view.up.xyz * slot.dir.y + view.forward.xyz * slot.dir.z;
        if length(d) > 1.0e-6 {
            kind[li] = KIND_SKY | octant_of(d);
            lw[li] = slot.solid_angle;
        }
    } else {
        let n = textureLoad(normals, pixel, view_index, 0).xyz;
        let len = sqrt(n.x * n.x + n.y * n.y + n.z * n.z);
        let a = abs(p.xyz);
        if len > 1.0e-3 && a.x <= 4.0e6 && a.y <= 4.0e6 && a.z <= 4.0e6 {
            let k = vec3<i32>(floor(p.xyz / CELL));
            var axis = 0u;
            if abs(n.y) > abs(n.x) { axis = 1u; }
            if abs(n.z) > abs(n[axis]) { axis = 2u; }
            kx[li] = k.x;
            ky[li] = k.y;
            kz[li] = k.z;
            kf[li] = i32(axis * 2u) + select(0, 1, n[axis] < 0.0);
            let local = p.xyz - vec3<f32>(k) * CELL;
            px[li] = local.x;
            py[li] = local.y;
            pz[li] = local.z;
            nx[li] = n.x / len;
            ny[li] = n.y / len;
            nz[li] = n.z / len;
            let c = vec3<u32>(round(clamp(textureLoad(albedos, pixel, view_index, 0).rgb, vec3(0.0), vec3(1.0)) * 255.0));
            rgb[li] = c.r | (c.g << 8u) | (c.b << 16u);
            let delta = p.xyz - view.eye.xyz;
            let distance = sqrt(delta.x * delta.x + delta.y * delta.y + delta.z * delta.z);
            if distance > 1.0e-3 {
                let dir = delta / distance;
                lw[li] = slot.solid_angle;
                lx[li] = dir.x * slot.solid_angle;
                ly[li] = dir.y * slot.solid_angle;
                lz[li] = dir.z * slot.solid_angle;
                kind[li] = KIND_SURFEL | octant_of(dir);
                od[li] = distance * slot.solid_angle;
                od2[li] = distance * distance * slot.solid_angle;
            }
        }
    }
    workgroupBarrier();

    // Bitonic sort of the sample indices by (x, y, z, facing); invalid samples sort last.
    for (var k = 2u; k <= 256u; k = k << 1u) {
        for (var j = k >> 1u; j > 0u; j = j >> 1u) {
            let partner = li ^ j;
            if partner > li {
                let a = order[li];
                let b = order[partner];
                let ascending = (li & k) == 0u;
                if (ascending && key_less(b, a)) || (!ascending && key_less(a, b)) {
                    order[li] = b;
                    order[partner] = a;
                }
            }
            workgroupBarrier();
        }
    }

    let e = order[li];
    let valid = kf[e] != INVALID;
    var grid_head = valid;
    var link_head = valid;
    if li > 0u && valid {
        let prev = order[li - 1u];
        grid_head = !same_key(prev, e);
        link_head = !same_cell(prev, e);
    }

    var position = vec3<f32>(0.0);
    var normal = vec3<f32>(0.0);
    var albedo = vec3<u32>(0u);
    var samples = 0u;
    var link = vec4<f32>(0.0);
    // Bit 0: the grid half goes to the CPU; bit 1: the link half does.
    var residual = 0u;
    if grid_head {
        var j = li;
        loop {
            if j >= 256u { break; }
            let s = order[j];
            if !same_key(s, e) { break; }
            position += vec3<f32>(px[s], py[s], pz[s]);
            normal += vec3<f32>(nx[s], ny[s], nz[s]);
            albedo += vec3<u32>(rgb[s] & 0xffu, (rgb[s] >> 8u) & 0xffu, (rgb[s] >> 16u) & 0xffu);
            samples += 1u;
            j += 1u;
        }
        if link_head {
            j = li;
            loop {
                if j >= 256u { break; }
                let s = order[j];
                if !same_cell(s, e) || kf[s] == INVALID { break; }
                link += vec4<f32>(lw[s], lx[s], ly[s], lz[s]);
                j += 1u;
            }
        }

        let cell = vec3<i32>(kx[e], ky[e], kz[e]);
        let kept = merge.keep_on.x == 0u
            || (cell.x >= merge.keep.x && cell.y >= merge.keep.y && cell.x <= merge.keep.z && cell.y <= merge.keep.w);
        if kept {
            var slot = NONE;
            let packed = pack(cell, merge.grid_base, merge.grid_bits.xyz);
            if packed != NONE {
                let shift = merge.grid_bits.x + merge.grid_bits.y + merge.grid_bits.z;
                slot = grid_slot((packed | (u32(kf[e]) << shift)) + 1u);
            }
            if slot == NONE {
                residual |= 1u;
            } else {
                let at = slot * GRID_STRIDE;
                atomicAdd(&grid[at + 1u], samples);
                for (var c = 0u; c < 3u; c += 1u) {
                    grid_add(at + 2u + c * 2u, fixed(position[c], POSITION_SCALE));
                    grid_add(at + 8u + c * 2u, fixed(normal[c], NORMAL_SCALE));
                    grid_add(at + 14u + c * 2u, i32(albedo[c]));
                }
            }
        }
        if link.x > 0.0 {
            var slot = NONE;
            let packed = pack(cell, merge.link_base, merge.link_bits.xyz);
            if packed != NONE {
                slot = link_slot(view_index / 6u, packed + 1u);
            }
            if slot == NONE {
                residual |= 2u;
            } else {
                let at = slot * LINK_STRIDE;
                for (var c = 0u; c < 4u; c += 1u) {
                    link_add(at + 1u + c * 2u, fixed(link[c], LINK_SCALE));
                }
            }
        }
    }

    scan[li] = select(0u, 1u, residual != 0u);
    workgroupBarrier();
    for (var offset = 1u; offset < 256u; offset = offset << 1u) {
        var sum = scan[li];
        if li >= offset { sum += scan[li - offset]; }
        workgroupBarrier();
        scan[li] = sum;
        workgroupBarrier();
    }
    if li == 255u {
        tile_base = atomicAdd(&counter, scan[255]);
    }
    let base = workgroupUniformLoad(&tile_base);

    if residual != 0u {
        var out: Entry;
        out.key = vec4<i32>(kx[e], ky[e], kz[e], kf[e]);
        out.albedo_samples = vec4<u32>(albedo, samples);
        out.position = vec4<f32>(position, 0.0);
        out.normal = vec4<f32>(normal, f32(residual));
        out.link = link;
        entries[base + scan[li] - 1u] = out;
    }

    let tile = view_index * TILES_PER_VIEW + wg.y * TILES_X + wg.x;
    if li < 8u {
        var sums = vec4<f32>(0.0);
        for (var s = 0u; s < 256u; s += 1u) {
            if kind[s] == (KIND_SKY | li) {
                sums.x += lw[s];
            } else if kind[s] == (KIND_SURFEL | li) {
                sums.y += lw[s];
                sums.z += od[s];
                sums.w += od2[s];
            }
        }
        stats[tile].octant[li] = sums;
    } else if li == 8u {
        var accepted = 0u;
        var sky = 0u;
        for (var s = 0u; s < 256u; s += 1u) {
            accepted += select(0u, 1u, kf[s] != INVALID);
            sky += select(0u, 1u, (kind[s] & KIND_SKY) != 0u);
        }
        let rejected = 256u - accepted - sky;
        stats[tile].counts = vec4<u32>(accepted, rejected, sky, scan[255]);
        stats[tile].base = vec4<u32>(base, 0u, 0u, 0u);
    }
}

// One thread per link slot of one probe (y): appends the occupied ones to the probe's `link_out` region.
@compute @workgroup_size(256)
fn compact_links(@builtin(global_invocation_id) id: vec3<u32>) {
    let slots = merge.link_bits.w;
    if id.x >= slots { return; }
    let at = (id.y * slots + id.x) * LINK_STRIDE;
    if atomicLoad(&links[at]) == 0u { return; }
    let to = (id.y * MAX_CELLS + atomicAdd(&link_counts[id.y], 1u)) * LINK_STRIDE;
    for (var w = 0u; w < LINK_STRIDE; w += 1u) {
        link_out[to + w] = atomicLoad(&links[at + w]);
    }
}
