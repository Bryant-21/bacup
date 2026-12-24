//! starfield:fo4: Starfield `NAVM` (NVNM v17) -> FO4 `NAVM` (v15) + `NAVI`, the reverse of the parent's path on the same geometry. Meshes are
//! clipped to FO4's 4096-unit exterior lattice (the one `starfield_worldspace` re-parents refs onto); jump traversals are dropped (FO4 has no form
//! for them). A lattice square no CELL owns gets a shell named like `starfield_worldspace`'s cells, so `convert_terrain`'s EditorID merge keeps it.

use conv_rules_starfield::translate::navmesh::cover::fo4_cover_data;
use esp_authoring_core::nvnm::{NvnmCoverEntry, NvnmPayload, parse_starfield_nvnm};
use esp_authoring_core::plugin_runtime::ParsedSubrecord;
use std::sync::atomic::AtomicBool;
use terrain_native::sf_frame::{FO4_CELL_UNITS, FO4_UNITS_PER_METER};

use super::{BuiltMesh, CoverRow, Direction, FO4_COVER_CONTINUOUS, FO4_COVER_HEIGHT, FO4_COVER_START, Frame, Piece, convert_navmeshes, exterior_grid_payload, new_subrecord};
use crate::phase::{PhaseError, PhaseReport};
use crate::run::ConversionRun;

pub(super) const TO_FO4: Frame = Frame { scale: FO4_UNITS_PER_METER as f32, cell: FO4_CELL_UNITS as f32, metre: FO4_UNITS_PER_METER as f32 };

/// FO4's REFR subrecords after `XNDP` (schema order; the early `INAM` is left out).
pub(super) const FO4_AFTER_XNDP: [&str; 34] = [
    "XLRL", "XLRT", "XIS2", "XOWN", "XRNK", "XCNT", "XHLT", "XESP", "XLKR", "XPRD", "XPPA", "PDTO", "XACT", "XHTW", "XFVC", "ONAM", "XMRK",
    "FNAM", "FULL", "TNAM", "XATR", "XPLK", "XWPG", "XWPN", "XCVL", "XCVR", "XCZR", "XCZC", "XCZA", "XSCL", "XLOD", "DATA", "MNAM", "XGLB",
];
/// `CELL.DATA` of a synthesized exterior cell, as `starfield_worldspace` writes it.
const FO4_EXTERIOR_CELL_DATA_FLAGS: u16 = 0x0002;

/// Converts every Starfield navmesh of the run onto the target; called after `relattice_worldspaces`.
pub(crate) fn convert_to_fo4(run: &mut ConversionRun) -> Result<PhaseReport, PhaseError> {
    convert_navmeshes(run, &AtomicBool::new(false), Direction::StarfieldToFo4)
}

/// A Starfield NVNM as the FO4-shaped payload the shared splitter reads: cover rows in FO4's layout.
pub(super) fn parse_source(data: &[u8]) -> Option<NvnmPayload> {
    let nvnm = parse_starfield_nvnm(data).ok()?;
    let mut payload = nvnm.payload;
    payload.cover_array = nvnm
        .cover_edges
        .iter()
        .map(|row| {
            let [data_byte_1, data_byte_2, data_byte_3, data_byte_4] = fo4_cover_data(row).to_le_bytes();
            NvnmCoverEntry { vertex_1: u16::from_le_bytes([row[0], row[1]]), vertex_2: u16::from_le_bytes([row[2], row[3]]), data_byte_1, data_byte_2, data_byte_3, data_byte_4 }
        })
        .collect();
    Some(payload)
}

/// One assembled piece as FO4 v15: the shared payload with the piece's cover rows in FO4's 8-byte layout.
pub(super) fn fo4_payload(mesh: &BuiltMesh, piece: &Piece) -> NvnmPayload {
    let mut payload = mesh.nvnm.payload.clone();
    payload.version = 15;
    payload.cover_array = piece.cover.iter().map(fo4_cover_entry).collect();
    payload
}

/// The FO4 twin of `starfield_cover_row`: a cut end keeps no connection, extend edge or span start.
fn fo4_cover_entry(row: &CoverRow) -> NvnmCoverEntry {
    let d = row.data;
    let mut data = d & (FO4_COVER_HEIGHT | 0x3F << 14);
    for side in 0..2 {
        if row.continuous[side] {
            data |= FO4_COVER_CONTINUOUS[side];
        }
        if row.original[side] {
            data |= d & (7 << (8 + 3 * side) | 1 << (20 + side));
        }
    }
    if row.original[0] {
        data |= d & FO4_COVER_START;
    }
    let [data_byte_1, data_byte_2, data_byte_3, data_byte_4] = data.to_le_bytes();
    NvnmCoverEntry { vertex_1: row.ends[0], vertex_2: row.ends[1], data_byte_1, data_byte_2, data_byte_3, data_byte_4 }
}

/// An FO4 exterior CELL shell for a lattice square only a navmesh reaches.
pub(super) fn cell_shell(world_editor_id: &str, x: i32, y: i32) -> Vec<ParsedSubrecord> {
    let mut edid = crate::starfield_worldspace::cell_editor_id(world_editor_id, x, y).into_bytes();
    edid.push(0);
    vec![
        new_subrecord("EDID", edid),
        new_subrecord("DATA", FO4_EXTERIOR_CELL_DATA_FLAGS.to_le_bytes().to_vec()),
        new_subrecord("XCLC", exterior_grid_payload(x, y)),
    ]
}

#[cfg(test)]
mod tests;
