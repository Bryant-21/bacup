//! Rust port of the engine-free half of F4FS `src/TransportBake/TransportBake.{h,cpp}`: the surfel grid, the
//! probe link accumulator, the direction codec, octants, probe columns and the TBK v3 sector file. Every function
//! here mirrors its C++ namesake so the files this crate writes load in the unmodified F4FS runtime.

use rustc_hash::FxHashMap as HashMap;

pub const CELL_SIZE: f32 = 4096.0;
pub const SECTOR_MAGIC: u32 = 0x314B_4254;
pub const SECTOR_VERSION: u32 = 3;
pub const RECORD_KIND_RESOLVED_ALBEDO: u32 = 1;
pub const SECTOR_FLAG_LINKS: u32 = 1;
pub const SECTOR_FLAG_SKY_VIS: u32 = 2;
pub const OCTANTS: usize = 8;
const FOUR_PI: f64 = 12.566370614359172;

/// The `[TransportBake]` keys the bake itself reads, at the shipped defaults.
#[derive(Clone, Debug)]
pub struct BakeConfig {
    pub probe_spacing: f32,
    pub eye_height: f32,
    pub wall_probes: bool,
    pub wall_probe_search: f32,
    pub wall_probe_standoff: f32,
    pub wall_probe_spacing_z: f32,
    pub wall_probe_max_height: f32,
    pub wall_probe_directions: u32,
    pub column_pierce: bool,
    pub column_min_air_gap: f32,
    pub column_max_levels: u32,
    pub column_pierce_step: f32,
    pub cell_footprint: u32,
    pub orientations: u32,
    pub max_probes: u32,
    pub surfel_cell_size: f32,
    pub ground_ray_up: f32,
    pub ground_ray_down: f32,
    pub max_links_per_probe: u32,
    /// `fVoidProbeMaxSky`: an interior probe whose captures were at least this share far depth is dropped.
    pub void_probe_max_sky: f32,
}

impl Default for BakeConfig {
    fn default() -> Self {
        Self {
            probe_spacing: 280.0,
            eye_height: 120.0,
            wall_probes: true,
            wall_probe_search: 280.0,
            wall_probe_standoff: 96.0,
            wall_probe_spacing_z: 240.0,
            wall_probe_max_height: 960.0,
            wall_probe_directions: 4,
            column_pierce: true,
            column_min_air_gap: 140.0,
            column_max_levels: 6,
            column_pierce_step: 4.0,
            cell_footprint: 3,
            orientations: 6,
            max_probes: 4096,
            surfel_cell_size: 70.0,
            ground_ray_up: 2048.0,
            ground_ray_down: 8192.0,
            max_links_per_probe: 256,
            void_probe_max_sky: 0.5,
        }
    }
}

pub fn floor_div(value: f32, size: f32) -> i32 {
    (value / size).floor() as i32
}

#[cfg(test)]
fn finite3(v: &[f32; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProbeColumn {
    pub x: f32,
    pub y: f32,
}

/// `EnumerateProbeColumns`: an NxN cell footprint around the cell holding the centre, on the global lattice.
pub fn enumerate_probe_columns(centre_x: f32, centre_y: f32, cfg: &BakeConfig) -> (Vec<ProbeColumn>, bool) {
    let mut columns = Vec::new();
    if !centre_x.is_finite() || !centre_y.is_finite() {
        return (columns, false);
    }
    let half = 0.5 * cfg.cell_footprint as f32 * CELL_SIZE;
    let cell_centre_x = (floor_div(centre_x, CELL_SIZE) as f32 + 0.5) * CELL_SIZE;
    let cell_centre_y = (floor_div(centre_y, CELL_SIZE) as f32 + 0.5) * CELL_SIZE;
    let (min_x, max_x) = (cell_centre_x - half, cell_centre_x + half);
    let (min_y, max_y) = (cell_centre_y - half, cell_centre_y + half);
    let i0 = (min_x / cfg.probe_spacing).ceil() as i64;
    let j0 = (min_y / cfg.probe_spacing).ceil() as i64;
    let mut j = j0;
    loop {
        let y = j as f32 * cfg.probe_spacing;
        if y > max_y {
            break;
        }
        let mut i = i0;
        loop {
            let x = i as f32 * cfg.probe_spacing;
            if x > max_x {
                break;
            }
            if columns.len() >= cfg.max_probes as usize {
                return (columns, true);
            }
            columns.push(ProbeColumn { x, y });
            i += 1;
        }
        j += 1;
    }
    (columns, false)
}

/// `OrientationFor`: engine yaw (about +Z from +Y) and pitch (positive looks down).
pub fn orientation_for(index: u32, count: u32) -> (f32, f32) {
    let count = count.clamp(1, 6);
    let half_pi = std::f32::consts::FRAC_PI_2;
    match index % count {
        0 => (0.0, 0.0),
        1 => (half_pi, 0.0),
        2 => (2.0 * half_pi, 0.0),
        3 => (3.0 * half_pi, 0.0),
        4 => (0.0, -half_pi * 0.95),
        _ => (0.0, half_pi * 0.95),
    }
}

pub fn wall_probe_heights(cfg: &BakeConfig) -> Vec<f32> {
    let mut heights = Vec::new();
    if !cfg.wall_probes {
        return heights;
    }
    let mut z = cfg.wall_probe_spacing_z;
    while z <= cfg.wall_probe_max_height + 1.0e-3 {
        heights.push(z);
        if heights.len() >= 64 {
            break;
        }
        z += cfg.wall_probe_spacing_z;
    }
    heights
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SurfelCellKey {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub facing: i32,
}

pub fn key_for(position: &[f32; 3], cell_size: f32) -> SurfelCellKey {
    let size = if cell_size.is_finite() && cell_size > 0.0 { cell_size } else { 70.0 };
    SurfelCellKey {
        x: floor_div(position[0], size),
        y: floor_div(position[1], size),
        z: floor_div(position[2], size),
        facing: 0,
    }
}

#[cfg(test)]
pub fn key_for_facing(position: &[f32; 3], cell_size: f32, normal: &[f32; 3]) -> SurfelCellKey {
    let mut key = key_for(position, cell_size);
    let mut axis = 0;
    for c in 1..3 {
        if normal[c].abs() > normal[axis].abs() {
            axis = c;
        }
    }
    key.facing = axis as i32 * 2 + i32::from(normal[axis] < 0.0);
    key
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Surfel {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub albedo: [f32; 3],
    pub samples: u32,
}

#[derive(Default)]
struct Accumulator {
    position: [f64; 3],
    normal: [f64; 3],
    albedo: [f64; 3],
    samples: u32,
}

pub struct SurfelGrid {
    cells: HashMap<SurfelCellKey, Accumulator>,
    #[cfg(test)]
    cell_size: f32,
    pub accepted: u64,
    pub rejected: u64,
}

impl SurfelGrid {
    pub fn new(#[cfg_attr(not(test), expect(unused_variables, reason = "keys come from the GPU outside tests"))] cell_size: f32) -> Self {
        Self {
            cells: HashMap::default(),
            #[cfg(test)]
            cell_size: if cell_size.is_finite() && cell_size > 0.0 { cell_size } else { 70.0 },
            accepted: 0,
            rejected: 0,
        }
    }

    #[cfg(test)]
    pub fn cell_count(&self) -> usize {
        self.cells.len()
    }

    /// The per-sample fold the GPU (`reduce.wgsl`) replaces; kept to check `add_cell` in tests.
    #[cfg(test)]
    pub fn add_sample(&mut self, position: [f32; 3], normal: [f32; 3], albedo: [f32; 3]) -> bool {
        if !finite3(&position) || !finite3(&normal) || !finite3(&albedo) {
            self.rejected += 1;
            return false;
        }
        let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        if !(length > 1.0e-3) {
            self.rejected += 1;
            return false;
        }
        const LIMIT: f32 = 4.0e6;
        if position.iter().any(|c| c.abs() > LIMIT) {
            self.rejected += 1;
            return false;
        }
        let acc = self.cells.entry(key_for_facing(&position, self.cell_size, &normal)).or_default();
        for c in 0..3 {
            acc.position[c] += f64::from(position[c]);
            acc.normal[c] += f64::from(normal[c] / length);
            acc.albedo[c] += f64::from(albedo[c].clamp(0.0, 16.0));
        }
        acc.samples += 1;
        self.accepted += 1;
        true
    }

    /// `add_sample` for `samples` accepted samples of one cell at once: the sums of their positions, unit
    /// normals and clamped albedos.
    pub fn add_cell(&mut self, key: SurfelCellKey, samples: u32, position: [f64; 3], normal: [f64; 3], albedo: [f64; 3]) {
        let acc = self.cells.entry(key).or_default();
        for c in 0..3 {
            acc.position[c] += position[c];
            acc.normal[c] += normal[c];
            acc.albedo[c] += albedo[c];
        }
        acc.samples += samples;
        self.accepted += u64::from(samples);
    }

    /// `SurfelGrid::Snapshot`: resolved means, sorted z, y, x, facing.
    pub fn snapshot(&self) -> Vec<(SurfelCellKey, Surfel)> {
        let mut out: Vec<(SurfelCellKey, Surfel)> = self
            .cells
            .iter()
            .filter(|(_, acc)| acc.samples > 0)
            .map(|(key, acc)| {
                let inv = 1.0 / f64::from(acc.samples);
                let mut surfel = Surfel { samples: acc.samples, ..Default::default() };
                for c in 0..3 {
                    surfel.position[c] = (acc.position[c] * inv) as f32;
                    surfel.albedo[c] = (acc.albedo[c] * inv) as f32;
                }
                let n = acc.normal.map(|v| v * inv);
                let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                if length > 1.0e-6 {
                    surfel.normal = n.map(|v| (v / length) as f32);
                }
                (*key, surfel)
            })
            .collect();
        out.sort_by_key(|(k, _)| (k.z, k.y, k.x, k.facing));
        out
    }
}

/// `PackDirection`: octahedral snorm16.
pub fn pack_direction(dir: [f32; 3]) -> [i16; 2] {
    let length = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if !length.is_finite() || !(length > 1.0e-12) {
        return [0, 0];
    }
    let n = dir.map(|c| c / length);
    let l1 = n[0].abs() + n[1].abs() + n[2].abs();
    let (mut px, mut py) = (n[0] / l1, n[1] / l1);
    if n[2] < 0.0 {
        let ax = 1.0 - py.abs();
        let ay = 1.0 - px.abs();
        px = if px >= 0.0 { ax } else { -ax };
        py = if py >= 0.0 { ay } else { -ay };
    }
    [(px.clamp(-1.0, 1.0) * 32767.0).round() as i16, (py.clamp(-1.0, 1.0) * 32767.0).round() as i16]
}

#[cfg(test)]
pub fn unpack_direction(packed: [i16; 2]) -> [f32; 3] {
    let px = f32::from(packed[0]) / 32767.0;
    let py = f32::from(packed[1]) / 32767.0;
    let (mut x, mut y) = (px, py);
    let z = 1.0 - px.abs() - py.abs();
    if z < 0.0 {
        let ax = 1.0 - y.abs();
        let ay = 1.0 - x.abs();
        x = if px >= 0.0 { ax } else { -ax };
        y = if py >= 0.0 { ay } else { -ay };
    }
    let length = (x * x + y * y + z * z).sqrt();
    if !(length > 1.0e-12) {
        return [0.0, 0.0, 1.0];
    }
    [x / length, y / length, z / length]
}

/// `OctantOf`: bit set = negative component.
#[cfg(test)]
pub fn octant_of(dir: [f32; 3]) -> usize {
    usize::from(dir[0] < 0.0) | usize::from(dir[1] < 0.0) << 1 | usize::from(dir[2] < 0.0) << 2
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SectorHeader {
    pub magic: u32,
    pub version: u32,
    pub record_kind: u32,
    pub cell_x: i32,
    pub cell_y: i32,
    pub surfel_cell_size: f32,
    pub surfel_count: u32,
    pub probe_count: u32,
    pub link_count: u32,
    pub flags: u32,
    pub reserved: [u32; 6],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SectorRecord {
    pub position: [f32; 3],
    pub normal: [i16; 3],
    pub albedo: [u8; 3],
    pub pad0: u8,
    /// The two bytes C++ leaves implicit before the 4-aligned `samples`.
    pub pad_align: [u8; 2],
    pub samples: u32,
    pub pad1: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LinkRecord {
    pub cell_delta: [i16; 3],
    pub dir: [i16; 2],
    pub weight: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ProbeRecord {
    pub position: [f32; 3],
    pub link_offset: u32,
    pub link_count: u32,
    pub link_weight_scale: f32,
    pub coverage: f32,
    pub unlinked_weight: f32,
    pub sky_vis: [f32; OCTANTS],
    pub octant_distance: [f32; OCTANTS],
    pub octant_distance_rms: [f32; OCTANTS],
    pub placement_class: u32,
    pub placement_level: u32,
    pub placement_reserved: [u32; 2],
}

const _: () = assert!(std::mem::size_of::<SectorHeader>() == 64);
const _: () = assert!(std::mem::size_of::<SectorRecord>() == 32);
const _: () = assert!(std::mem::size_of::<LinkRecord>() == 12);
const _: () = assert!(std::mem::size_of::<ProbeRecord>() == 144);

#[derive(Clone, Copy, Default)]
struct CellAccumulator {
    weight: f64,
    direction_sum: [f64; 3],
}

pub struct ProbeLinkAccumulator {
    cells: HashMap<SurfelCellKey, CellAccumulator>,
    probe_position: [f32; 3],
    probe_key: SurfelCellKey,
    #[cfg(test)]
    cell_size: f32,
    octant_sky: [f64; OCTANTS],
    octant_surfel: [f64; OCTANTS],
    octant_distance: [f64; OCTANTS],
    octant_distance_sq: [f64; OCTANTS],
    total_solid_angle: f64,
}

impl ProbeLinkAccumulator {
    pub fn new(probe_position: [f32; 3], cell_size: f32) -> Self {
        let cell_size = if cell_size.is_finite() && cell_size > 0.0 { cell_size } else { 70.0 };
        Self {
            cells: HashMap::default(),
            probe_position,
            probe_key: key_for(&probe_position, cell_size),
            #[cfg(test)]
            cell_size,
            octant_sky: [0.0; OCTANTS],
            octant_surfel: [0.0; OCTANTS],
            octant_distance: [0.0; OCTANTS],
            octant_distance_sq: [0.0; OCTANTS],
            total_solid_angle: 0.0,
        }
    }

    pub fn cell_count(&self) -> usize {
        self.cells.len()
    }

    pub fn sky_share(&self) -> f64 {
        if !(self.total_solid_angle > 0.0) {
            return 0.0;
        }
        self.octant_sky.iter().sum::<f64>() / self.total_solid_angle
    }

    #[cfg(test)]
    pub fn add_surfel_sample(&mut self, position: [f32; 3], solid_angle: f32) {
        if !finite3(&position) || !solid_angle.is_finite() || !(solid_angle > 0.0) {
            return;
        }
        let delta: [f32; 3] = std::array::from_fn(|c| position[c] - self.probe_position[c]);
        let distance = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
        if !(distance > 1.0e-3) {
            return;
        }
        let dir = delta.map(|c| c / distance);
        let sa = f64::from(solid_angle);
        let cell = self.cells.entry(key_for(&position, self.cell_size)).or_default();
        cell.weight += sa;
        for c in 0..3 {
            cell.direction_sum[c] += f64::from(dir[c]) * sa;
        }
        let octant = octant_of(dir);
        let d = f64::from(distance);
        self.octant_surfel[octant] += sa;
        self.octant_distance[octant] += d * sa;
        self.octant_distance_sq[octant] += d * d * sa;
        self.total_solid_angle += sa;
    }

    #[cfg(test)]
    pub fn add_sky_sample(&mut self, direction: [f32; 3], solid_angle: f32) {
        if !finite3(&direction) || !solid_angle.is_finite() || !(solid_angle > 0.0) {
            return;
        }
        let length = (direction[0] * direction[0] + direction[1] * direction[1] + direction[2] * direction[2]).sqrt();
        if !(length > 1.0e-6) {
            return;
        }
        self.octant_sky[octant_of(direction.map(|c| c / length))] += f64::from(solid_angle);
        self.total_solid_angle += f64::from(solid_angle);
    }

    /// `add_surfel_sample` summed over one cell: the samples' solid angle and direction x solid angle.
    pub fn add_cell(&mut self, key: SurfelCellKey, weight: f64, direction_sum: [f64; 3]) {
        let cell = self.cells.entry(SurfelCellKey { facing: 0, ..key }).or_default();
        cell.weight += weight;
        for c in 0..3 {
            cell.direction_sum[c] += direction_sum[c];
        }
    }

    /// The octant half of `add_surfel_sample` / `add_sky_sample`, summed: sky solid angle, surfel solid angle,
    /// distance x solid angle and distance^2 x solid angle.
    pub fn add_octant(&mut self, octant: usize, sky: f64, surfel: f64, distance: f64, distance_sq: f64) {
        self.octant_sky[octant] += sky;
        self.octant_surfel[octant] += surfel;
        self.octant_distance[octant] += distance;
        self.octant_distance_sq[octant] += distance_sq;
        self.total_solid_angle += sky + surfel;
    }

    pub fn emit(&self, max_links: u32, links: &mut Vec<LinkRecord>) -> ProbeRecord {
        self.emit_with(Vec::new(), max_links, links)
    }

    /// `emit` over this accumulator's cells plus `cells` (key, weight, direction x weight) it does not hold.
    pub fn emit_with(&self, mut cells: Vec<(SurfelCellKey, f64, [f64; 3])>, max_links: u32, links: &mut Vec<LinkRecord>) -> ProbeRecord {
        let mut probe = ProbeRecord {
            position: self.probe_position,
            link_offset: links.len() as u32,
            coverage: (self.total_solid_angle / FOUR_PI) as f32,
            ..Default::default()
        };
        for o in 0..OCTANTS {
            let measured = self.octant_sky[o] + self.octant_surfel[o];
            probe.sky_vis[o] = if measured > 0.0 { (self.octant_sky[o] / measured) as f32 } else { 0.0 };
            if self.octant_surfel[o] > 0.0 {
                probe.octant_distance[o] = (self.octant_distance[o] / self.octant_surfel[o]) as f32;
                probe.octant_distance_rms[o] = (self.octant_distance_sq[o] / self.octant_surfel[o]).max(0.0).sqrt() as f32;
            }
        }
        cells.extend(self.cells.iter().map(|(key, acc)| (*key, acc.weight, acc.direction_sum)));
        // Keys are unique, so this order is total: the kept set and its order do not depend on the input order.
        let heavier = |a: &(SurfelCellKey, f64, [f64; 3]), b: &(SurfelCellKey, f64, [f64; 3])| {
            b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then((a.0.z, a.0.y, a.0.x).cmp(&(b.0.z, b.0.y, b.0.x)))
        };
        let keep = (max_links as usize).min(cells.len());
        if keep < cells.len() {
            cells.select_nth_unstable_by(keep, heavier);
        }
        let (ordered, rest) = cells.split_at_mut(keep);
        ordered.sort_unstable_by(heavier);
        let dropped: f64 = rest.iter().map(|c| c.1).sum();
        probe.unlinked_weight = (dropped / FOUR_PI) as f32;
        let max_weight = ordered.iter().map(|c| c.1).fold(0.0, f64::max);
        if !(max_weight > 0.0) {
            return probe;
        }
        probe.link_weight_scale = (max_weight / FOUR_PI / 65535.0) as f32;
        let mut emitted = 0;
        for (key, weight, direction_sum) in ordered.iter() {
            let delta = [
                i64::from(key.x) - i64::from(self.probe_key.x),
                i64::from(key.y) - i64::from(self.probe_key.y),
                i64::from(key.z) - i64::from(self.probe_key.z),
            ];
            if delta.iter().any(|d| !(-32767..=32767).contains(d)) {
                probe.unlinked_weight += (weight / FOUR_PI) as f32;
                continue;
            }
            let quantized = (weight / max_weight * 65535.0).round() as i64;
            if quantized <= 0 {
                continue;
            }
            links.push(LinkRecord {
                cell_delta: delta.map(|d| d as i16),
                dir: pack_direction(direction_sum.map(|c| c as f32)),
                weight: quantized.min(65535) as u16,
            });
            emitted += 1;
        }
        probe.link_count = emitted;
        probe
    }
}

pub fn sector_coord(world: f32) -> i32 {
    if world.is_finite() { floor_div(world, CELL_SIZE) } else { 0 }
}

pub fn bake_space_tag(interior: bool, plugin: &str, local_id: u32) -> String {
    format!("{}{}-{:06x}", if interior { "int-" } else { "ext-" }, plugin.to_ascii_lowercase(), local_id)
}

/// `SectorFileName`: `sector_%+05d_%+05d.tbk` (sign always printed, width 5 including it).
pub fn sector_file_name(tag: &str, x: i32, y: i32) -> String {
    let coord = |v: i32| format!("{}{:04}", if v < 0 { '-' } else { '+' }, v.unsigned_abs());
    format!("{tag}@sector_{}_{}.tbk", coord(x), coord(y))
}

pub fn serialize_sector(
    cell_x: i32,
    cell_y: i32,
    surfel_cell_size: f32,
    surfels: &[(SurfelCellKey, Surfel)],
    probes: &[ProbeRecord],
    links: &[LinkRecord],
) -> Vec<u8> {
    let records: Vec<SectorRecord> = surfels
        .iter()
        .map(|(_, s)| s)
        .filter(|s| sector_coord(s.position[0]) == cell_x && sector_coord(s.position[1]) == cell_y)
        .map(|s| SectorRecord {
            position: s.position,
            normal: s.normal.map(|n| (n.clamp(-1.0, 1.0) * 32767.0).round() as i16),
            albedo: s.albedo.map(|a| (a.clamp(0.0, 1.0) * 255.0).round() as u8),
            samples: s.samples,
            ..Default::default()
        })
        .collect();
    let mut sector_probes = Vec::new();
    let mut sector_links = Vec::new();
    for probe in probes {
        if sector_coord(probe.position[0]) != cell_x || sector_coord(probe.position[1]) != cell_y {
            continue;
        }
        let mut copy = *probe;
        copy.link_offset = sector_links.len() as u32;
        let start = probe.link_offset as usize;
        let end = (start + probe.link_count as usize).min(links.len());
        sector_links.extend_from_slice(&links[start.min(end)..end]);
        copy.link_count = (end - start.min(end)) as u32;
        sector_probes.push(copy);
    }
    let header = SectorHeader {
        magic: SECTOR_MAGIC,
        version: SECTOR_VERSION,
        record_kind: RECORD_KIND_RESOLVED_ALBEDO,
        cell_x,
        cell_y,
        surfel_cell_size: if surfel_cell_size.is_finite() && surfel_cell_size > 0.0 { surfel_cell_size } else { 70.0 },
        surfel_count: records.len() as u32,
        probe_count: sector_probes.len() as u32,
        link_count: sector_links.len() as u32,
        flags: if sector_links.is_empty() { 0 } else { SECTOR_FLAG_LINKS }
            | if sector_probes.is_empty() { 0 } else { SECTOR_FLAG_SKY_VIS },
        reserved: [0; 6],
    };
    let mut bytes = Vec::new();
    bytes.extend_from_slice(bytemuck::bytes_of(&header));
    bytes.extend_from_slice(bytemuck::cast_slice(&records));
    bytes.extend_from_slice(bytemuck::cast_slice(&sector_probes));
    bytes.extend_from_slice(bytemuck::cast_slice(&sector_links));
    bytes
}

#[derive(Clone, Debug, Default)]
pub struct Sector {
    pub header: SectorHeader,
    pub records: Vec<SectorRecord>,
    pub probes: Vec<ProbeRecord>,
    pub links: Vec<LinkRecord>,
}

pub fn deserialize_sector(bytes: &[u8]) -> Option<Sector> {
    let header: SectorHeader = bytemuck::pod_read_unaligned(bytes.get(..64)?);
    if header.magic != SECTOR_MAGIC || header.version != SECTOR_VERSION {
        return None;
    }
    let (s, p, l) = (header.surfel_count as usize, header.probe_count as usize, header.link_count as usize);
    if bytes.len() != 64 + s * 32 + p * 144 + l * 12 {
        return None;
    }
    let read = |offset: usize, size: usize| -> &[u8] { &bytes[offset..offset + size] };
    let records: Vec<SectorRecord> =
        read(64, s * 32).chunks_exact(32).map(bytemuck::pod_read_unaligned).collect();
    let probes: Vec<ProbeRecord> =
        read(64 + s * 32, p * 144).chunks_exact(144).map(bytemuck::pod_read_unaligned).collect();
    let links: Vec<LinkRecord> =
        read(64 + s * 32 + p * 144, l * 12).chunks_exact(12).map(bytemuck::pod_read_unaligned).collect();
    if probes.iter().any(|probe| u64::from(probe.link_offset) + u64::from(probe.link_count) > links.len() as u64) {
        return None;
    }
    Some(Sector { header, records, probes, links })
}

/// `IsVoidProbe`: in an interior, a probe whose captures were mostly far depth stands outside the room.
pub fn is_void_probe(sky_share: f64, interior: bool, max_sky_share: f32) -> bool {
    interior && max_sky_share < 1.0 && sky_share >= f64::from(max_sky_share)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UP: [f32; 3] = [0.0, 0.0, 1.0];

    #[test]
    fn column_enumeration_honours_the_max_probes_ceiling_and_matches_the_in_game_mall_footprint() {
        let cfg = BakeConfig { cell_footprint: 9, probe_spacing: 70.0, max_probes: 64, ..Default::default() };
        let (columns, truncated) = enumerate_probe_columns(0.0, 0.0, &cfg);
        assert!(truncated);
        assert_eq!(columns.len(), 64);
        // The WhitespringMall01 bake log: centre [-6535,8214], 1936 columns.
        let (columns, truncated) = enumerate_probe_columns(-6535.0, 8214.0, &BakeConfig::default());
        assert!(!truncated);
        assert_eq!(columns.len(), 1936);
    }

    #[test]
    fn surfel_grid_rejects_non_finite_and_degenerate_samples() {
        let mut grid = SurfelGrid::new(70.0);
        assert!(!grid.add_sample([f32::NAN, 0.0, 0.0], UP, [1.0; 3]));
        assert!(!grid.add_sample([0.0; 3], [0.0; 3], [1.0; 3]));
        assert!(!grid.add_sample([1.0e9, 0.0, 0.0], UP, [1.0; 3]));
        assert_eq!(grid.cell_count(), 0);
        assert_eq!(grid.accepted, 0);
        assert_eq!(grid.rejected, 3);
    }

    #[test]
    fn deserialization_refuses_a_truncated_or_foreign_payload() {
        assert!(deserialize_sector(&[0u8; 8]).is_none());
        let mut grid = SurfelGrid::new(70.0);
        assert!(grid.add_sample([1.0; 3], UP, [1.0; 3]));
        let bytes = serialize_sector(0, 0, 70.0, &grid.snapshot(), &[], &[]);
        assert!(bytes.len() > 64);
        assert!(deserialize_sector(&bytes).is_some());
        let mut bad_magic = bytes.clone();
        bad_magic[0] ^= 0xFF;
        assert!(deserialize_sector(&bad_magic).is_none());
        assert!(deserialize_sector(&bytes[..bytes.len() - 1]).is_none());
        let mut v1 = bytes.clone();
        v1[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert!(deserialize_sector(&v1).is_none());
    }

    #[test]
    fn sector_round_trips_probes_and_links_and_keeps_only_its_own_sector() {
        let mut grid = SurfelGrid::new(70.0);
        assert!(grid.add_sample([100.0, 100.0, 50.0], UP, [1.0, 0.5, 0.25]));
        assert!(grid.add_sample([5000.0, 100.0, 50.0], UP, [0.0, 1.0, 0.0]));
        let snapshot = grid.snapshot();
        let mut links = Vec::new();
        let mut probes = Vec::new();
        let mut a = ProbeLinkAccumulator::new([200.0, 200.0, 120.0], 70.0);
        a.add_surfel_sample([100.0, 100.0, 50.0], 0.5);
        a.add_sky_sample([0.0, 0.0, 1.0], 0.5);
        probes.push(a.emit(256, &mut links));
        let mut b = ProbeLinkAccumulator::new([5000.0, 200.0, 120.0], 70.0);
        b.add_surfel_sample([5000.0, 100.0, 50.0], 0.5);
        probes.push(b.emit(256, &mut links));

        let bytes = serialize_sector(0, 0, 70.0, &snapshot, &probes, &links);
        let sector = deserialize_sector(&bytes).expect("round trip");
        assert_eq!(sector.header.version, SECTOR_VERSION);
        assert_eq!((sector.header.surfel_count, sector.header.probe_count, sector.header.link_count), (1, 1, 1));
        assert_ne!(sector.header.flags & SECTOR_FLAG_LINKS, 0);
        assert_ne!(sector.header.flags & SECTOR_FLAG_SKY_VIS, 0);
        assert_eq!((sector.probes[0].link_offset, sector.probes[0].link_count), (0, 1));
        assert_eq!(bytes.len(), 64 + 32 + 144 + 12);
        let probe_key = key_for(&sector.probes[0].position, 70.0);
        let surfel_key = key_for(&[100.0, 100.0, 50.0], 70.0);
        let d = sector.links[0].cell_delta;
        assert_eq!(probe_key.x + i32::from(d[0]), surfel_key.x);
        assert_eq!(probe_key.y + i32::from(d[1]), surfel_key.y);
        assert_eq!(probe_key.z + i32::from(d[2]), surfel_key.z);
        // Half the measured sphere-share was sky, all of it in octant 0 (+x... bit clear) for the up ray.
        assert!((sector.probes[0].coverage - 1.0 / 12.566_371).abs() < 1e-6);
    }

    #[test]
    fn direction_codec_round_trips_within_a_hundredth_of_a_degree_and_octant_bit_set_means_negative() {
        for dir in [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.3, -0.4, -0.866], [-0.577, 0.577, 0.577], [0.0, 0.0, -1.0]] {
            let back = unpack_direction(pack_direction(dir));
            let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2] as f32).sqrt();
            let dot: f32 = (0..3).map(|c| back[c] * dir[c] / len).sum();
            assert!(dot > 0.999_999, "{dir:?} -> {back:?}");
        }
        assert_eq!(pack_direction([0.0; 3]), [0, 0]);
        assert_eq!(octant_of([1.0, 1.0, 1.0]), 0);
        assert_eq!(octant_of([-1.0, 1.0, 1.0]), 1);
        assert_eq!(octant_of([1.0, -1.0, 1.0]), 2);
        assert_eq!(octant_of([1.0, 1.0, -1.0]), 4);
    }

    #[test]
    fn file_names_match_the_runtime() {
        let tag = bake_space_tag(true, "SeventySix.esm", 0x62781C);
        assert_eq!(sector_file_name(&tag, -1, 2), "int-seventysix.esm-62781c@sector_-0001_+0002.tbk");
        assert_eq!(sector_file_name(&tag, 0, -12), "int-seventysix.esm-62781c@sector_+0000_-0012.tbk");
    }

    #[test]
    fn cells_handed_to_emit_with_count_like_held_ones() {
        let samples: Vec<([f32; 3], f32)> =
            (0..40).map(|i| ([100.0 + 71.0 * i as f32, 50.0 * (i % 7) as f32, -30.0 * (i % 5) as f32], 0.01 + 0.001 * (i % 9) as f32)).collect();
        let mut held = ProbeLinkAccumulator::new([0.0; 3], 70.0);
        for &(p, sa) in &samples {
            held.add_surfel_sample(p, sa);
        }
        let mut split = ProbeLinkAccumulator::new([0.0; 3], 70.0);
        let mut handed = ProbeLinkAccumulator::new([0.0; 3], 70.0);
        for (i, &(p, sa)) in samples.iter().enumerate() {
            if i % 2 == 0 { split.add_surfel_sample(p, sa) } else { handed.add_surfel_sample(p, sa) }
        }
        let cells = handed.cells.iter().map(|(k, a)| (*k, a.weight, a.direction_sum)).collect();
        // The octant sums are the CPU's; only cells move.
        split.octant_surfel = held.octant_surfel;
        split.octant_distance = held.octant_distance;
        split.octant_distance_sq = held.octant_distance_sq;
        split.total_solid_angle = held.total_solid_angle;
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let (pa, pb) = (held.emit(8, &mut a), split.emit_with(cells, 8, &mut b));
        assert_eq!(a, b);
        assert_eq!(pa.link_count, 8);
        assert!((pa.unlinked_weight - pb.unlinked_weight).abs() <= pa.unlinked_weight * 1e-6);
    }

    #[test]
    fn top_k_cut_records_the_dropped_weight() {
        let mut acc = ProbeLinkAccumulator::new([0.0; 3], 70.0);
        acc.add_surfel_sample([100.0, 0.0, 0.0], 0.3);
        acc.add_surfel_sample([0.0, 300.0, 0.0], 0.2);
        acc.add_surfel_sample([0.0, 0.0, -500.0], 0.1);
        let mut links = Vec::new();
        let probe = acc.emit(2, &mut links);
        assert_eq!(probe.link_count, 2);
        assert_eq!(links[0].weight, 65535);
        assert!((probe.unlinked_weight - 0.1 / 12.566_371).abs() < 1e-7);
        assert!(probe.octant_distance[4] > 499.0 && probe.sky_vis.iter().all(|&s| s == 0.0));
    }

    /// The GPU fold hands the CPU per-cell sums; folding those must give what the per-sample port gives.
    #[test]
    fn cell_sums_fold_like_the_per_sample_port() {
        let probe = [10.0, -20.0, 30.0];
        let (mut grid_a, mut grid_b) = (SurfelGrid::new(70.0), SurfelGrid::new(70.0));
        let (mut acc_a, mut acc_b) = (ProbeLinkAccumulator::new(probe, 70.0), ProbeLinkAccumulator::new(probe, 70.0));
        let mut cells: std::collections::BTreeMap<(i32, i32, i32, i32), ([f64; 9], u32, [f64; 4])> = Default::default();
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        for i in 0..2000 {
            let sa = 1.0e-4 * (1.0 + next());
            if i % 5 == 0 {
                let dir = [next() - 0.5, next() - 0.5, next() - 0.5];
                acc_a.add_sky_sample(dir, sa);
                acc_b.add_octant(octant_of(dir), f64::from(sa), 0.0, 0.0, 0.0);
                continue;
            }
            let p = [next() * 400.0 - 200.0, next() * 400.0 - 200.0, next() * 200.0];
            let n = [next() - 0.5, next() - 0.5, next() * 0.3 + 0.1];
            let albedo = [next(), next(), next()];
            assert!(grid_a.add_sample(p, n, albedo));
            acc_a.add_surfel_sample(p, sa);
            let k = key_for_facing(&p, 70.0, &n);
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            let entry = cells.entry((k.x, k.y, k.z, k.facing)).or_default();
            for c in 0..3 {
                entry.0[c] += f64::from(p[c]);
                entry.0[3 + c] += f64::from(n[c] / len);
                entry.0[6 + c] += f64::from(albedo[c]);
            }
            entry.1 += 1;
            let delta: [f32; 3] = std::array::from_fn(|c| p[c] - probe[c]);
            let d = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
            let dir = delta.map(|c| c / d);
            entry.2[0] += f64::from(sa);
            for c in 0..3 {
                entry.2[1 + c] += f64::from(dir[c]) * f64::from(sa);
            }
            let (sa, d) = (f64::from(sa), f64::from(d));
            acc_b.add_octant(octant_of(dir), 0.0, sa, d * sa, d * d * sa);
        }
        for ((x, y, z, facing), (sums, samples, link)) in cells {
            let key = SurfelCellKey { x, y, z, facing };
            grid_b.add_cell(key, samples, [sums[0], sums[1], sums[2]], [sums[3], sums[4], sums[5]], [sums[6], sums[7], sums[8]]);
            acc_b.add_cell(key, link[0], [link[1], link[2], link[3]]);
        }
        assert_eq!(grid_a.accepted, grid_b.accepted);
        let (a, b) = (grid_a.snapshot(), grid_b.snapshot());
        assert_eq!(a.len(), b.len());
        for ((ka, sa), (kb, sb)) in a.iter().zip(&b) {
            assert_eq!((ka, sa.samples), (kb, sb.samples));
            for c in 0..3 {
                assert!((sa.position[c] - sb.position[c]).abs() < 1e-3);
                assert!((sa.normal[c] - sb.normal[c]).abs() < 1e-5 && (sa.albedo[c] - sb.albedo[c]).abs() < 1e-5);
            }
        }
        let (mut links_a, mut links_b) = (Vec::new(), Vec::new());
        let (pa, pb) = (acc_a.emit(256, &mut links_a), acc_b.emit(256, &mut links_b));
        assert_eq!(links_a.len(), links_b.len());
        for (la, lb) in links_a.iter().zip(&links_b) {
            assert_eq!(la.cell_delta, lb.cell_delta);
            assert!(la.weight.abs_diff(lb.weight) <= 1);
        }
        assert!((pa.coverage - pb.coverage).abs() < 1e-6 && (pa.unlinked_weight - pb.unlinked_weight).abs() < 1e-6);
        for o in 0..OCTANTS {
            assert!((pa.sky_vis[o] - pb.sky_vis[o]).abs() < 1e-5);
            assert!((pa.octant_distance[o] - pb.octant_distance[o]).abs() < 1e-2);
        }
    }
}
