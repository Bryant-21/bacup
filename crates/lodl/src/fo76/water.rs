//! FO76's own flowmaps (`flow.X.Y.dds`) and the placed water meshes, in world space.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bsarchive_native::archive_api::ArchiveReader;
use glam::{Mat3, Mat4, Vec3};
use nif_core_native::model::{NifBlock, NifFile};
use nif_core_native::operations::access::ref_list;
use nif_core_native::operations::shape_geometry::{
    block_at, extract_legacy_shape, extract_modern_shape, is_tri_based, is_type, local_transform, scale_of,
    uses_legacy_shape_data,
};

use super::plugin::Placed;
use crate::water::SlopedWater;

pub const CELL_UNITS: f64 = 4096.0;
const STILL: f32 = 0.1;
/// Height span under which a placed mesh may count as flat (with every face level).
const FLAT_SPAN: f32 = 8.0;

/// One flowmap: (east, north) a pixel, row 0 the cell's NORTH edge.
pub struct Flowmap {
    pub width: usize,
    pub height: usize,
    pub flow: Vec<[f32; 2]>,
}

/// Uncompressed 32-bit (no FourCC): byte 0 = east, byte 1 = north, value / 127.5 - 1, 128 = still. The top mip only.
/// The extracted Appalachia files declare RGBA masks (R 0xFF, G 0xFF00), so byte 0 is red. Bytes 0-1 are unit
/// direction vectors about 127.5; bytes 2-3 sit at 127 almost everywhere and are not the flow.
pub fn decode_flowmap(bytes: &[u8]) -> Option<Flowmap> {
    if bytes.len() < 128 || &bytes[..4] != b"DDS " {
        return None;
    }
    let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
    let (height, width) = (u32_at(12) as usize, u32_at(16) as usize);
    if u32_at(84) != 0 || u32_at(88) != 32 {
        return None;
    }
    let px = bytes.get(128..128 + width * height * 4)?;
    let flow = px.chunks_exact(4).map(|p| [f32::from(p[0]) / 127.5 - 1.0, f32::from(p[1]) / 127.5 - 1.0]).collect();
    Some(Flowmap { width, height, flow })
}

impl Flowmap {
    /// The nearest pixel's flow at (east, north) in 0..1 of the cell; None = still.
    pub fn at(&self, east: f64, north: f64) -> Option<(f32, f32)> {
        let x = ((east * self.width as f64) as isize).clamp(0, self.width as isize - 1) as usize;
        let row = (((1.0 - north) * self.height as f64) as isize).clamp(0, self.height as isize - 1) as usize;
        let [e, n] = self.flow[row * self.width + x];
        (e.hypot(n) >= STILL).then_some((e, n))
    }
}

/// Every `flow.X.Y.dds` under `dir`, decoded once and keyed by cell.
pub fn load_flowmaps(dir: &Path) -> HashMap<(i32, i32), Flowmap> {
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        let Some(xy) = name.strip_prefix("flow.").and_then(|n| n.strip_suffix(".dds")) else { continue };
        let Some((x, y)) = xy.split_once('.') else { continue };
        let (Ok(x), Ok(y)) = (x.parse::<i32>(), y.parse::<i32>()) else { continue };
        if let Some(map) = std::fs::read(e.path()).ok().and_then(|b| decode_flowmap(&b)) {
            out.insert((x, y), map);
        }
    }
    out
}

pub fn flow_at(maps: &HashMap<(i32, i32), Flowmap>, x: f64, y: f64) -> Option<(f32, f32)> {
    let (cx, cy) = ((x / CELL_UNITS).floor(), (y / CELL_UNITS).floor());
    let map = maps.get(&(cx as i32, cy as i32))?;
    map.at(x / CELL_UNITS - cx, y / CELL_UNITS - cy)
}

/// Loose files then archives, in `--data` order; meshes only.
pub struct Assets {
    dirs: Vec<PathBuf>,
    archives: Vec<Vec<PathBuf>>,
    open: HashMap<PathBuf, Option<ArchiveReader>>,
}

impl Assets {
    pub fn new(dirs: &[PathBuf]) -> Self {
        let archives = dirs
            .iter()
            .map(|d| {
                let mut v: Vec<PathBuf> = std::fs::read_dir(d)
                    .map(|it| it.flatten().map(|e| e.path()).collect())
                    .unwrap_or_default();
                v.retain(|p| {
                    let n = p.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
                    n.ends_with(".ba2") && !n.contains("textures")
                });
                v.sort();
                v
            })
            .collect();
        Self { dirs: dirs.to_vec(), archives, open: HashMap::new() }
    }

    pub fn read(&mut self, rel: &str) -> Option<Vec<u8>> {
        for (d, archives) in self.dirs.iter().zip(&self.archives) {
            if let Ok(b) = std::fs::read(d.join(rel)) {
                return Some(b);
            }
            for a in archives {
                let reader = self.open.entry(a.clone()).or_insert_with(|| ArchiveReader::open(a).ok());
                if let Some(b) = reader.as_ref().and_then(|r| r.read_file(rel).ok()) {
                    return Some(b);
                }
            }
        }
        None
    }
}

/// A NIF's triangles in model space, nine floats each; None = unreadable.
pub fn model_triangles(bytes: &[u8]) -> Option<Vec<f32>> {
    let nif = NifFile::from_bytes(bytes, None).ok()?;
    let mut tris = Vec::new();
    if let Some(root) = nif.blocks.first() {
        walk(&nif, root, Mat4::IDENTITY, &mut tris, 0);
    }
    Some(tris)
}

fn walk(nif: &NifFile, block: &NifBlock, parent: Mat4, out: &mut Vec<f32>, depth: usize) {
    if depth > 64 {
        return;
    }
    if is_tri_based(&block.type_name) {
        let shape = if uses_legacy_shape_data(block) { extract_legacy_shape(nif, block) } else { extract_modern_shape(nif, block) };
        if let Some(s) = shape {
            let m = parent * s.transform;
            for t in &s.tris {
                for &i in t {
                    let Some(v) = s.verts.get(i as usize) else { continue };
                    out.extend_from_slice(&m.transform_point3(Vec3::from(*v)).to_array());
                }
            }
            out.truncate(out.len() - out.len() % 9);
        }
    } else if is_type(&block.type_name, "NiNode") {
        let scale = scale_of(block.get_field("Scale")).filter(|s| *s != 0.0).unwrap_or(1.0);
        let m = parent * local_transform(block.get_field("Translation"), block.get_field("Rotation"), scale);
        for id in ref_list(block.get_field("Children")) {
            if let Some(child) = block_at(nif, id) {
                walk(nif, child, m, out, depth + 1);
            }
        }
    }
}

/// A FO4 reference's rotation, XYZ Euler as the engine applies it: Rx(-x) Ry(-y) Rz(-z).
pub fn ref_rotation(rot: [f32; 3]) -> Mat3 {
    Mat3::from_rotation_x(-rot[0]) * Mat3::from_rotation_y(-rot[1]) * Mat3::from_rotation_z(-rot[2])
}

pub fn place(local: &[f32], p: &Placed) -> Vec<f32> {
    let r = ref_rotation(p.rot);
    let pos = Vec3::from(p.pos);
    local.chunks_exact(3).flat_map(|v| (pos + r * (Vec3::new(v[0], v[1], v[2]) * p.scale)).to_array()).collect()
}

/// Flat: under `FLAT_SPAN` of height AND every (non-degenerate) face's normal vertical within 1e-4.
pub fn is_flat(tris: &[f32]) -> bool {
    let (lo, hi) = tris.chunks_exact(3).fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v[2]), hi.max(v[2])));
    if hi - lo >= FLAT_SPAN {
        return false;
    }
    tris.chunks_exact(9).all(|t| {
        let t: Vec<f64> = t.iter().map(|&v| f64::from(v)).collect();
        let (ux, uy, uz) = (t[3] - t[0], t[4] - t[1], t[5] - t[2]);
        let (vx, vy, vz) = (t[6] - t[0], t[7] - t[1], t[8] - t[2]);
        let (nx, ny, nz) = (uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx);
        let len = (nx * nx + ny * ny + nz * nz).sqrt();
        len < 1e-9 || (nx * nx + ny * ny).sqrt() <= 1e-4 * len
    })
}

/// The sloped meshes and the census line.
pub fn sloped(placed: &[Placed], assets: &mut Assets) -> (Vec<SlopedWater>, String) {
    let mut models: HashMap<String, Option<Vec<f32>>> = HashMap::new();
    let (mut flat, mut fail, mut empty) = (0, 0, 0);
    let mut out = Vec::new();
    for p in placed {
        let rel = format!("meshes/{}", p.model.replace('\\', "/").to_ascii_lowercase());
        let local = models.entry(rel.clone()).or_insert_with(|| assets.read(&rel).and_then(|b| model_triangles(&b)));
        let Some(local) = local else {
            fail += 1;
            continue;
        };
        if local.len() < 9 {
            empty += 1;
            continue;
        }
        let tris = place(local, p);
        if is_flat(&tris) {
            flat += 1;
            continue;
        }
        out.push(SlopedWater { tris, form: p.water });
    }
    let mut note = format!(
        "placed water: {} ref(s) found, {flat} flat ignored, {} sloped used, {fail} mesh load failure(s)",
        placed.len(),
        out.len()
    );
    if empty > 0 {
        note += &format!(", {empty} with no triangles");
    }
    (out, note)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dds(w: u32, h: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut out = vec![0u8; 128];
        out[..4].copy_from_slice(b"DDS ");
        out[12..16].copy_from_slice(&h.to_le_bytes());
        out[16..20].copy_from_slice(&w.to_le_bytes());
        out[88..92].copy_from_slice(&32u32.to_le_bytes());
        // the masks the extracted files carry: RGBA
        out[92..96].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        out[96..100].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        out[100..104].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        for row in 0..h {
            for x in 0..w {
                out.extend_from_slice(&pixel(x, row));
            }
        }
        out
    }

    #[test]
    fn flowmap_blue_is_east_green_is_north_row_zero_is_north() {
        // top (north) half flows east, bottom half north, one still pixel at the far south-east
        let map = decode_flowmap(&dds(8, 8, |x, row| match (x, row) {
            (7, 7) => [128, 128, 0, 255],
            (_, r) if r < 4 => [255, 128, 0, 255],
            _ => [128, 255, 0, 255],
        }))
        .unwrap();
        let (e, n) = map.at(0.5, 0.9).unwrap();
        assert!(e > 0.99 && n.abs() < 0.01, "{e} {n}");
        let (e, n) = map.at(0.5, 0.1).unwrap();
        assert!(n > 0.99 && e.abs() < 0.01, "{e} {n}");
        assert_eq!(map.at(0.99, 0.01), None);
        let mut maps = HashMap::new();
        maps.insert((-2, 3), map);
        assert!(flow_at(&maps, -2.0 * 4096.0 + 2048.0, 3.0 * 4096.0 + 4000.0).unwrap().0 > 0.99);
        assert_eq!(flow_at(&maps, 0.0, 0.0), None);
    }

    #[test]
    fn placement_rotates_then_translates() {
        let p = Placed { model: String::new(), water: 0, pos: [10.0, 20.0, 30.0], rot: [0.0, 0.0, std::f32::consts::FRAC_PI_2], scale: 2.0 };
        let v = place(&[1.0, 0.0, 0.0], &p);
        // FO4 refs turn clockwise seen from above for a positive Z angle: +X goes to -Y
        assert!((v[0] - 10.0).abs() < 1e-4 && (v[1] - 18.0).abs() < 1e-4 && (v[2] - 30.0).abs() < 1e-4, "{v:?}");
    }
}
