// Conv-stack training kernels for examples/train_aligner.rs. A batch is `rows` frames packed from
// whole lines; each row knows its line segment [lo, hi] (rows), so a layer's input offsets clamp
// to the line as `Model::log_posteriors` does. Activations are row-major [rows x width]; a layer's
// weights are [offsets * inputs x outputs] row-major, so a layer is im2col + one GEMM.

struct Step {
    rows: u32,
    valid: f32,   // rows that carry a label
    lr: f32,      // Adam step size with bias correction folded in
    train: u32,   // 0: only count correct frames
}

struct Shape {
    cin: u32,
    cout: u32,
    k: u32,
    flags: u32,   // 1 ReLU, 2 residual
    offsets: array<vec4<i32>, 4>,
}

const BANDS: u32 = 40u;
const BETA1: f32 = 0.9;
const BETA2: f32 = 0.999;
const EPS: f32 = 1e-8;

fn offset_of(s: Shape, k: u32) -> i32 {
    return s.offsets[k / 4u][k % 4u];
}

// ---- load: mel frames of the batch rows (zero on padding rows) ----
@group(0) @binding(0) var<uniform> l_step: Step;
// f16 pairs: band 2k in the low half, 2k + 1 in the high half. Split in two at MEL_SPLIT words
// because one storage binding is capped at 2 GB.
const MEL_SPLIT: u32 = 500000000u;
@group(0) @binding(1) var<storage, read> l_mel: array<u32>;
@group(0) @binding(2) var<storage, read> l_mel_hi: array<u32>;
@group(0) @binding(3) var<storage, read> l_rows: array<vec4<u32>>; // frame, lo, hi, valid
@group(0) @binding(4) var<storage, read_write> l_x: array<f32>;

@compute @workgroup_size(256)
fn load(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if (i >= l_step.rows * BANDS) { return; }
    let row = l_rows[i / BANDS];
    if (row.w == 0u) { l_x[i] = 0.0; return; }
    let at = row.x * BANDS + i % BANDS;
    let word = at / 2u;
    var pair: u32;
    if (word < MEL_SPLIT) { pair = l_mel[word]; } else { pair = l_mel_hi[word - MEL_SPLIT]; }
    l_x[i] = unpack2x16float(pair)[at % 2u];
}

// ---- im2col: col[r, k * cin + i] = x[clamp(r + offset_k, lo, hi), i] ----
@group(0) @binding(0) var<uniform> c_step: Step;
@group(0) @binding(1) var<uniform> c_shape: Shape;
@group(0) @binding(2) var<storage, read> c_rows: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read> c_x: array<f32>;
@group(0) @binding(4) var<storage, read_write> c_col: array<f32>;

@compute @workgroup_size(256)
fn im2col(@builtin(global_invocation_id) id: vec3<u32>) {
    let width = c_shape.k * c_shape.cin;
    let j = id.x + id.y * 65535u * 256u;
    if (j >= c_step.rows * width) { return; }
    let r = j / width;
    let q = j % width;
    let row = c_rows[r];
    let src = clamp(i32(r) + offset_of(c_shape, q / c_shape.cin), i32(row.y), i32(row.z));
    c_col[j] = c_x[u32(src) * c_shape.cin + q % c_shape.cin];
}

// ---- GEMM: C[m x n] = op(A) op(B); flags 1: A stored [k x m], 2: B stored [n x k] ----
// Split-K: workgroup z sums k in [z * kc, (z + 1) * kc) and writes its own m x n slice of C.
struct Gemm {
    m: u32,
    n: u32,
    k: u32,
    flags: u32,
    kc: u32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
}

@group(0) @binding(0) var<uniform> g_p: Gemm;
@group(0) @binding(1) var<storage, read> g_a: array<f32>;
@group(0) @binding(2) var<storage, read> g_b: array<f32>;
@group(0) @binding(3) var<storage, read_write> g_c: array<f32>;

var<workgroup> tile_a: array<f32, 1024>; // [kk * 64 + m]
var<workgroup> tile_b: array<f32, 1024>; // [kk * 64 + n]

@compute @workgroup_size(16, 16)
fn gemm(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let m0 = wg.y * 64u;
    let n0 = wg.x * 64u;
    let tid = lid.y * 16u + lid.x;
    let trans_a = (g_p.flags & 1u) != 0u;
    let trans_b = (g_p.flags & 2u) != 0u;
    var acc: array<f32, 16>;
    let k_end = min(g_p.k, (wg.z + 1u) * g_p.kc);
    for (var k0 = wg.z * g_p.kc; k0 < k_end; k0 += 16u) {
        for (var q = 0u; q < 4u; q++) {
            let idx = tid + q * 256u;
            var mm: u32; var kk: u32;
            if (trans_a) { mm = idx % 64u; kk = idx / 64u; } else { kk = idx % 16u; mm = idx / 16u; }
            let gm = m0 + mm;
            let gk = k0 + kk;
            var v = 0.0;
            if (gm < g_p.m && gk < k_end) {
                if (trans_a) { v = g_a[gk * g_p.m + gm]; } else { v = g_a[gm * g_p.k + gk]; }
            }
            tile_a[kk * 64u + mm] = v;
            var nn: u32;
            if (trans_b) { kk = idx % 16u; nn = idx / 16u; } else { nn = idx % 64u; kk = idx / 64u; }
            let gn = n0 + nn;
            let gk2 = k0 + kk;
            var w = 0.0;
            if (gn < g_p.n && gk2 < k_end) {
                if (trans_b) { w = g_b[gn * g_p.k + gk2]; } else { w = g_b[gk2 * g_p.n + gn]; }
            }
            tile_b[kk * 64u + nn] = w;
        }
        workgroupBarrier();
        for (var kk = 0u; kk < 16u; kk++) {
            var a: array<f32, 4>;
            var b: array<f32, 4>;
            for (var i = 0u; i < 4u; i++) {
                a[i] = tile_a[kk * 64u + lid.y * 4u + i];
                b[i] = tile_b[kk * 64u + lid.x * 4u + i];
            }
            for (var i = 0u; i < 4u; i++) {
                for (var j = 0u; j < 4u; j++) {
                    acc[i * 4u + j] += a[i] * b[j];
                }
            }
        }
        workgroupBarrier();
    }
    for (var i = 0u; i < 4u; i++) {
        let gm = m0 + lid.y * 4u + i;
        for (var j = 0u; j < 4u; j++) {
            let gn = n0 + lid.x * 4u + j;
            if (gm < g_p.m && gn < g_p.n) { g_c[wg.z * g_p.m * g_p.n + gm * g_p.n + gn] = acc[i * 4u + j]; }
        }
    }
}

// ---- bias, residual and ReLU on a GEMM output ----
@group(0) @binding(0) var<uniform> a_step: Step;
@group(0) @binding(1) var<uniform> a_shape: Shape;
@group(0) @binding(2) var<storage, read> a_x: array<f32>;
@group(0) @binding(3) var<storage, read> a_b: array<f32>;
@group(0) @binding(4) var<storage, read_write> a_y: array<f32>;

@compute @workgroup_size(256)
fn activate(@builtin(global_invocation_id) id: vec3<u32>) {
    let j = id.x + id.y * 65535u * 256u;
    if (j >= a_step.rows * a_shape.cout) { return; }
    var v = a_y[j] + a_b[j % a_shape.cout];
    if ((a_shape.flags & 2u) != 0u) { v += a_x[j]; }
    if ((a_shape.flags & 1u) != 0u) { v = max(v, 0.0); }
    a_y[j] = v;
}

// ---- softmax cross-entropy: delta = (p - onehot) / valid rows; counts correct phoneme frames and loss ----
@group(0) @binding(0) var<uniform> s_step: Step;
@group(0) @binding(1) var<storage, read> s_logits: array<f32>;
@group(0) @binding(2) var<storage, read> s_rows: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read> s_labels: array<u32>;
@group(0) @binding(4) var<storage, read_write> s_delta: array<f32>;
@group(0) @binding(5) var<storage, read_write> s_stats: array<atomic<u32>>;

// One softmax head over logits [base, base + n) against `label`; writes its delta, returns
// (loss, argmax == label).
fn head(base: u32, n: u32, label: u32) -> vec2<f32> {
    var top = s_logits[base];
    var best = 0u;
    for (var o = 1u; o < n; o++) {
        if (s_logits[base + o] > top) { top = s_logits[base + o]; best = o; }
    }
    var sum = 0.0;
    for (var o = 0u; o < n; o++) { sum += exp(s_logits[base + o] - top); }
    for (var o = 0u; o < n; o++) {
        var p = exp(s_logits[base + o] - top) / sum;
        if (o == label) { p -= 1.0; }
        s_delta[base + o] = p / s_step.valid;
    }
    return vec2<f32>(-(s_logits[base + label] - top - log(sum)), select(0.0, 1.0, best == label));
}

// Phoneme head (43) and, when the output is 87 wide, the onset head (no onset + 43) whose label
// sits in bits 8..15.
@compute @workgroup_size(64)
fn softmax(@builtin(global_invocation_id) id: vec3<u32>) {
    let r = id.x;
    if (r >= s_step.rows) { return; }
    let width = arrayLength(&s_logits) / s_step.rows;
    let base = r * width;
    let row = s_rows[r];
    if (row.w == 0u) {
        for (var o = 0u; o < width; o++) { s_delta[base + o] = 0.0; }
        return;
    }
    let label = s_labels[row.x];
    let phone = head(base, 43u, label & 255u);
    var loss = phone.x;
    if (width > 43u) { loss += head(base + 43u, 44u, (label >> 8u) & 255u).x; }
    if (phone.y > 0.5) { atomicAdd(&s_stats[0], 1u); }
    // Deci-nats so an epoch's sum fits in u32.
    atomicAdd(&s_stats[1], u32(min(loss, 40.0) * 10.0));
}

// ---- col2im into the previous layer: d[r, i] = sum over (r', k) reading r of dcol[r', k, i]
// (+ the residual path), times its ReLU derivative ----
@group(0) @binding(0) var<uniform> b_step: Step;
@group(0) @binding(1) var<uniform> b_shape: Shape;
@group(0) @binding(2) var<storage, read> b_rows: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read> b_dcol: array<f32>;
@group(0) @binding(4) var<storage, read> b_dy: array<f32>;
@group(0) @binding(5) var<storage, read> b_x: array<f32>;
@group(0) @binding(6) var<storage, read_write> b_dx: array<f32>;

@compute @workgroup_size(256)
fn col2im(@builtin(global_invocation_id) id: vec3<u32>) {
    let j = id.x + id.y * 65535u * 256u;
    let cin = b_shape.cin;
    if (j >= b_step.rows * cin) { return; }
    let r = i32(j / cin);
    let i = j % cin;
    if (b_x[j] <= 0.0) { b_dx[j] = 0.0; return; }
    let row = b_rows[u32(r)];
    let lo = i32(row.y);
    let hi = i32(row.z);
    let width = b_shape.k * cin;
    var acc = 0.0;
    for (var k = 0u; k < b_shape.k; k++) {
        let o = offset_of(b_shape, k);
        // Rows r' whose clamped read r' + o lands on r.
        var a = r - o;
        var b = r - o;
        if (r == lo) { a = lo; }
        if (r == hi) { b = hi; }
        a = max(a, lo);
        b = min(b, hi);
        for (var src = a; src <= b; src++) {
            acc += b_dcol[u32(src) * width + k * cin + i];
        }
    }
    if ((b_shape.flags & 2u) != 0u) { acc += b_dy[j]; }
    b_dx[j] = acc;
}

// ---- bias gradient: column sums of dy ----
@group(0) @binding(0) var<uniform> r_step: Step;
@group(0) @binding(1) var<uniform> r_shape: Shape;
@group(0) @binding(2) var<storage, read> r_dy: array<f32>;
@group(0) @binding(3) var<storage, read_write> r_gb: array<f32>;

var<workgroup> partial: array<f32, 256>;

@compute @workgroup_size(256)
fn bias_grad(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let o = wg.x;
    var acc = 0.0;
    for (var r = lid.x; r < r_step.rows; r += 256u) { acc += r_dy[r * r_shape.cout + o]; }
    partial[lid.x] = acc;
    workgroupBarrier();
    for (var s = 128u; s > 0u; s >>= 1u) {
        if (lid.x < s) { partial[lid.x] += partial[lid.x + s]; }
        workgroupBarrier();
    }
    if (lid.x == 0u) { r_gb[o] = partial[0]; }
}

// ---- Adam on one parameter array ----
struct Count {
    n: u32,
    splits: u32,  // the gradient is the sum of this many n-long partials
    pad1: u32,
    pad2: u32,
}

@group(0) @binding(0) var<uniform> m_step: Step;
@group(0) @binding(1) var<uniform> m_count: Count;
@group(0) @binding(2) var<storage, read> m_g: array<f32>;
@group(0) @binding(3) var<storage, read_write> m_w: array<f32>;
@group(0) @binding(4) var<storage, read_write> m_m: array<f32>;
@group(0) @binding(5) var<storage, read_write> m_v: array<f32>;

@compute @workgroup_size(256)
fn adam(@builtin(global_invocation_id) id: vec3<u32>) {
    let k = id.x + id.y * 65535u * 256u;
    if (k >= m_count.n) { return; }
    var g = 0.0;
    for (var z = 0u; z < m_count.splits; z++) { g += m_g[z * m_count.n + k]; }
    m_m[k] = BETA1 * m_m[k] + (1.0 - BETA1) * g;
    m_v[k] = BETA2 * m_v[k] + (1.0 - BETA2) * g * g;
    m_w[k] -= m_step.lr * m_m[k] / (sqrt(m_v[k]) + EPS);
}
