//! Starfield embedded `NVNM` (v17) to FO4 v15.

use conv_core::error::ConversionError;
use esp_authoring_core::nvnm::parse_nvnm;

const STARFIELD_NVNM_VERSION: u32 = 17;
const FO4_NVNM_VERSION: u32 = 15;
const STARFIELD_EMBEDDED_VERTEX_SIZE: usize = 16;
const STARFIELD_NAVM_VERTEX_SIZE: usize = 12;
const TRIANGLE_SIZE: usize = 21;
const EDGE_LINK_SIZE: usize = 11;
const DOOR_TRIANGLE_SIZE: usize = 10;
const STARFIELD_COVER_SIZE: usize = 12;
const COVER_MAPPING_SIZE: usize = 4;
const WAYPOINT_SIZE: usize = 18;
const STARFIELD_TRAILER_SIZE: usize = 4;
const STARFIELD_TRAILER_EXTENSION_SIZE: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VertexLayout {
    Embedded16,
    Navm12,
    NoVertices,
}

pub(crate) fn convert_nvnm_to_fo4(bytes: &[u8], scale: f32) -> Result<Vec<u8>, ConversionError> {
    select_nvnm_layout(bytes, scale).map(|(output, _)| output)
}

fn select_nvnm_layout(bytes: &[u8], scale: f32) -> Result<(Vec<u8>, VertexLayout), ConversionError> {
    let embedded = convert_nvnm_layout(bytes, scale, STARFIELD_EMBEDDED_VERTEX_SIZE);
    let navm = convert_nvnm_layout(bytes, scale, STARFIELD_NAVM_VERTEX_SIZE);
    match (embedded, navm) {
        (Ok(embedded), Err(_)) => Ok((embedded, VertexLayout::Embedded16)),
        (Err(_), Ok(navm)) => Ok((navm, VertexLayout::Navm12)),
        (Ok(embedded), Ok(navm)) if embedded == navm => Ok((embedded, VertexLayout::NoVertices)),
        (Ok(_), Ok(_)) => Err(
            ConversionError::InvalidData("ambiguous Starfield NVNM layout: both 12-byte and 16-byte vertex rows validate"
                .to_string()),
        ),
        (Err(embedded_error), Err(navm_error)) => Err(ConversionError::Unsupported(format!(
            "unsupported Starfield NVNM layout (16-byte vertices: {embedded_error}; \
             12-byte vertices: {navm_error})"
        ))),
    }
}

fn convert_nvnm_layout(bytes: &[u8], scale: f32, vertex_size: usize) -> Result<Vec<u8>, ConversionError> {
    let mut input = Cursor::new(bytes);
    let version = input.u32("version")?;
    if version != STARFIELD_NVNM_VERSION {
        return Err(ConversionError::Unsupported(format!(
            "unsupported Starfield NVNM version {version} (expected {STARFIELD_NVNM_VERSION})"
        )));
    }

    let mut output = Vec::with_capacity(bytes.len());
    output.extend_from_slice(&FO4_NVNM_VERSION.to_le_bytes());
    output.extend_from_slice(input.take(12, "pathing cell")?);

    copy_count(&mut input, &mut output, "vertices")?;
    let vertex_count = last_u32(&output) as usize;
    for _ in 0..vertex_count {
        let row = input.take(vertex_size, "vertex")?;
        write_scaled_vec3(&mut output, row, scale);
    }

    let triangle_count = input.u32("triangle count")?;
    output.extend_from_slice(&triangle_count.to_le_bytes());
    for _ in 0..triangle_count {
        let row = input.take(TRIANGLE_SIZE, "triangle")?;
        output.extend_from_slice(&row[..12]);
        let height = f32::from_le_bytes(row[12..16].try_into().unwrap()) * scale;
        output.extend_from_slice(&height.to_le_bytes());
        output.extend_from_slice(&row[16..]);
    }
    copy_fixed_rows(&mut input, &mut output, EDGE_LINK_SIZE, "edge links")?;
    copy_fixed_rows(
        &mut input,
        &mut output,
        DOOR_TRIANGLE_SIZE,
        "door triangles",
    )?;

    let cover_count = input.u32("cover count")?;
    output.extend_from_slice(&cover_count.to_le_bytes());
    for _ in 0..cover_count {
        let row: &[u8; STARFIELD_COVER_SIZE] = input.take(STARFIELD_COVER_SIZE, "cover")?.try_into().unwrap();
        output.extend_from_slice(&row[..4]);
        output.extend_from_slice(&cover::fo4_cover_data(row).to_le_bytes());
    }

    copy_fixed_rows(
        &mut input,
        &mut output,
        COVER_MAPPING_SIZE,
        "cover triangle mappings",
    )?;

    let waypoint_count = input.u32("waypoint count")?;
    output.extend_from_slice(&waypoint_count.to_le_bytes());
    for _ in 0..waypoint_count {
        let row = input.take(WAYPOINT_SIZE, "waypoint")?;
        write_scaled_vec3(&mut output, row, scale);
        output.extend_from_slice(&row[12..]);
    }

    let divisor = input.u32("grid divisor")?;
    if divisor > 12 {
        return Err(ConversionError::InvalidData(format!("grid divisor {divisor} exceeds engine maximum 12")));
    }
    output.extend_from_slice(&divisor.to_le_bytes());
    if divisor > 0 {
        let bounds = input.take(32, "grid bounds")?;
        for component in bounds.chunks_exact(4) {
            let value = f32::from_le_bytes(component.try_into().unwrap()) * scale;
            output.extend_from_slice(&value.to_le_bytes());
        }
        let cell_count = (divisor as usize) * (divisor as usize);
        for _ in 0..cell_count {
            let triangle_count = input.u32("grid cell triangle count")?;
            output.extend_from_slice(&triangle_count.to_le_bytes());
            let rows = (triangle_count as usize)
                .checked_mul(2)
                .ok_or_else(|| ConversionError::InvalidData("grid cell triangle byte count overflow".to_string()))?;
            output.extend_from_slice(input.take(rows, "grid cell triangles")?);
        }
    }

    input.take(STARFIELD_TRAILER_SIZE, "Starfield trailer")?;
    // Some CE2 embedded navmeshes append a 32-byte opaque extension after the common four-byte trailer. Neither trailer
    // exists in FO4's v15 payload, so consume the extension instead of rejecting otherwise complete geometry.
    match input.remaining() {
        0 => {}
        STARFIELD_TRAILER_EXTENSION_SIZE => {
            input.take(
                STARFIELD_TRAILER_EXTENSION_SIZE,
                "Starfield trailer extension",
            )?;
        }
        remaining => {
            return Err(ConversionError::Unsupported(format!(
                "unsupported Starfield NVNM trailer extension length {remaining} \
                 (expected 0 or {STARFIELD_TRAILER_EXTENSION_SIZE})"
            )));
        }
    }
    parse_nvnm(&output)
        .map_err(|error| ConversionError::context(format!("converted FO4 NVNM failed validation: {error}"), error))?;
    Ok(output)
}

fn copy_count(
    input: &mut Cursor<'_>,
    output: &mut Vec<u8>,
    label: &'static str,
) -> Result<(), ConversionError> {
    let count = input.u32(label)?;
    output.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

fn copy_fixed_rows(
    input: &mut Cursor<'_>,
    output: &mut Vec<u8>,
    row_size: usize,
    label: &'static str,
) -> Result<(), ConversionError> {
    let count = input.u32(label)?;
    output.extend_from_slice(&count.to_le_bytes());
    let byte_count = (count as usize)
        .checked_mul(row_size)
        .ok_or_else(|| ConversionError::InvalidData(format!("{label} byte count overflow")))?;
    output.extend_from_slice(input.take(byte_count, label)?);
    Ok(())
}

fn last_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[bytes.len() - 4..].try_into().unwrap())
}

fn write_scaled_vec3(output: &mut Vec<u8>, row: &[u8], scale: f32) {
    for component in row[..12].chunks_exact(4) {
        let value = f32::from_le_bytes(component.try_into().unwrap()) * scale;
        output.extend_from_slice(&value.to_le_bytes());
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.offset)
    }

    fn take(&mut self, count: usize, label: &'static str) -> Result<&'a [u8], ConversionError> {
        let end = self
            .offset
            .checked_add(count)
            .ok_or_else(|| ConversionError::InvalidData(format!("{label} offset overflow")))?;
        if end > self.bytes.len() {
            return Err(ConversionError::InvalidData(format!(
                "truncated {label} at offset {} (need {count}, have {})",
                self.offset,
                self.remaining()
            )));
        }
        let value = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(value)
    }

    fn u32(&mut self, label: &'static str) -> Result<u32, ConversionError> {
        Ok(u32::from_le_bytes(self.take(4, label)?.try_into().unwrap()))
    }
}

/// The cover-edge `uiData` bit layouts of both games and the Starfield <-> FO4 conversions.
///
/// FO4 `BSNavmeshCoverEdgeBase` masks (FO76 is identical):
/// continuous L/R bits 0/1, height bits 3..7 (units, 8-unit steps; 16 = ledge, 0xF8 = max), connected
/// height L/R 8..10 / 11..13 (32-unit steps; 1 = ledge), LOS L/R 14..16 / 17..19, extend edge L/R 20/21,
/// connected start 31.
///
/// Starfield row: `u16 v0, u16 v1, u32 data, u32 extra`, measured on the 7.85M rows of `Starfield.esm`
/// (no symbols for it in either Starfield binary): continuous L/R = data bits 7/8, height 0..6 (1 = ledge,
/// else 9..127, 127 = max), bits 9/10 (set on 92%, meaning unknown), LOS L/R 11..13 / 14..16, connected
/// height L/R 17..20 / 21..24, connected start 31; `extra` (high half always 0): 0..3 / 4..7 (unknown, 0 on
/// 51%), extend edge L/R bits 8/9, 10..12 / 13..15 (unknown, 7 on 53%).
pub mod cover {
    pub const FO4_TO_SF: f32 = 1.0 / 69.99125;
    pub const FO4_COVER_CONTINUOUS: [u32; 2] = [0x1, 0x2];
    pub const FO4_COVER_HEIGHT: u32 = 0xF8;
    pub const FO4_COVER_LEDGE_HEIGHT: u32 = 16;
    pub const FO4_COVER_HEIGHT_MIN: f32 = 48.0;
    pub const FO4_COVER_START: u32 = 0x8000_0000;
    pub const SF_COVER_CONTINUOUS: [u32; 2] = [1 << 7, 1 << 8];
    pub const SF_COVER_UNKNOWN_SET: u32 = (1 << 9) | (1 << 10);
    pub const SF_COVER_EXTRA_DEFAULT: u32 = (7 << 10) | (7 << 13);
    pub const SF_COVER_HEIGHT_LEDGE: u32 = 1;
    pub const SF_COVER_HEIGHT_MIN: u32 = 9;
    pub const SF_COVER_HEIGHT_MAX: u32 = 127;

    /// FO4 cover height (units) to the Starfield 7-bit height.
    // shortcut: Starfield's height step is not in any symbol; 0.0762 m maps FO4's HEIGHT_MIN (48 units) onto
    // Starfield's minimum (9) and lands FO4's 0.8-0.9 m peak on Starfield's 11-13 peak. Replace with the
    // engine constant if it is ever found.
    pub fn sf_cover_height(units: u32) -> u32 {
        let step = FO4_COVER_HEIGHT_MIN * FO4_TO_SF / SF_COVER_HEIGHT_MIN as f32;
        match units {
            FO4_COVER_LEDGE_HEIGHT => SF_COVER_HEIGHT_LEDGE,
            FO4_COVER_HEIGHT => SF_COVER_HEIGHT_MAX,
            0 => 0,
            _ => ((units as f32 * FO4_TO_SF / step).round() as u32).clamp(SF_COVER_HEIGHT_MIN, SF_COVER_HEIGHT_MAX - 1),
        }
    }

    /// FO4 3-bit connected height (32-unit steps; 1 = ledge) to Starfield's 4-bit one.
    // shortcut: assumes Starfield stores it as its own height >> 3 (FO4 stores height >> 5); unverified.
    pub fn sf_connected_height(value: u32) -> u32 {
        match value {
            0 | 1 => value,
            _ => (sf_cover_height(value << 5) >> 3).clamp(2, 14),
        }
    }

    /// The inverse of [`sf_cover_height`]: the FO4 height whose Starfield height is nearest.
    pub fn fo4_cover_height(sf: u32) -> u32 {
        match sf {
            0 => 0,
            SF_COVER_HEIGHT_LEDGE => FO4_COVER_LEDGE_HEIGHT,
            SF_COVER_HEIGHT_MAX => FO4_COVER_HEIGHT,
            _ => (FO4_COVER_HEIGHT_MIN as u32..FO4_COVER_HEIGHT).step_by(8).min_by_key(|&u| sf_cover_height(u).abs_diff(sf)).unwrap(),
        }
    }

    /// The inverse of [`sf_connected_height`].
    pub fn fo4_connected_height(sf: u32) -> u32 {
        match sf {
            0 | 1 => sf,
            _ => (2..=7).min_by_key(|&v| sf_connected_height(v).abs_diff(sf)).unwrap(),
        }
    }

    /// A Starfield 12-byte cover row's FO4 `uiData` (its two vertex ends are the same `u16`s in both).
    /// Starfield's unknown bits (data 9/10, extra 0..7 and 10..15) have no FO4 field and are dropped.
    pub fn fo4_cover_data(row: &[u8; 12]) -> u32 {
        let data = u32::from_le_bytes(row[4..8].try_into().unwrap());
        let extra = u32::from_le_bytes(row[8..12].try_into().unwrap());
        let mut out = fo4_cover_height(data & 0x7F) | (data & FO4_COVER_START);
        for side in 0..2 {
            if data & SF_COVER_CONTINUOUS[side] != 0 {
                out |= FO4_COVER_CONTINUOUS[side];
            }
            out |= (data >> (11 + 3 * side) & 7) << (14 + 3 * side); // LOS
            out |= fo4_connected_height(data >> (17 + 4 * side) & 0xF) << (8 + 3 * side);
            out |= (extra >> (8 + side) & 1) << (20 + side); // extend edge
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starfield_fixture() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&17_u32.to_le_bytes());
        bytes.extend_from_slice(&0xA5E9_A03C_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&0x25_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        for value in [1.0_f32, -2.0, 3.0, 99.0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        bytes.extend_from_slice(&0_i16.to_le_bytes());
        bytes.extend_from_slice(&0_i16.to_le_bytes());
        bytes.extend_from_slice(&0_i16.to_le_bytes());
        bytes.extend_from_slice(&(-1_i16).to_le_bytes());
        bytes.extend_from_slice(&(-1_i16).to_le_bytes());
        bytes.extend_from_slice(&(-1_i16).to_le_bytes());
        bytes.extend_from_slice(&2.0_f32.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0, 0]);
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        bytes.extend_from_slice(&[1, 0, 2, 0, 3, 4, 5, 6, 7, 8, 9, 10]);
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        for value in [4.0_f32, 5.0, 6.0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&(-1_i16).to_le_bytes());
        bytes.extend_from_slice(&7_u32.to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes
    }

    fn starfield_navm_fixture() -> Vec<u8> {
        let embedded = starfield_fixture();
        let mut navm = Vec::with_capacity(embedded.len() - 4);
        navm.extend_from_slice(&embedded[..20]);
        navm.extend_from_slice(&embedded[20..32]);
        navm.extend_from_slice(&embedded[36..]);
        navm
    }

    #[test]
    fn converts_ce2_rows_to_fo4_and_scales_coordinates() {
        let converted = convert_nvnm_to_fo4(&starfield_fixture(), 10.0).unwrap();
        let parsed = parse_nvnm(&converted).unwrap();

        assert_eq!(parsed.version, 15);
        assert_eq!(
            (
                parsed.vertices[0].x,
                parsed.vertices[0].y,
                parsed.vertices[0].z
            ),
            (10.0, -20.0, 30.0)
        );
        assert_eq!(parsed.cover_array.len(), 1);
        let c = parsed.cover_array[0];
        assert_eq!((c.vertex_1, c.vertex_2), (1, 2));
        assert_eq!(
            u32::from_le_bytes([c.data_byte_1, c.data_byte_2, c.data_byte_3, c.data_byte_4]),
            cover::fo4_cover_data(&[1, 0, 2, 0, 3, 4, 5, 6, 7, 8, 9, 10])
        );
        assert_eq!(
            f32::from_le_bytes(parsed.triangles[0].cover_marker[..4].try_into().unwrap()),
            20.0
        );
        assert_eq!(
            (
                parsed.waypoints[0].x,
                parsed.waypoints[0].y,
                parsed.waypoints[0].z
            ),
            (40.0, 50.0, 60.0)
        );
    }

    #[test]
    fn ce2_trailer_extensions_are_ignored_only_at_the_opaque_length_and_truncation_fails() {
        let mut opaque = starfield_fixture();
        opaque.extend_from_slice(&[0xA5; 32]);
        let converted = convert_nvnm_to_fo4(&opaque, 10.0).unwrap();
        assert_eq!(parse_nvnm(&converted).unwrap().version, 15);

        for length in [1, 4, 31, 33] {
            let mut fixture = starfield_fixture();
            fixture.extend(std::iter::repeat_n(0xA5, length));

            let error = convert_nvnm_to_fo4(&fixture, 10.0).unwrap_err();

            assert!(
            error.to_string().contains("trailer extension length"),
                "length {length}: {error}"
            );
        }

        let mut truncated = starfield_fixture();
        truncated.truncate(truncated.len() - 5);
        assert!(convert_nvnm_to_fo4(&truncated, 10.0).is_err());
    }

    #[test]
    fn converts_standalone_navm_xyz_vertex_rows() {
        let converted = convert_nvnm_to_fo4(&starfield_navm_fixture(), 10.0).unwrap();
        let parsed = parse_nvnm(&converted).unwrap();

        assert_eq!(parsed.version, 15);
        assert_eq!(
            (
                parsed.vertices[0].x,
                parsed.vertices[0].y,
                parsed.vertices[0].z
            ),
            (10.0, -20.0, 30.0)
        );
        assert_eq!(parsed.triangles.len(), 1);
    }

    #[test]
    fn cover_heights_invert_and_bits_move_to_their_fo4_fields() {
        use cover::*;
        for units in (48..FO4_COVER_HEIGHT).step_by(8).chain([0, FO4_COVER_LEDGE_HEIGHT, FO4_COVER_HEIGHT]) {
            let sf = sf_cover_height(units);
            assert_eq!(sf_cover_height(fo4_cover_height(sf)), sf, "{units}");
        }
        for v in 0..=7 {
            assert_eq!(sf_connected_height(fo4_connected_height(sf_connected_height(v))), sf_connected_height(v), "{v}");
        }
        // max height, continuous L, LOS L 5 / R 3, connected height R 1 (ledge), start; extend edge R.
        let data: u32 = SF_COVER_HEIGHT_MAX | SF_COVER_CONTINUOUS[0] | 5 << 11 | 3 << 14 | 1 << 21 | 1 << 31 | SF_COVER_UNKNOWN_SET;
        let mut row = [0u8; 12];
        row[4..8].copy_from_slice(&data.to_le_bytes());
        row[8..12].copy_from_slice(&(1u32 << 9 | SF_COVER_EXTRA_DEFAULT).to_le_bytes());
        assert_eq!(fo4_cover_data(&row), FO4_COVER_HEIGHT | 0x1 | 5 << 14 | 3 << 17 | 1 << 11 | 1 << 31 | 1 << 21);
    }
}
