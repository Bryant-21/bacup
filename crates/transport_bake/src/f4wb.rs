//! F4FS world-bake files (`.f4wb`): the 64-byte common header, the provenance block and the product payloads. All
//! values little-endian.

use anyhow::{Result, ensure};

pub const PRODUCT_SKYVIS: u32 = 1;
pub const PRODUCT_FOG: u32 = 2;
pub const PRODUCT_SOLID: u32 = 3;
pub const PRODUCT_POROUS: u32 = 4;
pub const PRODUCT_REFS: u32 = 5;
pub const LAYOUT_ID: u32 = 1;

/// One plugin that contributed a counted record: lowercase file name and its size in bytes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Contributor {
    pub name: String,
    pub size: u64,
}

pub struct Provenance {
    pub plugins: Vec<Contributor>,
    pub baker: String,
    /// The "bake UTC time" field, in Unix seconds.
    pub time: u64,
}

impl Provenance {
    fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend((self.plugins.len() as u32).to_le_bytes());
        for plugin in &self.plugins {
            out.extend((plugin.name.len() as u16).to_le_bytes());
            out.extend(plugin.name.as_bytes());
            out.extend(plugin.size.to_le_bytes());
        }
        out.extend((self.baker.len() as u16).to_le_bytes());
        out.extend(self.baker.as_bytes());
        out.extend(self.time.to_le_bytes());
        out
    }
}

pub fn file(product: u32, world_local_id: u32, plugin: &str, provenance: &Provenance, payload: &[u8]) -> Result<Vec<u8>> {
    let plugin = plugin.to_ascii_lowercase();
    ensure!(plugin.len() <= 32, "plugin name {plugin} is longer than the header's 32 bytes");
    let provenance = provenance.bytes();
    let mut out = Vec::with_capacity(64 + provenance.len() + payload.len());
    out.extend(b"F4WB");
    out.extend(product.to_le_bytes());
    out.extend(LAYOUT_ID.to_le_bytes());
    out.extend(world_local_id.to_le_bytes());
    let mut name = [0u8; 32];
    name[..plugin.len()].copy_from_slice(plugin.as_bytes());
    out.extend(name);
    out.extend((provenance.len() as u32).to_le_bytes());
    out.extend(u32::try_from(payload.len())?.to_le_bytes());
    out.extend(xxh64(payload, 0).to_le_bytes());
    debug_assert_eq!(out.len(), 64);
    out.extend(provenance);
    out.extend(payload);
    Ok(out)
}

/// `<BakeSpaceTag>@<product>.f4wb`.
pub fn file_name(tag: &str, product: &str) -> String {
    format!("{tag}@{product}.f4wb")
}

pub struct SkyVis {
    pub width: u32,
    pub height: u32,
    pub origin: [f32; 2],
    pub texel: f32,
    pub z_min: f32,
    pub z_range: f32,
    /// RGBA8 per texel, row 0 = south, column 0 = west.
    pub base: Vec<[u8; 4]>,
    pub ground: Vec<u16>,
    /// Per 16x16 block, row-major: 0 or a 1-based index into `records`.
    pub level_index: Vec<u32>,
    /// 256 texels x 3 level words each.
    pub records: Vec<[u32; 768]>,
}

impl SkyVis {
    pub fn payload(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + self.base.len() * 6 + self.records.len() * 768 * 4 + self.level_index.len() * 4 + 16);
        out.extend(self.width.to_le_bytes());
        out.extend(self.height.to_le_bytes());
        for v in [self.origin[0], self.origin[1], self.texel, self.z_min, self.z_range] {
            out.extend(v.to_le_bytes());
        }
        out.extend(0u32.to_le_bytes());
        out.extend(self.base.iter().flatten());
        out.extend(self.ground.iter().flat_map(|g| g.to_le_bytes()));
        if !self.records.is_empty() {
            out.extend(b"LVLS");
            out.extend(self.width.div_ceil(16).to_le_bytes());
            out.extend(self.height.div_ceil(16).to_le_bytes());
            out.extend((self.records.len() as u32).to_le_bytes());
            out.extend(self.level_index.iter().flat_map(|i| i.to_le_bytes()));
            out.extend(self.records.iter().flatten().flat_map(|w| w.to_le_bytes()));
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RefEntry {
    /// Index into the provenance plugin list.
    pub plugin: u16,
    pub local_id: u32,
    /// 1 solid, 2 porous.
    pub class: u8,
    /// 1: in the `skyvis` object tops.
    pub flags: u8,
    /// Voxel box: min inclusive, max exclusive.
    pub aabb: [i32; 6],
    pub transform_hash: u32,
}

/// The `refs` payload: count, then the entries sorted by (plugin, local id).
pub fn refs_payload(refs: &[RefEntry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + refs.len() * 36);
    out.extend((refs.len() as u32).to_le_bytes());
    for r in refs {
        out.extend(r.plugin.to_le_bytes());
        out.extend(r.local_id.to_le_bytes());
        out.extend([r.class, r.flags]);
        out.extend(r.aabb.iter().flat_map(|v| v.to_le_bytes()));
        out.extend(r.transform_hash.to_le_bytes());
    }
    out
}

const P1: u64 = 0x9E37_79B1_85EB_CA87;
const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const P3: u64 = 0x1656_67B1_9E37_79F9;
const P4: u64 = 0x85EB_CA77_C2B2_AE63;
const P5: u64 = 0x27D4_EB2F_1656_67C5;

fn round(acc: u64, input: u64) -> u64 {
    acc.wrapping_add(input.wrapping_mul(P2)).rotate_left(31).wrapping_mul(P1)
}

fn merge(acc: u64, value: u64) -> u64 {
    (acc ^ round(0, value)).wrapping_mul(P1).wrapping_add(P4)
}

pub fn xxh64(data: &[u8], seed: u64) -> u64 {
    let u64_at = |c: &[u8]| u64::from_le_bytes(c[..8].try_into().unwrap());
    let mut rest = data;
    let mut h = if data.len() >= 32 {
        let mut v = [seed.wrapping_add(P1).wrapping_add(P2), seed.wrapping_add(P2), seed, seed.wrapping_sub(P1)];
        while rest.len() >= 32 {
            for (i, lane) in v.iter_mut().enumerate() {
                *lane = round(*lane, u64_at(&rest[i * 8..]));
            }
            rest = &rest[32..];
        }
        let h = v[0].rotate_left(1).wrapping_add(v[1].rotate_left(7)).wrapping_add(v[2].rotate_left(12)).wrapping_add(v[3].rotate_left(18));
        v.iter().fold(h, |h, &lane| merge(h, lane))
    } else {
        seed.wrapping_add(P5)
    };
    h = h.wrapping_add(data.len() as u64);
    while rest.len() >= 8 {
        h = (h ^ round(0, u64_at(rest))).rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        rest = &rest[8..];
    }
    if rest.len() >= 4 {
        let k = u64::from(u32::from_le_bytes(rest[..4].try_into().unwrap()));
        h = (h ^ k.wrapping_mul(P1)).rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
        rest = &rest[4..];
    }
    for &byte in rest {
        h = (h ^ u64::from(byte).wrapping_mul(P5)).rotate_left(11).wrapping_mul(P1);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(P2);
    h ^= h >> 29;
    h = h.wrapping_mul(P3);
    h ^ (h >> 32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xxh64_matches_the_reference_vectors() {
        assert_eq!(xxh64(b"", 0), 0xEF46_DB37_51D8_E999);
        assert_eq!(xxh64(b"abc", 0), 0x44BC_2CF5_AD77_0999);
        assert_eq!(xxh64(b"Nobody inspects the spammish repetition", 0), 0xFBCE_A83C_8A37_8BF1);
    }

    #[test]
    fn header_is_64_bytes_and_hashes_the_payload() {
        let provenance = Provenance { plugins: vec![Contributor { name: "a.esm".into(), size: 7 }], baker: "b".into(), time: 9 };
        let bytes = file(PRODUCT_SKYVIS, 0x3C, "Fallout4.esm", &provenance, b"payload").unwrap();
        assert_eq!(&bytes[0..4], b"F4WB");
        assert_eq!(&bytes[16..28], b"fallout4.esm");
        let p = u32::from_le_bytes(bytes[48..52].try_into().unwrap()) as usize;
        assert_eq!(p, 4 + 2 + 5 + 8 + 2 + 1 + 8);
        assert_eq!(u32::from_le_bytes(bytes[52..56].try_into().unwrap()), 7);
        assert_eq!(u64::from_le_bytes(bytes[56..64].try_into().unwrap()), xxh64(b"payload", 0));
        assert_eq!(&bytes[64 + p..], b"payload");
    }
}
