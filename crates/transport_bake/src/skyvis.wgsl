// Sky visibility of a sample point: one workgroup per point, one lane per ray of the
// fixed set rotated about z by the point's angle. A solid or LAND hit blocks the ray; each distinct porous ref it
// crosses halves it (counted up to 8). The nearest solid or LAND hit and its facing feed the inside-a-solid test
// (§4.1.1). Lane 0 sums the lanes in order, so the result never depends on timing.
// Mirrors `skyvis::cast_cpu`.

struct Node {
    lo: vec3<f32>,
    start: u32,
    hi: vec3<f32>,
    count: u32,
}

struct Tri {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
}

struct Params {
    count: u32,
    length: f32,
    pad0: u32,
    pad1: u32,
}

@group(0) @binding(0) var<storage, read> nodes: array<Node>;
@group(0) @binding(1) var<storage, read> tris: array<Tri>;
@group(0) @binding(2) var<storage, read> rays: array<vec4<f32>, 64>;
// Per point: (x, y, z, 0), then (cos, sin, 0, 0) of its rotation.
@group(0) @binding(3) var<storage, read> points: array<vec4<f32>>;
// Per point: (open fraction, transmittance-weighted direction sum), (back-face first hits, nearest hit, 0, 0).
@group(0) @binding(4) var<storage, read_write> results: array<vec4<f32>>;
@group(0) @binding(5) var<uniform> params: Params;

var<workgroup> lane_t: array<f32, 64>;
var<workgroup> lane_d: array<vec3<f32>, 64>;
var<workgroup> lane_hit: array<vec2<f32>, 64>;

const POROUS: u32 = 1u;
const MAX_POROUS: u32 = 8u;
// skyvis::FACING_TIE
const TIE: f32 = 0.5;

fn intersect(o: vec3<f32>, d: vec3<f32>, t: Tri) -> f32 {
    let e1 = t.b.xyz - t.a.xyz;
    let e2 = t.c.xyz - t.a.xyz;
    let h = cross(d, e2);
    let det = dot(e1, h);
    if (abs(det) < 1e-9) {
        return -1.0;
    }
    let f = 1.0 / det;
    let s = o - t.a.xyz;
    let u = f * dot(s, h);
    if (u < 0.0 || u > 1.0) {
        return -1.0;
    }
    let q = cross(s, e1);
    let v = f * dot(d, q);
    if (v < 0.0 || u + v > 1.0) {
        return -1.0;
    }
    return f * dot(e2, q);
}

// (transmittance, nearest solid hit or len, 1 when that hit is a back face).
fn transmit(o: vec3<f32>, d: vec3<f32>, len: f32) -> vec3<f32> {
    // A zero component would make 0 * inf = NaN in the slab test, whose min/max WGSL leaves undefined.
    let inv = 1.0 / select(d, vec3<f32>(1e-12), abs(d) < vec3<f32>(1e-12));
    var stack: array<u32, 64>;
    var sp = 1u;
    stack[0] = 0u;
    var seen: array<u32, 8>;
    var porous = 0u;
    var best = len;
    var found = false;
    var back = false;
    loop {
        if (sp == 0u) {
            break;
        }
        sp = sp - 1u;
        let node = nodes[stack[sp]];
        let a = (node.lo - o) * inv;
        let b = (node.hi - o) * inv;
        let near = min(a, b);
        let far = max(a, b);
        let t0 = max(max(near.x, near.y), max(near.z, 0.0));
        let t1 = min(min(far.x, far.y), min(far.z, select(len, best + TIE, found)));
        if (t0 > t1) {
            continue;
        }
        if (node.count == 0u) {
            if (sp + 2u <= 64u) {
                stack[sp] = node.start;
                stack[sp + 1u] = node.start + 1u;
                sp = sp + 2u;
            }
            continue;
        }
        for (var i = node.start; i < node.start + node.count; i = i + 1u) {
            let tri = tris[i];
            let hit = intersect(o, d, tri);
            if (hit < 0.0 || hit > len) {
                continue;
            }
            let tag = bitcast<u32>(tri.a.w);
            if ((tag >> 30u) != POROUS) {
                let behind = dot(cross(tri.b.xyz - tri.a.xyz, tri.c.xyz - tri.a.xyz), d) > 0.0;
                if (!found || hit < best - TIE) {
                    best = hit;
                    back = behind;
                    found = true;
                } else if (hit <= best + TIE) {
                    best = min(best, hit);
                    back = back && behind;
                }
                continue;
            }
            if (found) {
                continue;
            }
            let id = tag & 0x3FFFFFFFu;
            var known = false;
            for (var k = 0u; k < porous; k = k + 1u) {
                known = known || seen[k] == id;
            }
            if (!known && porous < MAX_POROUS) {
                seen[porous] = id;
                porous = porous + 1u;
            }
        }
    }
    if (found) {
        return vec3<f32>(0.0, best, select(0.0, 1.0, back));
    }
    return vec3<f32>(exp2(-f32(porous)), len, 0.0);
}

@compute @workgroup_size(64)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let index = wg.y * 256u + wg.x;
    if (index >= params.count) {
        return;
    }
    let p = points[index * 2u];
    let rot = points[index * 2u + 1u];
    let r = rays[lane];
    let d = vec3<f32>(rot.x * r.x - rot.y * r.y, rot.y * r.x + rot.x * r.y, r.z);
    let t = transmit(p.xyz, d, params.length);
    lane_t[lane] = t.x;
    lane_d[lane] = d * t.x;
    lane_hit[lane] = t.yz;
    workgroupBarrier();
    if (lane == 0u) {
        var sum = 0.0;
        var dir = vec3<f32>(0.0);
        var back = 0.0;
        var nearest = params.length;
        for (var i = 0u; i < 64u; i = i + 1u) {
            sum = sum + lane_t[i];
            dir = dir + lane_d[i];
            back = back + lane_hit[i].y;
            nearest = min(nearest, lane_hit[i].x);
        }
        results[index * 2u] = vec4<f32>(sum / 64.0, dir);
        results[index * 2u + 1u] = vec4<f32>(back, nearest, 0.0, 0.0);
    }
}
