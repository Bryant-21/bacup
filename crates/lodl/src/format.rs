//! Constants, the little-endian buffer and the plane store every water plane shares (`lodtfile.h`, `lodtPackPlane`).

use std::io::Write;

pub const MAGIC: [u8; 4] = *b"LODT";

pub const HEADER_V1: usize = 0x98;
pub const HEADER_V2: usize = 0xA0;
pub const HEADER_V3: usize = 0x100;
pub const HEADER_V4: usize = 0x110;
/// Version 5: version 4 plus the plugin table (0x110 u64 offset, 0x118 u32 count, 0x11C reserved). Every form id the
/// file stores is then LOCAL, `(plugin table index << 24) | the record's 24-bit local id`, so the file names the same
/// records whatever the load order (F4FS's form-spec rule, `Plugin.esm|0xLOCALID`).
pub const HEADER_V5: usize = 0x120;
/// A version-3 file written before the surface offset grew the header to 0x100 still opens: the reader's floor.
pub const HEADER_V3_OLD: usize = 0xF8;
pub const VERSION_MIN: u32 = 1;
pub const VERSION_MAX: u32 = 5;
/// The terrain TEXTURE file's magic (`.lodt`), which a reader names instead of misparsing.
pub const LODTEX_MAGIC: [u8; 4] = *b"LDTX";

pub fn header_bytes(version: u32) -> usize {
    match version {
        1 => HEADER_V1,
        2 => HEADER_V2,
        3 => HEADER_V3,
        4 => HEADER_V4,
        5 => HEADER_V5,
        _ => 0,
    }
}

pub const SECT_COLOUR: u32 = 1 << 0;
pub const SECT_GROUNDCOVER: u32 = 1 << 1;
pub const SECT_AO: u32 = 1 << 2;
pub const SECT_WATER: u32 = 1 << 3;
pub const SECT_BODIES: u32 = 1 << 4;
pub const SECT_FLOW: u32 = 1 << 5;
pub const SECT_SHORE: u32 = 1 << 6;
pub const SECT_STROKE: u32 = 1 << 7;
pub const SECT_DYE: u32 = 1 << 8;
pub const SECT_SURFACE: u32 = 1 << 9;
pub const SECT_SKY: u32 = 1 << 10;
pub const SECT_KNOWN: u32 = (SECT_SKY << 1) - 1;

pub const BODY_RECORD_BYTES: usize = 48;
pub const SHORE_QUANTUM: f32 = 32.0;
pub const WATER_TYPE_DEFAULT: u16 = 0xFFFF;
pub const CELL_HAS_WATER: u16 = 1 << 0;
pub const CELL_HAS_LAND: u16 = 1 << 1;

/// Flow word speed encodings (header 0xCC, `lodtflowcode.h`).
pub const FLOW_ENC_LINEAR: u32 = 0;
pub const FLOW_ENC_LOG: u32 = 1;
pub const FLOW_ENC_LOG34: u32 = 2;
/// Confidence nibble of a texel the writer solved per texel (WWE's potential solve, or a source flowmap here).
pub const FLOW_SOLVED_CONFIDENCE: u16 = 8;

/// World units -> the stored height word, the one encoding every plane uses.
pub fn height_word(h: f64, quantum: f64) -> u16 {
    (h / quantum + 32767.0 + 0.5).floor().clamp(0.0, 65535.0) as u16
}

pub fn height_of_word(word: u16, quantum: f64) -> f64 {
    (f64::from(word) - 32767.0) * quantum
}

/// Little-endian appender.
#[derive(Default)]
pub struct Buf(pub Vec<u8>);

impl Buf {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i16(&mut self, v: i16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn patch32(&mut self, at: usize, v: u32) {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    pub fn patch64(&mut self, at: usize, v: u64) {
        self.0[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
}

/// A plain zlib stream (RFC 1950) at level 9, as the blocks and plane tiles store it.
pub fn zlib(raw: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    e.write_all(raw).expect("in-memory write");
    e.finish().expect("in-memory write")
}

/// One tiled plane packed at absolute file offset `base`: 32 B head, a 16 B directory entry a tile (offset, csize,
/// usize), then the zlib tiles. A tile whose samples are all equal is UNIFORM: csize 0 and the sample in usize.
/// `fill(tx, ty, out)` writes one tile, row 0 south. Returns the bytes and the uniform tile count.
pub fn pack_plane(
    tiles_x: usize,
    tiles_y: usize,
    tile_edge: usize,
    bytes_per_sample: usize,
    base: u64,
    mut fill: impl FnMut(usize, usize, &mut [u8]),
) -> (Vec<u8>, usize) {
    let n_tiles = tiles_x * tiles_y;
    let dir_bytes = n_tiles * 16;
    let mut head = Buf::default();
    head.u32(tiles_x as u32);
    head.u32(tiles_y as u32);
    head.u32(tile_edge as u32);
    head.u32(bytes_per_sample as u32);
    head.u64(base + 32);
    head.u64(base + 32 + dir_bytes as u64);
    let mut dir = Buf::default();
    let mut data = Vec::new();
    let mut pos = base + 32 + dir_bytes as u64;
    let mut raw = vec![0u8; tile_edge * tile_edge * bytes_per_sample];
    let mut uniform = 0;
    for ty in 0..tiles_y {
        for tx in 0..tiles_x {
            raw.fill(0);
            fill(tx, ty, &mut raw);
            let first = &raw[..bytes_per_sample];
            if raw.chunks_exact(bytes_per_sample).all(|s| s == first) {
                let v = first.iter().enumerate().fold(0u32, |v, (c, &b)| v | u32::from(b) << (8 * c));
                dir.u64(0);
                dir.u32(0);
                dir.u32(v);
                uniform += 1;
                continue;
            }
            let z = zlib(&raw);
            dir.u64(pos);
            dir.u32(z.len() as u32);
            dir.u32(raw.len() as u32);
            pos += z.len() as u64;
            data.extend_from_slice(&z);
        }
    }
    let mut out = head.0;
    out.extend_from_slice(&dir.0);
    out.extend_from_slice(&data);
    (out, uniform)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_tile_keeps_its_sample_in_the_directory() {
        let (bytes, uniform) = pack_plane(2, 1, 4, 2, 1000, |tx, _, out| {
            for (i, s) in out.chunks_exact_mut(2).enumerate() {
                s.copy_from_slice(&(if tx == 0 { 7u16 } else { i as u16 }).to_le_bytes());
            }
        });
        assert_eq!(uniform, 1);
        let entry0 = &bytes[32..48];
        assert_eq!(u32::from_le_bytes(entry0[8..12].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(entry0[12..16].try_into().unwrap()), 7);
        let entry1 = &bytes[48..64];
        assert_eq!(u64::from_le_bytes(entry1[..8].try_into().unwrap()), 1000 + 32 + 32);
    }
}
