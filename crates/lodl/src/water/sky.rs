//! The sky plane (version 4): each wet body-rate sample casts the bake's 56 sky rays (`LodgenAoScene::
//! skyVisibilityFace`) over the terrain within 10,000 units, with placed statics stamped in as walls, and a texel a
//! static covers marching the statics as slabs instead (`lodtSkySlabVis`).

use std::sync::OnceLock;
use std::time::Instant;

use rayon::prelude::*;

use super::classify::Classified;
use super::{StaticTops, WaterInput};

const SKY_RINGS: usize = 7;
const RING_AZ: usize = 8;
const SKY_REACH: f32 = 10000.0;
/// World units a scene unit.
const SKY_SCALE: f32 = 4.0;
const WALL_GAP: f32 = 256.0;

#[derive(Clone, Copy)]
struct SkyDir {
    d: [f32; 3],
    w: f32,
}

/// `LodgenAoScene::skyDirs`: 7 elevation bands of 8 azimuths, cosine-weighted, odd rings offset half a step.
fn sky_dirs() -> &'static [SkyDir] {
    static TABLE: OnceLock<Vec<SkyDir>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let band = [0.0f64, 10.0, 20.0, 30.0, 45.0, 60.0, 75.0, 90.0];
        let mut t = Vec::with_capacity(SKY_RINGS * RING_AZ);
        for r in 0..SKY_RINGS {
            let sa = band[r].to_radians().sin();
            let sb = band[r + 1].to_radians().sin();
            let w = sb * sb - sa * sa;
            let e = (0.5 * (sa * sa + sb * sb)).sqrt().asin();
            for k in 0..RING_AZ {
                let az = (k as f64 + if r & 1 == 1 { 0.5 } else { 0.0 }) * std::f64::consts::TAU / RING_AZ as f64;
                t.push(SkyDir {
                    d: [(e.cos() * az.cos()) as f32, (e.cos() * az.sin()) as f32, e.sin() as f32],
                    w: (w / RING_AZ as f64) as f32,
                });
            }
        }
        t
    })
}

/// The terrain half of `LodgenAoScene` (no triangles): an `hn` x `hn` heightfield from the origin, scene units.
struct HeightScene {
    hn: usize,
    spacing: f32,
    span: f32,
    hgt: Vec<f32>,
    ground_z_max: f32,
}

impl HeightScene {
    fn new(hn: usize, spacing: f32, mut height: impl FnMut(usize, usize) -> f32) -> Self {
        let mut hgt = Vec::with_capacity(hn * hn);
        for b in 0..hn {
            for a in 0..hn {
                hgt.push(height(a, b));
            }
        }
        let ground_z_max = hgt.iter().copied().fold(-3.4e38f32, f32::max);
        Self { hn, spacing, span: (hn - 1) as f32 * spacing, hgt, ground_z_max }
    }

    fn ground_height(&self, x: f32, y: f32) -> f32 {
        let top = (self.hn - 1) as f32 - 0.001;
        let fx = (x / self.spacing).clamp(0.0, top);
        let fy = (y / self.spacing).clamp(0.0, top);
        let (ix, iy) = (fx as usize, fy as usize);
        let (tx, ty) = (fx - ix as f32, fy - iy as f32);
        let h = |xx: usize, yy: usize| self.hgt[yy * self.hn + xx];
        (h(ix, iy) * (1.0 - tx) + h(ix + 1, iy) * tx) * (1.0 - ty) + (h(ix, iy + 1) * (1.0 - tx) + h(ix + 1, iy + 1) * tx) * ty
    }

    /// `rayHitFace` with no triangles: march the heightfield at 24 units from t = 8. A ray steeper than 0.9 is never
    /// marched, as in the bake.
    fn ray_hit(&self, o: [f32; 3], d: [f32; 3], max_t: f32) -> bool {
        if self.hn == 0 || d[2] >= 0.9 {
            return false;
        }
        let mut t = 8.0f32;
        while t < max_t {
            let z = o[2] + d[2] * t;
            if d[2] >= 0.0 && z > self.ground_z_max {
                break;
            }
            let (x, y) = (o[0] + d[0] * t, o[1] + d[1] * t);
            if x < 0.0 || y < 0.0 || x > self.span || y > self.span {
                break;
            }
            if z < self.ground_height(x, y) {
                return true;
            }
            t += 24.0;
        }
        false
    }

    /// `skyVisibilityFace` with an upward normal: the open weight of the rays from 2 units above `p`.
    fn sky_visibility(&self, p: [f32; 3], max_t: f32) -> f32 {
        let o = [p[0], p[1], p[2] + 2.0];
        let open: f64 = sky_dirs().iter().filter(|s| !self.ray_hit(o, s.d, max_t)).map(|s| f64::from(s.w)).sum();
        open as f32
    }
}

/// One z run of a grid point's statics, quantised as the slab planes (lo 0 = down to the ground).
#[derive(Clone, Copy, Default)]
struct SkyRun {
    k: u32,
    lo: u16,
    hi: u16,
}

/// `lodtSkyRunsClose`: sort by point then lo, join runs within two quanta, fill a point's smallest gaps until it
/// holds at most 4.
fn runs_close(v: &mut Vec<SkyRun>) {
    v.sort_by_key(|r| (r.k, r.lo, r.hi));
    let mut w = 0usize;
    let mut i = 0usize;
    while i < v.len() {
        let s0 = w;
        let k = v[i].k;
        while i < v.len() && v[i].k == k {
            if w > s0 && i32::from(v[i].lo) <= i32::from(v[w - 1].hi) + 2 {
                v[w - 1].hi = v[w - 1].hi.max(v[i].hi);
            } else {
                v[w] = v[i];
                w += 1;
            }
            i += 1;
        }
        while w - s0 > 4 {
            let gap = |j: usize| i32::from(v[j].lo) - i32::from(v[j - 1].hi);
            let mut best = s0 + 1;
            for j in s0 + 2..w {
                if gap(j) < gap(best) {
                    best = j;
                }
            }
            v[best - 1].hi = v[best - 1].hi.max(v[best].hi);
            v.copy_within(best + 1..w, best);
            w -= 1;
        }
    }
    v.truncate(w);
}

struct Slabs {
    lo: Vec<u16>,
    hi: Vec<u16>,
    runs: Vec<SkyRun>,
    gw: i64,
    gh: i64,
    texel: f32,
    quantum: f32,
    top: f32,
}

impl Slabs {
    fn z(&self, q: u16) -> f32 {
        (f32::from(q) - 32767.0) * self.quantum
    }

    /// `lodtSkySlabVis`: the rays through the terrain-only scene and the slabs, a DDA over the 128-unit squares. A
    /// texel inside its own slab leaves its own square out, or every ray would start blocked.
    fn vis(&self, terr: &HeightScene, o: [f32; 3], max_t_scene: f32, xb: i64, yb: i64, z: f32, all_open: f32) -> f32 {
        let max_t = max_t_scene * SKY_SCALE;
        let z0 = z + 8.0;
        let k0 = (yb * self.gw + xb) as usize;
        let inside = self.hi[k0] != 0 && self.lo[k0] != 0 && self.z(self.lo[k0]) <= z0;
        let slab_hit = |d: &[f32; 3]| -> bool {
            let (ax, ay) = (d[0].abs(), d[1].abs());
            let sx = if d[0] > 0.0 { 1 } else { -1 };
            let sy = if d[1] > 0.0 { 1 } else { -1 };
            let dx = if ax > 1.0e-7 { self.texel / ax } else { f32::INFINITY };
            let dy = if ay > 1.0e-7 { self.texel / ay } else { f32::INFINITY };
            let (mut tx, mut ty, mut t_in) = (0.5 * dx, 0.5 * dy, 0.0f32);
            let (mut ix, mut iy) = (xb, yb);
            loop {
                let t_out = tx.min(ty).min(max_t);
                let (z_in, z_out) = (z0 + d[2] * t_in, z0 + d[2] * t_out);
                if z_in > self.top {
                    return false;
                }
                let k = (iy * self.gw + ix) as usize;
                if self.hi[k] != 0 && !self.runs.is_empty() {
                    // on its own point only a run wholly above the start blocks (the deck, not the piles)
                    let start = self.runs.partition_point(|r| r.k < k as u32);
                    for r in self.runs[start..].iter().take_while(|r| r.k == k as u32) {
                        let to_ground = r.lo == 0;
                        let lo = self.z(r.lo);
                        if k == k0 && (to_ground || lo <= z0) {
                            continue;
                        }
                        if z_in <= self.z(r.hi) && (to_ground || z_out >= lo) {
                            return true;
                        }
                    }
                } else if self.hi[k] != 0 && !(inside && k == k0) {
                    let to_ground = self.lo[k] == 0;
                    if z_in <= self.z(self.hi[k]) && (to_ground || z_out >= self.z(self.lo[k])) {
                        return true;
                    }
                }
                if t_out >= max_t {
                    return false;
                }
                t_in = t_out;
                if tx <= ty {
                    tx += dx;
                    ix += sx;
                } else {
                    ty += dy;
                    iy += sy;
                }
                if ix < 0 || iy < 0 || ix >= self.gw || iy >= self.gh {
                    return false;
                }
            }
        };
        let mut open = 0.0f64;
        for s in sky_dirs() {
            if terr.ray_hit(o, s.d, max_t_scene) || slab_hit(&s.d) {
                continue;
            }
            open += f64::from(s.w);
        }
        (open as f32 / all_open).clamp(0.0, 1.0)
    }
}

pub(super) struct SkyOut {
    /// One byte a body-rate sample, row-major over the whole grid: 0 dry, else 1 + round(vis * 254).
    pub sky: Vec<u8>,
    pub wet: i64,
    pub shade: i64,
    pub ms: u128,
    pub st_note: String,
    pub st_ms: u128,
}

pub(super) fn sky_samples(input: &WaterInput<'_>, c: &Classified, body_s: i32) -> SkyOut {
    let clock = Instant::now();
    let (cells_x, cells_y, spc) = (input.cells_x, input.cells_y, input.spc);
    let gw = i64::from(cells_x) * i64::from(spc);
    let step_b = i64::from(spc / body_s);
    let bs = i64::from(body_s);
    let (gw_b, gh_b) = (i64::from(cells_x) * bs, i64::from(cells_y) * bs);
    let quantum = input.quantum;
    let grid_at = |xb: i64, yb: i64| c.grid[(yb * step_b * gw + xb * step_b) as usize];
    let mut h_b = vec![0u16; (gw_b * gh_b) as usize];
    {
        let mut row = vec![0u16; gw as usize];
        for yb in 0..gh_b {
            (input.height_row)((yb * step_b) as i32, &mut row);
            for xb in 0..gw_b {
                h_b[(yb * gw_b + xb) as usize] = row[(xb * step_b) as usize];
            }
        }
    }
    let texel = 4096.0 / body_s as f32;
    let cell_wet = |cell: usize| {
        let (cx, cy) = ((cell % cells_x as usize) as i64, (cell / cells_x as usize) as i64);
        (0..bs).any(|j| (0..bs).any(|i| grid_at(cx * bs + i, cy * bs + j) != 0))
    };

    // Placed statics: walls stamped into the heights, and slabs (lowest to highest surface) at grid points.
    let mut st_note = "terrain only".to_string();
    let mut st_ms = 0;
    let mut h_terr: Vec<u16> = Vec::new();
    let mut slabs = Slabs {
        lo: Vec::new(),
        hi: Vec::new(),
        runs: Vec::new(),
        gw: gw_b,
        gh: gh_b,
        texel,
        quantum,
        top: -3.4e38,
    };
    let want_slabs = input.options.sky_slabs;
    if let (true, Some(gather)) = (input.options.sky_statics, input.static_tops) {
        let st_clock = Instant::now();
        let n_cells = cells_x as usize * cells_y as usize;
        let wet_c: Vec<bool> = (0..n_cells).map(cell_wet).collect();
        let reach_c = (SKY_REACH / 4096.0).ceil() as i32;
        let mut want_c = vec![false; n_cells];
        for cell in (0..n_cells).filter(|&k| wet_c[k]) {
            let (cx, cy) = ((cell % cells_x as usize) as i32, (cell / cells_x as usize) as i32);
            for y in (cy - reach_c).max(0)..=(cy + reach_c).min(cells_y - 1) {
                for x in (cx - reach_c).max(0)..=(cx + reach_c).min(cells_x - 1) {
                    want_c[y as usize * cells_x as usize + x as usize] = true;
                }
            }
        }
        let mut tops = StaticTops { want_runs: want_slabs && !input.options.sky_one_slab, ..Default::default() };
        let wanted = |wcx: i32, wcy: i32| {
            let (x, y) = (wcx - input.min_x, wcy - input.min_y);
            x >= 0 && y >= 0 && x < cells_x && y < cells_y && want_c[y as usize * cells_x as usize + x as usize]
        };
        let got = gather(&wanted, &mut tops);
        let squares = tops.gw as usize * tops.gh as usize;
        if got && tops.gw > 0 && tops.gh > 0 && tops.hi.len() == squares && tops.lo.len() == squares {
            h_terr = h_b.clone();
            if want_slabs {
                slabs.lo = vec![65535; h_b.len()];
                slabs.hi = vec![0; h_b.len()];
            }
            let quant = |v: f64, up: bool| {
                let q = if up { (v / f64::from(quantum)).ceil() } else { (v / f64::from(quantum)).floor() };
                (32767.0 + q).clamp(1.0, 65535.0) as u16
            };
            let (mut st_squares, mut st_ceil, mut run_squares) = (0i64, 0i64, 0i64);
            let mut ri = 0usize;
            for gy in 0..tops.gh {
                for gx in 0..tops.gw {
                    let o = gy as usize * tops.gw as usize + gx as usize;
                    let hi = tops.hi[o];
                    if hi < -1.0e29 {
                        continue;
                    }
                    st_squares += 1;
                    let wx = (tops.gx0 + gx) as f32 * 128.0 + 64.0 - input.min_x as f32 * 4096.0;
                    let wy = (tops.gy0 + gy) as f32 * 128.0 + 64.0 - input.min_y as f32 * 4096.0;
                    let (xb, yb) = ((wx / texel).round() as i64, (wy / texel).round() as i64);
                    if xb < 0 || yb < 0 || xb >= gw_b || yb >= gh_b {
                        continue;
                    }
                    let k = (yb * gw_b + xb) as usize;
                    let ground = (f32::from(h_terr[k]) - 32767.0) * quantum;
                    if want_slabs {
                        let dry = grid_at(xb, yb) == 0;
                        let on_ground = tops.lo[o] <= ground + WALL_GAP;
                        let qh = quant(f64::from(hi), true);
                        let ql = if dry && on_ground { 0 } else { quant(f64::from(tops.lo[o]), false) };
                        slabs.hi[k] = slabs.hi[k].max(qh);
                        slabs.lo[k] = slabs.lo[k].min(ql);
                        // the square's runs at the same point; the lowest reaches the ground as above
                        while ri < tops.runs.len() && tops.runs[ri].o < o as u32 {
                            ri += 1;
                        }
                        let mut first = true;
                        while ri < tops.runs.len() && tops.runs[ri].o == o as u32 {
                            let r = tops.runs[ri];
                            let lo = if first && dry && r.lo <= ground + WALL_GAP { 0 } else { quant(f64::from(r.lo), false) };
                            slabs.runs.push(SkyRun { k: k as u32, lo, hi: quant(f64::from(r.hi), true) });
                            run_squares += i64::from(first);
                            first = false;
                            ri += 1;
                        }
                    }
                    if tops.lo[o] > ground + WALL_GAP {
                        st_ceil += 1;
                        continue;
                    }
                    let q = (32767.0 + (f64::from(hi) / f64::from(quantum)).ceil()).clamp(0.0, 65535.0) as u16;
                    h_b[k] = h_b[k].max(q);
                }
            }
            let raised = h_b.iter().zip(&h_terr).filter(|(a, b)| a != b).count();
            if tops.want_runs {
                runs_close(&mut slabs.runs);
                if slabs.runs.is_empty() {
                    // no static left a run: an empty list must not read as the one-slab march
                    slabs.runs.push(SkyRun::default());
                }
            }
            st_note = format!(
                "statics {} ({st_squares} square(s), {st_ceil} ceiling(s) left out, {raised} grid point(s) raised)",
                tops.census
            );
            if tops.want_runs {
                st_note += &format!("; sky slab runs: {} over {run_squares} square(s)", slabs.runs.len());
            }
        } else {
            st_note = format!("terrain only (the statics gather failed: {})", tops.census);
        }
        st_ms = st_clock.elapsed().as_millis();
    }

    let mrg = (SKY_REACH / texel).ceil() as i64 + 1;
    let hn = (bs + 2 * mrg) as usize;
    let all_open: f32 = sky_dirs().iter().map(|s| f64::from(s.w)).sum::<f64>() as f32;
    slabs.top = slabs.hi.iter().filter(|&&q| q != 0).map(|&q| slabs.z(q)).fold(-3.4e38, f32::max);
    let spacing = texel / SKY_SCALE;
    let max_t = SKY_REACH / SKY_SCALE;
    let scene_of = |h: &[u16], cx: i64, cy: i64| {
        HeightScene::new(hn, spacing, |a, b| {
            let yb = (cy * bs - mrg + b as i64).clamp(0, gh_b - 1);
            let xb = (cx * bs - mrg + a as i64).clamp(0, gw_b - 1);
            (f32::from(h[(yb * gw_b + xb) as usize]) - 32767.0) * quantum / SKY_SCALE
        })
    };
    type CellSky = (usize, Vec<u8>, i64, i64, i64, i64);
    let per_cell: Vec<CellSky> = (0..cells_x as usize * cells_y as usize)
        .into_par_iter()
        .filter(|&cell| cell_wet(cell))
        .map(|cell| {
            let (cx, cy) = ((cell % cells_x as usize) as i64, (cell / cells_x as usize) as i64);
            let sc = scene_of(&h_b, cx, cy);
            let mut terr: Option<HeightScene> = None;
            let mut bytes = vec![0u8; (bs * bs) as usize];
            let (mut w, mut s, mut cv, mut cv_in) = (0, 0, 0, 0);
            for j in 0..bs {
                for i in 0..bs {
                    let at = (cy * i64::from(spc) + j * step_b) * gw + cx * i64::from(spc) + i * step_b;
                    let b = c.grid[at as usize];
                    if b == 0 {
                        continue;
                    }
                    let z = c.sloped_z(at).unwrap_or(c.bodies[b as usize - 1].wh);
                    let p = [(mrg + i) as f32 * spacing, (mrg + j) as f32 * spacing, z / SKY_SCALE];
                    let (xb, yb) = (cx * bs + i, cy * bs + j);
                    let kb = (yb * gw_b + xb) as usize;
                    let vis = if !slabs.hi.is_empty() && slabs.hi[kb] != 0 && slabs.z(slabs.hi[kb]) > z {
                        let terr = terr.get_or_insert_with(|| scene_of(&h_terr, cx, cy));
                        cv += 1;
                        if slabs.lo[kb] != 0 && slabs.z(slabs.lo[kb]) <= z + 8.0 {
                            cv_in += 1;
                        }
                        slabs.vis(terr, [p[0], p[1], p[2] + 2.0], max_t, xb, yb, z, all_open)
                    } else {
                        (sc.sky_visibility(p, max_t) / all_open).clamp(0.0, 1.0)
                    };
                    let v = 1 + (vis * 254.0).round() as i32;
                    bytes[(j * bs + i) as usize] = v as u8;
                    w += 1;
                    s += i64::from(v < 255);
                }
            }
            (cell, bytes, w, s, cv, cv_in)
        })
        .collect();
    let mut sky = vec![0u8; (gw_b * gh_b) as usize];
    let (mut wet, mut shade, mut cov, mut cov_in) = (0, 0, 0, 0);
    for (cell, bytes, w, s, cv, cv_in) in per_cell {
        let (cx, cy) = ((cell % cells_x as usize) as i64, (cell / cells_x as usize) as i64);
        for j in 0..bs {
            let dst = ((cy * bs + j) * gw_b + cx * bs) as usize;
            sky[dst..dst + bs as usize].copy_from_slice(&bytes[(j * bs) as usize..((j + 1) * bs) as usize]);
        }
        wet += w;
        shade += s;
        cov += cv;
        cov_in += cv_in;
    }
    if !slabs.hi.is_empty() {
        st_note += &format!(
            "; sky slabs: {cov} covered wet texel(s) marched through the slabs ({} under, {cov_in} inside)",
            cov - cov_in
        );
    }
    SkyOut { sky, wet, shade, ms: clock.elapsed().as_millis(), st_note, st_ms }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_close_joins_near_runs_and_keeps_four() {
        let mut v: Vec<SkyRun> = [(1, 10, 20), (1, 21, 30), (1, 40, 41), (1, 50, 51), (1, 60, 61), (1, 70, 71), (0, 5, 6)]
            .iter()
            .map(|&(k, lo, hi)| SkyRun { k, lo, hi })
            .collect();
        runs_close(&mut v);
        let got: Vec<(u32, u16, u16)> = v.iter().map(|r| (r.k, r.lo, r.hi)).collect();
        assert_eq!(got, vec![(0, 5, 6), (1, 10, 30), (1, 40, 51), (1, 60, 61), (1, 70, 71)]);
    }
}
