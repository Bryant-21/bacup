//! The classifier half of `lodtBuildWater` (everything before "the sections"): the wet mask as runs, components,
//! rule C's merge, rule D's bridge, final bodies, moments, drainage, class and flow.

use std::collections::{HashMap, HashSet};

use super::{SlopedWater, WaterInput};
use crate::format::{CELL_HAS_WATER, WATER_TYPE_DEFAULT};

/// One level-0 texel under a sloped mesh (`LodtSurfTexel`).
#[derive(Clone, Copy, Debug)]
pub(super) struct SurfTexel {
    pub at: i64,
    pub z: f32,
    pub mesh: i32,
}

/// `lodtRasteriseSurface`: sloped meshes onto the level-0 grid, the highest z winning (ties keep the lower mesh),
/// sorted by `at`.
pub(super) fn rasterise_surface(
    meshes: &[SlopedWater],
    min_x: i32,
    min_y: i32,
    cells_x: i32,
    cells_y: i32,
    spc: i32,
) -> Vec<SurfTexel> {
    let gw = i64::from(cells_x) * i64::from(spc);
    let gh = i64::from(cells_y) * i64::from(spc);
    if gw <= 0 || gh <= 0 || spc <= 0 {
        return Vec::new();
    }
    let ox = f64::from(min_x) * 4096.0;
    let oy = f64::from(min_y) * 4096.0;
    let step = 4096.0 / f64::from(spc);
    let mut best: HashMap<i64, SurfTexel> = HashMap::new();
    for (m, mesh) in meshes.iter().enumerate() {
        for t in mesh.tris.chunks_exact(9) {
            let [ax, ay, az, bx, by, bz, cx, cy, cz] = std::array::from_fn(|i| f64::from(t[i]));
            let area = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
            if area.abs() < 1e-6 {
                continue;
            }
            let eps = 1e-7;
            let gx0 = 0.max(((ax.min(bx).min(cx) - ox) / step - 1e-6).ceil() as i64);
            let gx1 = (gw - 1).min(((ax.max(bx).max(cx) - ox) / step + 1e-6).floor() as i64);
            let gy0 = 0.max(((ay.min(by).min(cy) - oy) / step - 1e-6).ceil() as i64);
            let gy1 = (gh - 1).min(((ay.max(by).max(cy) - oy) / step + 1e-6).floor() as i64);
            for gy in gy0..=gy1 {
                let py = oy + gy as f64 * step;
                for gx in gx0..=gx1 {
                    let px = ox + gx as f64 * step;
                    let wa = ((bx - px) * (cy - py) - (by - py) * (cx - px)) / area;
                    let wb = ((cx - px) * (ay - py) - (cy - py) * (ax - px)) / area;
                    let wc = 1.0 - wa - wb;
                    if wa < -eps || wb < -eps || wc < -eps {
                        continue;
                    }
                    let z = (wa * az + wb * bz + wc * cz) as f32;
                    let at = gy * gw + gx;
                    best.entry(at)
                        .and_modify(|s| {
                            if z > s.z {
                                s.z = z;
                                s.mesh = m as i32;
                            }
                        })
                        .or_insert(SurfTexel { at, z, mesh: m as i32 });
                }
            }
        }
    }
    let mut out: Vec<SurfTexel> = best.into_values().collect();
    out.sort_by_key(|t| t.at);
    out
}

/// Union-find whose root is always the SMALLEST index, so numbering is a property of the grid, not the union order.
struct Uf(Vec<i32>);

impl Uf {
    fn new(n: usize) -> Self {
        Self((0..n as i32).collect())
    }
    fn find(&mut self, mut a: i32) -> i32 {
        while self.0[a as usize] != a {
            self.0[a as usize] = self.0[self.0[a as usize] as usize];
            a = self.0[a as usize];
        }
        a
    }
    fn join(&mut self, a: i32, b: i32) {
        let (a, b) = (self.find(a), self.find(b));
        if a < b {
            self.0[b as usize] = a;
        } else if b < a {
            self.0[a as usize] = b;
        }
    }
}

/// Numbers the sets of `uf` over `0..n` by their first member: `out[i]` = the set's index.
fn number_sets(uf: &mut Uf, n: usize) -> (Vec<i32>, usize) {
    let mut by_root = vec![-1i32; n];
    let mut out = vec![0i32; n];
    let mut count = 0usize;
    for i in 0..n {
        let r = uf.find(i as i32) as usize;
        if by_root[r] < 0 {
            by_root[r] = count as i32;
            count += 1;
        }
        out[i] = by_root[r];
    }
    (out, count)
}

struct Run {
    x0: i32,
    x1: i32,
    wh: f32,
    hq: i32,
    tq: u16,
    comp: i32,
}

#[derive(Clone)]
struct Comp {
    area: i64,
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
    wh: f32,
    tq: u16,
    edge: bool,
    body: i32,
}

struct CBody {
    area: i64,
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
    wh: f32,
    tq: u16,
    edge: bool,
    parts: i32,
    ambiguous: bool,
    types: HashMap<u16, i64>,
    out: i32,
}

/// The finished body, one record of the body table (`WaterBody`).
#[derive(Clone, Debug, Default)]
pub(super) struct Body {
    pub area: i64,
    pub x0: i32,
    pub x1: i32,
    pub y0: i32,
    pub y1: i32,
    pub wh: f32,
    pub form: u32,
    pub edge: bool,
    pub ambiguous: bool,
    pub parts: i32,
    /// 0 sea, 1 river, 2 lake.
    pub cls: u8,
    pub ax_x: f64,
    pub ax_y: f64,
    pub aniso: f64,
    pub elong: f64,
    pub bed_r: f64,
    pub bed_drop: f64,
    pub flow_x: f64,
    pub flow_y: f64,
    pub flow_source: u8,
    pub outlet: i32,
    pub has_nam0: bool,
    pub nam0_x: f64,
    pub nam0_y: f64,
    n: f64,
    sx: f64,
    sy: f64,
    sxx: f64,
    syy: f64,
    sxy: f64,
    sb: f64,
    sbb: f64,
    sxb: f64,
    syb: f64,
}

pub(super) struct Classified {
    /// Final body id of each level-0 sample, 0 = dry.
    pub grid: Vec<u16>,
    pub bodies: Vec<Body>,
    pub stx: Vec<SurfTexel>,
    /// Per surface texel: wet under its sloped mesh.
    pub s_wet: Vec<bool>,
    pub sloped_wet: i64,
    pub cell_sloped: Vec<i32>,
    pub mesh_ref_h: Vec<f32>,
    pub wet_cell: Vec<u8>,
    pub n_comp: i64,
    pub n_cb: i64,
    pub accepted: i64,
    pub refused: i64,
    pub refused_merges: i32,
    pub ambiguous_merges: i32,
    pub no_velocity: i32,
    pub direction_no_speed: i32,
    pub gap: i32,
}

impl Classified {
    /// The sloped surface z of a wet sloped texel at `at`, None elsewhere.
    pub fn sloped_z(&self, at: i64) -> Option<f32> {
        let k = self.stx.partition_point(|t| t.at < at);
        (k < self.stx.len() && self.stx[k].at == at && self.s_wet[k]).then(|| self.stx[k].z)
    }
}

/// `lodtPrincipalAxis`: the principal axis from the second moments and the anisotropy `1 - l1/l0`.
fn principal_axis(n: f64, sx: f64, sy: f64, sxx: f64, syy: f64, sxy: f64) -> (f64, f64, f64) {
    if n < 3.0 {
        return (1.0, 0.0, 0.0);
    }
    let (mx, my) = (sx / n, sy / n);
    let cxx = sxx / n - mx * mx;
    let cyy = syy / n - my * my;
    let cxy = sxy / n - mx * my;
    let tr = cxx + cyy;
    let det = cxx * cyy - cxy * cxy;
    let d = (tr * tr / 4.0 - det).max(0.0);
    let l0 = tr / 2.0 + d.sqrt();
    let l1 = tr / 2.0 - d.sqrt();
    let (vx, vy) = if cxy.abs() > 1e-12 {
        (l0 - cyy, cxy)
    } else if cxx >= cyy {
        (1.0, 0.0)
    } else {
        (0.0, 1.0)
    };
    let m = (vx * vx + vy * vy).sqrt();
    let (ax, ay) = if m > 0.0 { (vx / m, vy / m) } else { (1.0, 0.0) };
    (ax, ay, if l0 > 0.0 { 1.0 - l1 / l0 } else { 0.0 })
}

pub(super) fn classify(input: &WaterInput<'_>) -> Result<Classified, String> {
    let spc = input.spc;
    let (cells_x, cells_y) = (input.cells_x, input.cells_y);
    let gw = i64::from(cells_x) * i64::from(spc);
    let gh = i64::from(cells_y) * i64::from(spc);
    let samples = gw * gh;
    // The cap is 1 << 30 samples: Appalachia at 128 a cell is 661 M samples with a 9.9 GB peak, and a larger run would
    // pass the 16 GB machine budget.
    if samples > (1i64 << 30) {
        return Err(format!(
            "water bodies need the whole {gw} x {gh} sample grid resident ({} million samples, about {} MB); this build \
             refuses above 1,073 million. Write with --no-water-bodies, or raise the body sample rate",
            samples / 1_000_000,
            samples * 4 / (1 << 20)
        ));
    }
    if gw <= 0 || gh <= 0 {
        return Err("the worldspace has no samples to classify".into());
    }
    let n_cells = cells_x as usize * cells_y as usize;
    for (name, len) in [
        ("cell_flags", input.cell_flags.len()),
        ("cell_water_h", input.cell_water_h.len()),
        ("cell_water_t", input.cell_water_t.len()),
    ] {
        if len != n_cells {
            return Err(format!("{name} holds {len} cells where the grid has {n_cells}"));
        }
    }
    let gap = input.options.bridge_gap.clamp(0, 32);
    let near = input.options.near_texels.clamp(1, 4096);
    let quantum = input.quantum;
    let gwu = gw as usize;
    let cell_of = |gx: i64, gy: i64| (gy / i64::from(spc)) as usize * cells_x as usize + (gx / i64::from(spc)) as usize;

    // Sloped surface first (before pass A): each mesh keys its runs on its reference (lowest wet) height.
    let stx = rasterise_surface(input.sloped_water, input.min_x, input.min_y, cells_x, cells_y, spc);
    let mesh_tq: Vec<u16> = input
        .sloped_water
        .iter()
        .map(|m| {
            if m.form == 0 || m.form == input.default_water_type {
                return WATER_TYPE_DEFAULT;
            }
            // shortcut: the caller interns sloped forms into watr_forms (WWE does it inside the writer); a form it
            // missed reads as the worldspace default. Upgrade if the writer ever stops interning them.
            input.watr_forms.iter().position(|&f| f == m.form).map_or(WATER_TYPE_DEFAULT, |i| i as u16)
        })
        .collect();
    let mut s_wet = vec![false; stx.len()];
    let mut mesh_ref = vec![f32::INFINITY; if stx.is_empty() { 0 } else { mesh_tq.len() }];
    let mut cell_sloped = vec![-1i32; n_cells];
    let mut sloped_wet = 0i64;
    {
        let mut row = vec![0u16; gwu];
        let mut cur_row = -1i64;
        for (k, t) in stx.iter().enumerate() {
            if t.at < 0 || t.at >= samples || t.mesh < 0 || t.mesh as usize >= mesh_ref.len() {
                continue;
            }
            let (gy, gx) = (t.at / gw, t.at % gw);
            if gy != cur_row {
                (input.height_row)(gy as i32, &mut row);
                cur_row = gy;
            }
            let s = cell_of(gx, gy);
            if input.cell_flags[s] & CELL_HAS_WATER != 0 && input.cell_water_h[s] >= t.z {
                continue; // the flat water is on top here
            }
            let h = (f32::from(row[gx as usize]) - 32767.0) * quantum;
            if !(h < t.z) {
                continue;
            }
            s_wet[k] = true;
            sloped_wet += 1;
            let m = t.mesh as usize;
            mesh_ref[m] = mesh_ref[m].min(t.z);
            if cell_sloped[s] < 0 {
                cell_sloped[s] = t.mesh;
            }
        }
    }

    let mut runs: Vec<Run> = Vec::new();
    let mut row_at = vec![0usize; gh as usize + 1];
    {
        let mut row = vec![0u16; gwu];
        let mut sk = 0usize;
        for gy in 0..gh {
            row_at[gy as usize] = runs.len();
            (input.height_row)(gy as i32, &mut row);
            let mut open = false;
            for gx in 0..gw {
                let s = cell_of(gx, gy);
                let at = gy * gw + gx;
                while sk < stx.len() && stx[sk].at < at {
                    sk += 1;
                }
                let sloped = sk < stx.len() && stx[sk].at == at && s_wet[sk];
                let (wet, wh, tq) = if sloped {
                    let m = stx[sk].mesh as usize;
                    (true, mesh_ref[m], mesh_tq[m])
                } else if input.cell_flags[s] & CELL_HAS_WATER != 0 {
                    let wh = input.cell_water_h[s];
                    let h = (f32::from(row[gx as usize]) - 32767.0) * quantum;
                    (h < wh, wh, input.cell_water_t[s])
                } else {
                    (false, 0.0, WATER_TYPE_DEFAULT)
                };
                if !wet {
                    open = false;
                    continue;
                }
                let hq = (f64::from(wh) * 8.0 + 0.5).floor() as i32;
                if open {
                    let last = runs.last_mut().expect("open run");
                    if last.hq == hq && last.tq == tq && last.x1 == gx as i32 - 1 {
                        last.x1 = gx as i32;
                        continue;
                    }
                }
                runs.push(Run { x0: gx as i32, x1: gx as i32, wh, hq, tq, comp: 0 });
                open = true;
            }
        }
        row_at[gh as usize] = runs.len();
    }
    let mut wet_cell = vec![0u8; n_cells];
    for gy in 0..gh as usize {
        let cell_row = gy / spc as usize * cells_x as usize;
        for r in &runs[row_at[gy]..row_at[gy + 1]] {
            for cx in r.x0 / spc..=r.x1 / spc {
                wet_cell[cell_row + cx as usize] = 1;
            }
        }
    }
    if runs.is_empty() {
        return Err("no wet texel anywhere: every cell's terrain is at or above its own water plane, so there is no \
                    body to classify"
            .into());
    }

    // Components are 4-connected runs of equal (height, type).
    let mut uf = Uf::new(runs.len());
    // Runs that touch but did not join, for rule C's merge into the painted component they touch.
    let mut touch: Vec<(usize, usize)> = Vec::new();
    for y in 0..gh as usize {
        let (a0, a1) = (row_at[y], row_at[y + 1]);
        for i in a0 + 1..a1 {
            if runs[i - 1].x1 + 1 == runs[i].x0 {
                touch.push((i - 1, i));
            }
        }
        if y == 0 {
            continue;
        }
        let (mut i, i_end, mut j, j_end) = (row_at[y - 1], a0, a0, a1);
        while i < i_end && j < j_end {
            let (a, b) = (&runs[i], &runs[j]);
            if a.x1 < b.x0 {
                i += 1;
            } else if b.x1 < a.x0 {
                j += 1;
            } else {
                if a.hq == b.hq && a.tq == b.tq {
                    uf.join(i as i32, j as i32);
                } else {
                    touch.push((i, j));
                }
                if a.x1 < b.x1 {
                    i += 1;
                } else {
                    j += 1;
                }
            }
        }
    }
    let (comp_of, n_comp) = number_sets(&mut uf, runs.len());
    let mut comps = vec![
        Comp { area: 0, x0: 1 << 30, x1: -1, y0: 1 << 30, y1: -1, wh: 0.0, tq: 0, edge: false, body: 0 };
        n_comp
    ];
    let mut seen_comp = vec![false; n_comp];
    for (i, r) in runs.iter_mut().enumerate() {
        let c = comp_of[i] as usize;
        r.comp = c as i32;
        if !seen_comp[c] {
            seen_comp[c] = true;
            comps[c].wh = r.wh;
            comps[c].tq = r.tq;
        }
    }
    for y in 0..gh as usize {
        for r in &runs[row_at[y]..row_at[y + 1]] {
            let c = &mut comps[r.comp as usize];
            c.area += i64::from(r.x1 - r.x0 + 1);
            c.x0 = c.x0.min(r.x0);
            c.x1 = c.x1.max(r.x1);
            c.y0 = c.y0.min(y as i32);
            c.y1 = c.y1.max(y as i32);
            if r.x0 == 0 || i64::from(r.x1) == gw - 1 || y == 0 || y as i64 == gh - 1 {
                c.edge = true;
            }
        }
    }
    let mut adj: Vec<Vec<i32>> = vec![Vec::new(); n_comp];
    {
        let mut seen = HashSet::new();
        for &(ra, rb) in &touch {
            let (a, b) = (comp_of[ra], comp_of[rb]);
            if a == b {
                continue;
            }
            let key = (u64::from(a.min(b) as u32) << 32) | u64::from(a.max(b) as u32);
            if seen.insert(key) {
                adj[a as usize].push(b);
                adj[b as usize].push(a);
            }
        }
    }

    // Rule C: an inheriting component joins the painted one it touches, only when it is the smaller.
    let mut cuf = Uf::new(n_comp);
    let (mut ambiguous_merges, mut refused_merges) = (0, 0);
    for c in 0..n_comp {
        if comps[c].tq != WATER_TYPE_DEFAULT {
            continue;
        }
        let mut best = -1i32;
        let mut candidates = 0;
        for &nb in &adj[c] {
            let o = &comps[nb as usize];
            if o.tq == WATER_TYPE_DEFAULT || (f64::from(o.wh) - f64::from(comps[c].wh)).abs() >= 0.01 {
                continue;
            }
            candidates += 1;
            if best < 0
                || o.area > comps[best as usize].area
                || (o.area == comps[best as usize].area && nb < best)
            {
                best = nb;
            }
        }
        if candidates == 0 {
            continue;
        }
        // The larger water is never renamed after the smaller (the control's sea touching a painted river reach).
        if comps[c].area >= comps[best as usize].area {
            refused_merges += 1;
            continue;
        }
        if candidates > 1 {
            ambiguous_merges += 1;
        }
        cuf.join(c as i32, best);
    }
    let (cb_of, n_cb) = number_sets(&mut cuf, n_comp);
    let mut cb: Vec<CBody> = (0..n_cb)
        .map(|_| CBody {
            area: 0,
            x0: 1 << 30,
            x1: -1,
            y0: 1 << 30,
            y1: -1,
            wh: 0.0,
            tq: WATER_TYPE_DEFAULT,
            edge: false,
            parts: 0,
            ambiguous: false,
            types: HashMap::new(),
            out: 0,
        })
        .collect();
    let mut seen_cb = vec![false; n_cb];
    for (c, cc) in comps.iter_mut().enumerate() {
        let b = cb_of[c] as usize;
        cc.body = b as i32;
        let bb = &mut cb[b];
        if !seen_cb[b] {
            seen_cb[b] = true;
            bb.wh = cc.wh;
        }
        bb.area += cc.area;
        bb.x0 = bb.x0.min(cc.x0);
        bb.x1 = bb.x1.max(cc.x1);
        bb.y0 = bb.y0.min(cc.y0);
        bb.y1 = bb.y1.max(cc.y1);
        bb.edge |= cc.edge;
        bb.parts += 1;
        *bb.types.entry(cc.tq).or_insert(0) += cc.area;
    }
    for bb in &mut cb {
        bb.tq = majority(&bb.types, false);
    }
    if n_cb > 65534 {
        return Err(format!(
            "{n_cb} water components before bridging; the body-ID plane is 16-bit and cannot name more than 65534"
        ));
    }

    // Rule-C label grid, scanned by the exact shore test.
    let mut grid = vec![0u16; samples as usize];
    for y in 0..gh as usize {
        for r in &runs[row_at[y]..row_at[y + 1]] {
            let b = comps[r.comp as usize].body as u16 + 1;
            grid[y * gwu + r.x0 as usize..=y * gwu + r.x1 as usize].fill(b);
        }
    }

    // Rule D: bridge components whose shores are within `gap`.
    let mut duf = Uf::new(n_cb);
    let (mut accepted, mut refused) = (0i64, 0i64);
    {
        let mut pair_seen = HashSet::new();
        for dy in 0..=gap {
            for dx in -gap..=gap {
                if (dy == 0 && dx <= 0) || dy * dy + dx * dx > gap * gap {
                    continue;
                }
                let (dy, dx) = (i64::from(dy), i64::from(dx));
                let x0 = if dx >= 0 { 0 } else { -dx };
                let x1 = if dx >= 0 { gw - dx } else { gw };
                for y in 0..gh - dy {
                    for x in x0..x1 {
                        let u = grid[(y * gw + x) as usize];
                        let v = grid[((y + dy) * gw + dx + x) as usize];
                        if u == 0 || v == 0 || u == v {
                            continue;
                        }
                        let (lo, hi) = (u.min(v), u.max(v));
                        if !pair_seen.insert((u64::from(lo) << 20) | u64::from(hi)) {
                            continue;
                        }
                        let (a, b) = (&cb[lo as usize - 1], &cb[hi as usize - 1]);
                        if (f64::from(a.wh) - f64::from(b.wh)).abs() > 0.01 {
                            continue;
                        }
                        let inh_a = a.tq == WATER_TYPE_DEFAULT;
                        let inh_b = b.tq == WATER_TYPE_DEFAULT;
                        // The inheriting side is absorbed only when it is the smaller: a reach joins its river,
                        // an ocean does not swallow a marsh.
                        let join = if a.tq == b.tq || (inh_a && inh_b) {
                            true
                        } else if inh_a || inh_b {
                            let (small, big) = if inh_a { (a, b) } else { (b, a) };
                            small.area < big.area
                        } else {
                            false
                        };
                        if join {
                            duf.join(i32::from(lo) - 1, i32::from(hi) - 1);
                            accepted += 1;
                        } else {
                            refused += 1;
                        }
                    }
                }
            }
        }
    }

    // Final bodies, numbered by descending area.
    let (group_of, n_groups) = number_sets(&mut duf, n_cb);
    let mut group: Vec<Vec<usize>> = vec![Vec::new(); n_groups];
    for b in 0..n_cb {
        group[group_of[b] as usize].push(b);
    }
    let g_area: Vec<i64> = group.iter().map(|g| g.iter().map(|&b| cb[b].area).sum()).collect();
    let mut order: Vec<usize> = (0..n_groups).collect();
    order.sort_by(|&a, &b| g_area[b].cmp(&g_area[a]).then(group[a][0].cmp(&group[b][0])));
    let mut bodies: Vec<Body> = Vec::with_capacity(n_groups);
    for (k, &g) in order.iter().enumerate() {
        let mut w = Body { x0: 1 << 30, y0: 1 << 30, x1: -1, y1: -1, cls: 2, ax_x: 1.0, ..Default::default() };
        let mut types: HashMap<u16, i64> = HashMap::new();
        for &b in &group[g] {
            let bb = &mut cb[b];
            bb.out = k as i32 + 1;
            w.area += bb.area;
            w.x0 = w.x0.min(bb.x0);
            w.x1 = w.x1.max(bb.x1);
            w.y0 = w.y0.min(bb.y0);
            w.y1 = w.y1.max(bb.y1);
            w.edge |= bb.edge;
            w.parts += bb.parts;
            w.ambiguous |= bb.ambiguous;
            for (&t, &a) in &bb.types {
                *types.entry(t).or_insert(0) += a;
            }
        }
        w.wh = cb[group[g][0]].wh;
        // The painted type with the most area; the worldspace default only when nothing was painted.
        let best_t = majority(&types, true);
        w.form = if best_t == WATER_TYPE_DEFAULT {
            input.default_water_type
        } else {
            input.watr_forms.get(usize::from(best_t)).copied().unwrap_or(0)
        };
        if w.form == 0 {
            w.form = input.default_water_type;
        }
        bodies.push(w);
    }
    let n_bodies = bodies.len();
    if n_bodies > 65534 {
        return Err(format!("{n_bodies} water bodies; the body-ID plane is 16-bit"));
    }
    {
        let mut lut = vec![0u16; n_cb + 1];
        for (b, bb) in cb.iter().enumerate() {
            lut[b + 1] = bb.out as u16;
        }
        for v in &mut grid {
            *v = lut[*v as usize];
        }
    }

    // Pass B: the moments the axis, the elongation and the bed need.
    {
        let mut row = vec![0u16; gwu];
        for gy in 0..gh as usize {
            (input.height_row)(gy as i32, &mut row);
            for gx in 0..gwu {
                let b = grid[gy * gwu + gx];
                if b == 0 {
                    continue;
                }
                let w = &mut bodies[b as usize - 1];
                let (x, y) = (gx as f64, gy as f64);
                let bed = (f64::from(row[gx]) - 32767.0) * f64::from(quantum);
                w.n += 1.0;
                w.sx += x;
                w.sy += y;
                w.sxx += x * x;
                w.syy += y * y;
                w.sxy += x * y;
                w.sb += bed;
                w.sbb += bed * bed;
                w.sxb += x * bed;
                w.syb += y * bed;
            }
        }
    }
    for w in &mut bodies {
        (w.ax_x, w.ax_y, w.aniso) = principal_axis(w.n, w.sx, w.sy, w.sxx, w.syy, w.sxy);
        let (bw, bh) = (f64::from(w.x1 - w.x0 + 1), f64::from(w.y1 - w.y0 + 1));
        w.elong = bw.max(bh) * bw.max(bh) / (w.area as f64).max(1.0);
        // t = ax*x + ay*y is linear, so every sum r and the bed slope need is one already counted.
        let n = w.n;
        let st = w.ax_x * w.sx + w.ax_y * w.sy;
        let stt = w.ax_x * w.ax_x * w.sxx + 2.0 * w.ax_x * w.ax_y * w.sxy + w.ax_y * w.ax_y * w.syy;
        let stb = w.ax_x * w.sxb + w.ax_y * w.syb;
        let var_t = stt / n - (st / n) * (st / n);
        let var_b = w.sbb / n - (w.sb / n) * (w.sb / n);
        let cov = stb / n - (st / n) * (w.sb / n);
        w.bed_r = if var_t > 1e-12 && var_b > 1e-12 { cov / (var_t * var_b).sqrt() } else { 0.0 };
        w.bed_drop = if var_t > 1e-12 { cov / var_t } else { 0.0 };
    }
    let mut t_range = vec![(1e30f64, -1e30f64); n_bodies];
    for y in 0..gh as usize {
        for r in &runs[row_at[y]..row_at[y + 1]] {
            let id = cb[comps[r.comp as usize].body as usize].out as usize - 1;
            let w = &bodies[id];
            let ta = w.ax_x * f64::from(r.x0) + w.ax_y * y as f64;
            let tb = w.ax_x * f64::from(r.x1) + w.ax_y * y as f64;
            let t = &mut t_range[id];
            t.0 = t.0.min(ta.min(tb));
            t.1 = t.1.max(ta.max(tb));
        }
    }
    for (w, t) in bodies.iter_mut().zip(&t_range) {
        w.bed_drop *= t.1 - t.0;
    }

    // Drainage relation: exact, bucketed at `near`. Only boundary texels can carry a set's minimum.
    struct BPt {
        x: i32,
        y: i32,
        b: u16,
    }
    let mut nearest: HashMap<u64, (f64, f64, f64)> = HashMap::new();
    {
        let mut pts: Vec<BPt> = Vec::new();
        for y in 0..gh {
            for x in 0..gw {
                let b = grid[(y * gw + x) as usize];
                if b == 0 || bodies[b as usize - 1].area < 16 {
                    continue;
                }
                let at = |xx: i64, yy: i64| grid[(yy * gw + xx) as usize];
                if x == 0
                    || y == 0
                    || x == gw - 1
                    || y == gh - 1
                    || at(x - 1, y) != b
                    || at(x + 1, y) != b
                    || at(x, y - 1) != b
                    || at(x, y + 1) != b
                {
                    pts.push(BPt { x: x as i32, y: y as i32, b });
                }
            }
        }
        let bx = ((gw + i64::from(near) - 1) / i64::from(near)) as usize;
        let by = ((gh + i64::from(near) - 1) / i64::from(near)) as usize;
        let mut bucket: Vec<Vec<usize>> = vec![Vec::new(); bx * by];
        for (i, p) in pts.iter().enumerate() {
            bucket[(p.y / near) as usize * bx + (p.x / near) as usize].push(i);
        }
        let near2 = f64::from(near) * f64::from(near);
        for j in 0..by {
            for i in 0..bx {
                let a_list = &bucket[j * bx + i];
                if a_list.is_empty() {
                    continue;
                }
                for dj in 0..=1usize {
                    for di in -1..=1i64 {
                        if dj == 0 && di < 0 {
                            continue;
                        }
                        let (ni, nj) = (i as i64 + di, j + dj);
                        if ni < 0 || ni >= bx as i64 || nj >= by {
                            continue;
                        }
                        for &ia in a_list {
                            let a = &pts[ia];
                            for &ib in &bucket[nj * bx + ni as usize] {
                                let b = &pts[ib];
                                if a.b == b.b {
                                    continue;
                                }
                                let (dx, dy) = (f64::from(a.x - b.x), f64::from(a.y - b.y));
                                let dd = dx * dx + dy * dy;
                                if dd > near2 {
                                    continue;
                                }
                                let key = (u64::from(a.b.min(b.b)) << 20) | u64::from(a.b.max(b.b));
                                let d = dd.sqrt();
                                let hit =
                                    (d, 0.5 * (f64::from(a.x) + f64::from(b.x)), 0.5 * (f64::from(a.y) + f64::from(b.y)));
                                nearest.entry(key).and_modify(|h| if d < h.0 { *h = hit }).or_insert(hit);
                            }
                        }
                    }
                }
            }
        }
    }

    struct Lower {
        body: i32,
        d: f64,
        cx: f64,
        cy: f64,
    }
    let mut lower: Vec<Vec<Lower>> = (0..n_bodies).map(|_| Vec::new()).collect();
    for (&key, &(d, cx, cy)) in &nearest {
        let (a, b) = ((key >> 20) as usize, (key & 0xFFFFF) as usize);
        let (wa, wb) = (f64::from(bodies[a - 1].wh), f64::from(bodies[b - 1].wh));
        if wb < wa - 0.01 {
            lower[a - 1].push(Lower { body: b as i32, d, cx, cy });
        }
        if wa < wb - 0.01 {
            lower[b - 1].push(Lower { body: a as i32, d, cx, cy });
        }
    }
    for v in &mut lower {
        v.sort_by(|a, b| a.d.total_cmp(&b.d).then(a.body.cmp(&b.body)));
    }
    let (mut no_velocity, mut direction_no_speed) = (0, 0);
    for (w, lo) in bodies.iter_mut().zip(&lower) {
        w.cls = if w.edge { 0 } else if w.elong >= 6.0 || !lo.is_empty() { 1 } else { 2 };
        let nam0 = (input.velocity)(w.form);
        w.has_nam0 = nam0.is_some();
        if !w.has_nam0 {
            no_velocity += 1;
        }
        let (vx, vy) = nam0.unwrap_or((0.0, 0.0));
        (w.nam0_x, w.nam0_y) = (f64::from(vx), f64::from(vy));
        let speed = (w.nam0_x * w.nam0_x + w.nam0_y * w.nam0_y).sqrt();
        let (mx, my) = if w.n > 0.0 { (w.sx / w.n, w.sy / w.n) } else { (0.0, 0.0) };
        if w.cls == 0 {
            w.flow_source = 0; // the sea, unless a stroke says otherwise
        } else if !lo.is_empty() && w.aniso >= 0.5 {
            let sgn = if (lo[0].cx - mx) * w.ax_x + (lo[0].cy - my) * w.ax_y >= 0.0 { 1.0 } else { -1.0 };
            w.flow_source = 3;
            w.outlet = lo[0].body;
            w.flow_x = w.ax_x * sgn * speed;
            w.flow_y = w.ax_y * sgn * speed;
        } else if w.bed_r.abs() >= 0.7 && w.bed_drop.abs() >= 64.0 && w.aniso >= 0.5 {
            let sgn = if w.bed_r > 0.0 { -1.0 } else { 1.0 }; // downhill
            w.flow_source = 2;
            w.flow_x = w.ax_x * sgn * speed;
            w.flow_y = w.ax_y * sgn * speed;
        } else if w.aniso < 0.5 && lo.is_empty() {
            w.flow_source = 0; // a round lake with no outlet
        } else if speed > 0.0 {
            w.flow_source = 1;
            w.flow_x = w.nam0_x;
            w.flow_y = w.nam0_y;
        } else {
            w.flow_source = 0;
        }
        if w.flow_source != 0 && w.flow_x == 0.0 && w.flow_y == 0.0 {
            direction_no_speed += 1;
        }
    }

    Ok(Classified {
        grid,
        bodies,
        stx,
        s_wet,
        sloped_wet,
        cell_sloped,
        mesh_ref_h: mesh_ref,
        wet_cell,
        n_comp: n_comp as i64,
        n_cb: n_cb as i64,
        accepted,
        refused,
        refused_merges,
        ambiguous_merges,
        no_velocity,
        direction_no_speed,
        gap,
    })
}

/// The type with the most area, ties to the smaller index; `painted_only` skips the worldspace default.
fn majority(types: &HashMap<u16, i64>, painted_only: bool) -> u16 {
    let mut best = (-1i64, WATER_TYPE_DEFAULT);
    for (&t, &a) in types {
        if painted_only && t == WATER_TYPE_DEFAULT {
            continue;
        }
        if a > best.0 || (a == best.0 && t < best.1) {
            best = (a, t);
        }
    }
    best.1
}
