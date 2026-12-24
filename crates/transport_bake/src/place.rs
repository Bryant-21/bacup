//! Probe placement, ported from `BakeRuntime::QueuePlacementTask` (TransportBakeRuntime.cpp): a pierce-descending
//! column ray per lattice point, `PlanColumnLevels` over its surfaces (in an interior with a navmesh, only surfaces the
//! navmesh lies on), and verified wall stacks from every level. The engine's ray passes through primitives, trigger and
//! actor layers and editor markers; the scene leaves those out of the collision, which is the same ray.

use crate::bvh::Bvh;
use crate::core::{BakeConfig, ProbeColumn, wall_probe_heights};

#[derive(Clone, Copy, Debug)]
pub struct ProbePoint {
    pub position: [f32; 3],
    pub class: u32,
    pub level: u32,
}

#[derive(Default, Debug, Clone, serde::Serialize)]
pub struct PlacementStats {
    pub columns: u32,
    pub first_hit: u32,
    pub interior: u32,
    pub wall: u32,
    pub columns_pierced: u32,
    pub column_hits: u32,
    pub gaps_rejected: u32,
    pub levels_capped: u32,
    pub deepest_level: u32,
    pub wall_columns: u32,
    pub wall_refused: u32,
    pub wall_max_z: f32,
    pub not_walkable: u32,
    pub navmesh_triangles: u32,
    pub rays: u64,
}

const WALL_DIRS: [[f32; 2]; 8] = {
    const D: f32 = 0.707_106_78;
    [[1.0, 0.0], [-1.0, 0.0], [0.0, 1.0], [0.0, -1.0], [D, D], [-D, D], [D, -D], [-D, -D]]
};

pub fn place(
    columns: &[ProbeColumn],
    seed_z: f32,
    cfg: &BakeConfig,
    bvh: &Bvh,
    navmesh: Option<&NavmeshFloorIndex>,
) -> (Vec<ProbePoint>, PlacementStats) {
    let navmesh = navmesh.filter(|nav| !nav.is_empty());
    let mut stats = PlacementStats {
        columns: columns.len() as u32,
        navmesh_triangles: navmesh.map_or(0, |nav| nav.triangles.len() as u32),
        ..Default::default()
    };
    let mut placed: Vec<ProbePoint> = Vec::new();
    let cast = |from: [f32; 3], to: [f32; 3], stats: &mut PlacementStats| {
        stats.rays += 1;
        bvh.first_hit(from, to)
    };
    let wall_heights = wall_probe_heights(cfg);
    let wall_dirs = cfg.wall_probe_directions.min(8) as usize;
    let max_surfaces = if cfg.column_pierce { (cfg.column_max_levels * 2 + 2).min(64) as usize } else { 1 };
    let max = cfg.max_probes as usize;

    let mut surfaces: Vec<f32> = Vec::new();
    for column in columns {
        surfaces.clear();
        let top = seed_z + cfg.ground_ray_up;
        let bottom = seed_z - cfg.ground_ray_down;
        let mut cursor = top;
        while surfaces.len() < max_surfaces && cursor > bottom {
            let Some(distance) = cast([column.x, column.y, cursor], [column.x, column.y, bottom], &mut stats) else { break };
            let hit_z = cursor - distance;
            if !hit_z.is_finite() || surfaces.last().is_some_and(|&last| !(hit_z < last - 1e-3)) {
                break;
            }
            surfaces.push(hit_z);
            cursor = hit_z - cfg.column_pierce_step;
        }
        if surfaces.is_empty() {
            continue;
        }
        stats.column_hits += surfaces.len() as u32;
        stats.columns_pierced += u32::from(surfaces.len() > 1);

        let walkable: Option<Vec<bool>> = navmesh.map(|nav| {
            surfaces.iter().map(|&z| nav.is_floor_at(column.x, column.y, z, NAVMESH_FLOOR_REACH, NAVMESH_FLOOR_TOLERANCE)).collect()
        });
        let max_levels = if cfg.column_pierce { cfg.column_max_levels } else { 1 };
        let planned = plan_column_levels(&surfaces, walkable.as_deref(), cfg.eye_height, cfg.column_min_air_gap, max_levels, &mut stats);
        let Some(&(first_z, first_surface)) = planned.first() else { continue };

        let point = ProbePoint { position: [column.x, column.y, first_z], class: u32::from(first_surface != 0), level: 0 };
        placed.push(point);
        if first_surface == 0 {
            stats.first_hit += 1;
        } else {
            stats.interior += 1;
        }

        let mut levels: Vec<ProbePoint> = planned[1..]
            .iter()
            .enumerate()
            .map(|(l, &(z, _))| ProbePoint { position: [column.x, column.y, z], class: 1, level: l as u32 + 1 })
            .collect();
        stats.deepest_level = stats.deepest_level.max(levels.len() as u32);
        if placed.len() + levels.len() <= max {
            stats.interior += levels.len() as u32;
            placed.extend_from_slice(&levels);
        } else {
            levels.clear();
        }

        if !cfg.wall_probes || wall_heights.is_empty() || placed.len() >= max {
            continue;
        }
        let mut found_wall = false;
        for origin in std::iter::once(point).chain(levels.iter().copied()) {
            let [ox, oy, oz] = origin.position;
            for &[dx, dy] in &WALL_DIRS[..wall_dirs] {
                let end = [ox + dx * cfg.wall_probe_search, oy + dy * cfg.wall_probe_search, oz];
                let Some(wall_distance) = cast(origin.position, end, &mut stats) else { continue };
                let standoff = wall_distance - cfg.wall_probe_standoff;
                if !(standoff > 16.0) {
                    continue;
                }
                found_wall = true;
                let mut last = [ox + dx * standoff, oy + dy * standoff, oz];
                let mut stack_level = 0;
                for &height in &wall_heights {
                    if placed.len() >= max {
                        break;
                    }
                    let candidate = [last[0], last[1], oz + height];
                    if !(candidate[2] - last[2] > 0.0) {
                        break;
                    }
                    if cast(last, candidate, &mut stats).is_some() {
                        stats.wall_refused += 1;
                        break;
                    }
                    let reach = cfg.wall_probe_standoff * 2.0;
                    let probe_end = [candidate[0] + dx * reach, candidate[1] + dy * reach, candidate[2]];
                    if cast(candidate, probe_end, &mut stats).is_none() {
                        stats.wall_refused += 1;
                        break;
                    }
                    stack_level += 1;
                    placed.push(ProbePoint { position: candidate, class: 2, level: stack_level });
                    stats.wall += 1;
                    stats.wall_max_z = stats.wall_max_z.max(height);
                    last = candidate;
                }
            }
        }
        stats.wall_columns += u32::from(found_wall);
    }
    (placed, stats)
}

pub const NAVMESH_FLOOR_REACH: f32 = 96.0;
pub const NAVMESH_FLOOR_TOLERANCE: f32 = 48.0;

/// `PlanColumnLevels`: (probe z, surface index) per accepted surface, top down. A surface earns a probe when it is
/// walkable (`None`: every surface is) and, below the first, has `min_air_gap` of air above it; the probe sits
/// min(eye height, gap / 2) above it (the topmost surface: eye height). At most `max_levels`.
pub fn plan_column_levels(
    surfaces: &[f32],
    walkable: Option<&[bool]>,
    eye_height: f32,
    min_air_gap: f32,
    max_levels: u32,
    stats: &mut PlacementStats,
) -> Vec<(f32, u32)> {
    let mut levels = Vec::new();
    for (s, &z) in surfaces.iter().enumerate() {
        if walkable.is_some_and(|w| !w.get(s).copied().unwrap_or(false)) {
            stats.not_walkable += 1;
            continue;
        }
        let mut lift = eye_height;
        if s > 0 {
            let gap = surfaces[s - 1] - z;
            if !(gap >= min_air_gap) {
                stats.gaps_rejected += 1;
                continue;
            }
            lift = eye_height.min(gap * 0.5);
        }
        if levels.len() >= max_levels as usize {
            stats.levels_capped += 1;
            break;
        }
        levels.push((z + lift, s as u32));
    }
    levels
}

/// `NavmeshFloorIndex`: the cell's NAVM triangles binned in plan, for "does navmesh lie on this surface".
pub struct NavmeshFloorIndex {
    triangles: Vec<[[f32; 3]; 3]>,
    bins: rustc_hash::FxHashMap<(i32, i32), Vec<u32>>,
}

const NAV_BIN: f32 = 256.0;

impl NavmeshFloorIndex {
    pub fn new(triangles: Vec<[[f32; 3]; 3]>) -> Self {
        let mut bins: rustc_hash::FxHashMap<(i32, i32), Vec<u32>> = Default::default();
        for (i, t) in triangles.iter().enumerate() {
            let bin = |a: usize, f: fn(f32, f32) -> f32| (f(f(t[0][a], t[1][a]), t[2][a]) / NAV_BIN).floor() as i32;
            for bx in bin(0, f32::min)..=bin(0, f32::max) {
                for by in bin(1, f32::min)..=bin(1, f32::max) {
                    bins.entry((bx, by)).or_default().push(i as u32);
                }
            }
        }
        Self { triangles, bins }
    }

    pub fn is_empty(&self) -> bool {
        self.triangles.is_empty()
    }

    /// True when a triangle lies within `reach` of (x, y) in plan and its height at the nearest point is within
    /// `tolerance` of z.
    pub fn is_floor_at(&self, x: f32, y: f32, z: f32, reach: f32, tolerance: f32) -> bool {
        let bin = |v: f32| (v / NAV_BIN).floor() as i32;
        for bx in bin(x - reach)..=bin(x + reach) {
            for by in bin(y - reach)..=bin(y + reach) {
                for &index in self.bins.get(&(bx, by)).into_iter().flatten() {
                    let (dist_sq, tri_z) = nearest_on_triangle_2d(&self.triangles[index as usize], x, y);
                    if dist_sq <= reach * reach && (tri_z - z).abs() <= tolerance {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// Height of the triangle at its point nearest (x, y) in plan, with that plan distance squared.
fn nearest_on_triangle_2d(t: &[[f32; 3]; 3], x: f32, y: f32) -> (f32, f32) {
    let [a, b, c] = t;
    let det = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    if det.abs() > 1e-6 {
        let l0 = ((b[1] - c[1]) * (x - c[0]) + (c[0] - b[0]) * (y - c[1])) / det;
        let l1 = ((c[1] - a[1]) * (x - c[0]) + (a[0] - c[0]) * (y - c[1])) / det;
        let l2 = 1.0 - l0 - l1;
        if l0 >= 0.0 && l1 >= 0.0 && l2 >= 0.0 {
            return (0.0, l0 * a[2] + l1 * b[2] + l2 * c[2]);
        }
    }
    let (mut dist_sq, mut z) = (f32::INFINITY, 0.0);
    for (p, q) in [(a, b), (b, c), (c, a)] {
        let (ex, ey) = (q[0] - p[0], q[1] - p[1]);
        let len_sq = ex * ex + ey * ey;
        let t = if len_sq > 0.0 { (((x - p[0]) * ex + (y - p[1]) * ey) / len_sq).clamp(0.0, 1.0) } else { 0.0 };
        let (dx, dy) = (p[0] + ex * t - x, p[1] + ey * t - y);
        let d = dx * dx + dy * dy;
        if d < dist_sq {
            dist_sq = d;
            z = p[2] + (q[2] - p[2]) * t;
        }
    }
    (dist_sq, z)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slab(z: f32, lo: f32, hi: f32) -> Vec<[[f32; 3]; 3]> {
        vec![[[lo, lo, z], [hi, lo, z], [hi, hi, z]], [[lo, lo, z], [hi, hi, z], [lo, hi, z]]]
    }

    #[test]
    fn a_two_storey_shell_yields_roof_storey_and_wall_stacks() {
        // Ground at 0, a floor slab 300 up (two faces 10 apart), a roof at 600; a wall at x = 200.
        let mut tris = Vec::new();
        tris.extend(slab(0.0, -1000.0, 1000.0));
        tris.extend(slab(300.0, -1000.0, 1000.0));
        tris.extend(slab(290.0, -1000.0, 1000.0));
        tris.extend(slab(600.0, -1000.0, 1000.0));
        tris.push([[200.0, -1000.0, -10.0], [200.0, 1000.0, -10.0], [200.0, 1000.0, 2000.0]]);
        tris.push([[200.0, -1000.0, -10.0], [200.0, 1000.0, 2000.0], [200.0, -1000.0, 2000.0]]);
        let bvh = Bvh::new(tris);
        let cfg = BakeConfig::default();
        let (probes, stats) = place(&[ProbeColumn { x: 0.0, y: 0.0 }], 100.0, &cfg, &bvh, None);
        assert_eq!(probes[0].position, [0.0, 0.0, 720.0]);
        assert_eq!((probes[0].class, probes[0].level), (0, 0));
        // 600 -> 300 is a storey; 300 -> 290 is a slab, refused; 290 -> 0 is a storey.
        assert_eq!(stats.gaps_rejected, 1);
        assert_eq!(probes[1].position, [0.0, 0.0, 420.0]);
        assert_eq!(probes[2].position, [0.0, 0.0, 120.0]);
        // Every level finds the wall 200 away and stands 96 off it; each climb is stopped by the slab above.
        assert!(probes[3..].iter().all(|p| p.class == 2 && (p.position[0] - 104.0).abs() < 1e-3), "{probes:?}");
        assert_eq!(stats.wall, 4);
        assert_eq!(stats.wall_columns, 1);

        // With navmesh on the ground floor only, the roof and the upper storey earn nothing.
        let nav = NavmeshFloorIndex::new(slab(0.0, -50.0, 50.0));
        let (probes, stats) = place(&[ProbeColumn { x: 0.0, y: 0.0 }], 100.0, &cfg, &bvh, Some(&nav));
        assert_eq!(probes[0].position, [0.0, 0.0, 120.0]);
        assert_eq!((probes[0].class, probes[0].level), (1, 0));
        assert_eq!(stats.not_walkable, 3);
        assert!(probes[1..].iter().all(|p| p.class == 2), "{probes:?}");
        // The reach finds navmesh 96 units away in plan, not further.
        assert!(nav.is_floor_at(140.0, 0.0, 30.0, NAVMESH_FLOOR_REACH, NAVMESH_FLOOR_TOLERANCE));
        assert!(!nav.is_floor_at(150.0, 0.0, 0.0, NAVMESH_FLOOR_REACH, NAVMESH_FLOOR_TOLERANCE));
        assert!(!nav.is_floor_at(0.0, 0.0, 60.0, NAVMESH_FLOOR_REACH, NAVMESH_FLOOR_TOLERANCE));
    }
}
