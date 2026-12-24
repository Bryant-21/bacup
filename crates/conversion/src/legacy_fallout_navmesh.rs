//! Fallout 3 / New Vegas split-NAVM to FO4 packed-NVNM bridge: Gamebryo Fallout stores NAVM geometry across NVER/DATA/NVVX/NVTR/NVCA/
//! NVDP/NVGD/NVEX and FO4 in one NVNM v15 payload. The legacy row layouts match Skyrim's v12 inputs, so this module assembles a
//! v12-shaped payload and delegates the v12 -> v15 conversion.

use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};

use conv_core::plugin::{Plugin, Rec, Sub};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, World};
use esp_authoring_core::plugin_runtime::FO4_PATHING_CELL_CRC_HASH;

mod border;

const FO4_PATHING_DOOR_CRC_HASH: u32 = 0xE48B_73F3;
const RECORD_DELETED: u32 = 0x20;

#[derive(Debug, Default)]
pub(crate) struct LegacyFalloutNavmeshBatch {
    pub converted: HashMap<u32, Vec<u8>>,
    pub failures: HashMap<u32, String>,
    pub diagnostics: HashMap<u32, Vec<String>>,
    /// Deleted in the merged source (a DLC deleting a base-game NAVM): nothing to convert or write.
    pub deleted: HashSet<u32>,
}

#[derive(Clone, Copy, Debug)]
enum LegacyNavmeshParent {
    Interior { cell: u32 },
    Exterior { world: u32, x: i16, y: i16 },
}

/// Every `ids` NAVM of `source` (raw FormIDs) assembled and lowered to FO4 NVNM v15 as one set.
pub(crate) fn prepare_legacy_fallout_navmeshes(source: &Plugin, ids: &[u32]) -> Result<LegacyFalloutNavmeshBatch, ConversionError> {
    let parent_by_cell = build_cell_parent_index(source);
    let mut failures = HashMap::new();
    let mut assembled = Vec::with_capacity(ids.len());
    let mut deleted = HashSet::new();
    for &id in ids {
        let Some(record) = source.read(id) else { continue };
        if record.flags & RECORD_DELETED != 0 {
            deleted.insert(record.form_id);
            continue;
        }
        match assemble_legacy_navmesh(&record, &parent_by_cell) {
            Ok(bytes) => assembled.push((record.form_id, bytes)),
            Err(error) => {
                failures.insert(record.form_id, error);
            }
        }
    }

    let mut batch = lower_assembled_legacy_navmeshes(&assembled);
    drop(assembled);
    border::retessellate_borders(&mut batch.converted);
    esp_authoring_core::nvnm::fill_headroom(&mut batch.converted);
    batch.failures.extend(failures.into_iter().map(|(id, error)| (id, error.to_string())));
    batch.deleted = deleted;
    Ok(batch)
}

impl LegacyFalloutNavmeshBatch {
    /// The subset translator's step before the pair hooks: split legacy geometry becomes the converted `NVNM`.
    pub(crate) fn install(&self, world: &World, c: &mut Cand) -> Outcome {
        let plugin = world.names.name(c.source.plugin);
        let index = world.source.masters.iter().position(|m| m.eq_ignore_ascii_case(plugin)).unwrap_or(world.source.masters.len());
        let raw_form_id = (index as u32) << 24 | c.source.local;
        if self.deleted.contains(&raw_form_id) {
            let message = format!("legacy_fallout_navmesh:{raw_form_id:08X}:deleted in the merged source; not written");
            c.warnings.push(message.clone());
            return Outcome::drop("legacy_navmesh_deleted", message);
        }
        if let Some(error) = self.failures.get(&raw_form_id) {
            return Outcome::fail(format!("legacy_fallout_navmesh:{raw_form_id:08X}:{error}"));
        }
        c.warnings.extend(self.diagnostics.get(&raw_form_id).into_iter().flatten().cloned());
        let Some(nvnm) = self.converted.get(&raw_form_id) else {
            return Outcome::fail(format!("legacy_fallout_navmesh:{raw_form_id:08X}:missing converted payload"));
        };
        let mut k = 0;
        while k < c.rec.subs.len() {
            if matches!(&c.rec.subs[k].sig, b"NVER" | b"DATA" | b"NVVX" | b"NVTR" | b"NVCA" | b"NVDP" | b"NVGD" | b"NVEX") {
                c.rec.remove_sub(k);
                c.kinds.remove(k);
            } else {
                k += 1;
            }
        }
        c.rec.insert_sub(c.rec.subs.len(), Sub { sig: *b"NVNM", data: nvnm.clone() });
        c.kinds.push(Kind::Bytes);
        Outcome::KEEP
    }
}
fn lower_assembled_legacy_navmeshes(assembled: &[(u32, Vec<u8>)]) -> LegacyFalloutNavmeshBatch {
    let entries = assembled
        .iter()
        .map(|(form_id, bytes)| (*form_id, bytes.as_slice()))
        .collect::<Vec<_>>();
    let converted = esp_authoring_core::nvnm::convert_skyrim_nvnm_set_to_fo4_lossy(&entries);
    let mut converted_by_form_id = HashMap::with_capacity(converted.converted.len());
    let mut failures = HashMap::new();
    let mut diagnostics = HashMap::new();
    for row in converted.converted {
        if row.report.edge_links_dropped > 0 {
            diagnostics
                .entry(row.form_id)
                .or_insert_with(Vec::new)
                .push(format!(
                    "legacy NAVM {:08X} dropped {} invalid or nonreciprocal NVEX link(s)",
                    row.form_id, row.report.edge_links_dropped
                ));
        }
        converted_by_form_id.insert(row.form_id, row.bytes);
    }
    for failure in converted.failures {
        failures.insert(failure.form_id, failure.error.to_string());
    }
    LegacyFalloutNavmeshBatch {
        converted: converted_by_form_id,
        failures,
        diagnostics,
        deleted: HashSet::new(),
    }
}

fn build_cell_parent_index(source: &Plugin) -> HashMap<u32, LegacyNavmeshParent> {
    let mut out = HashMap::new();
    for (id, path) in source.file_order() {
        if source.sig(id) != Some(*b"CELL") {
            continue;
        }
        let Some(record) = source.read(id) else { continue };
        let world = path.iter().rev().find(|g| g.kind == 1).map(|g| u32::from_le_bytes(g.label));
        if record.first(b"DATA").and_then(|d| d.first()).is_some_and(|flags| flags & 0x01 != 0) {
            out.insert(id, LegacyNavmeshParent::Interior { cell: id });
        } else if let (Some(world), Some((x, y))) = (world, cell_grid(&record)) {
            out.insert(id, LegacyNavmeshParent::Exterior { world, x, y });
        }
    }
    out
}

fn cell_grid(record: &Rec) -> Option<(i16, i16)> {
    let xclc = record.first(b"XCLC")?;
    if xclc.len() < 8 {
        return None;
    }
    let x = i32::from_le_bytes(xclc[0..4].try_into().ok()?);
    let y = i32::from_le_bytes(xclc[4..8].try_into().ok()?);
    Some((i16::try_from(x).ok()?, i16::try_from(y).ok()?))
}

fn assemble_legacy_navmesh(
    record: &Rec,
    parent_by_cell: &HashMap<u32, LegacyNavmeshParent>,
) -> Result<Vec<u8>, ConversionError> {
    let subrecords = &record.subs;
    let nver = required_subrecord(subrecords, "NVER", record.form_id)?;
    let version = read_u32(nver, 0)?;
    if version != 11 {
        return Err(ConversionError::InvalidData(format!(
            "legacy NAVM {:08X} NVER is {version}; expected 11",
            record.form_id
        )));
    }
    let data = required_subrecord(subrecords, "DATA", record.form_id)?;
    if data.len() < 24 {
        return Err(ConversionError::InvalidData(format!(
            "legacy NAVM {:08X} DATA is {} bytes; expected 24",
            record.form_id,
            data.len()
        )));
    }
    let cell = read_u32(data, 0)?;
    let parent = parent_by_cell.get(&cell).copied().ok_or_else(|| {
        ConversionError::InvalidData(format!(
            "legacy NAVM {:08X} parent CELL {:08X} has no interior/world topology",
            record.form_id, cell
        ))
    })?;
    let vertices = optional_subrecord(subrecords, "NVVX");
    let triangles = optional_subrecord(subrecords, "NVTR");
    let covers = optional_subrecord(subrecords, "NVCA");
    let doors = optional_subrecord(subrecords, "NVDP");
    let grid = optional_subrecord(subrecords, "NVGD");
    let edges = optional_subrecord(subrecords, "NVEX");

    validate_rows(record.form_id, "NVVX", vertices, 12, read_u32(data, 4)?)?;
    validate_rows(record.form_id, "NVTR", triangles, 16, read_u32(data, 8)?)?;
    validate_rows(record.form_id, "NVEX", edges, 10, read_u32(data, 12)?)?;
    validate_rows(record.form_id, "NVCA", covers, 2, read_u32(data, 16)?)?;
    validate_rows(record.form_id, "NVDP", doors, 8, read_u32(data, 20)?)?;

    let mut out = Vec::new();
    out.extend_from_slice(&12u32.to_le_bytes());
    out.extend_from_slice(&FO4_PATHING_CELL_CRC_HASH.to_le_bytes());
    match parent {
        LegacyNavmeshParent::Interior { cell } => {
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&cell.to_le_bytes());
        }
        LegacyNavmeshParent::Exterior { world, x, y } => {
            out.extend_from_slice(&world.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.extend_from_slice(&x.to_le_bytes());
        }
    }
    push_counted_bytes(&mut out, vertices, 12)?;
    push_counted_bytes(&mut out, triangles, 16)?;
    push_counted_bytes(&mut out, edges, 10)?;
    push_legacy_doors(&mut out, doors)?;
    push_counted_bytes(&mut out, covers, 2)?;
    push_legacy_grid(&mut out, grid)?;
    Ok(out)
}

fn required_subrecord<'a>(subrecords: &'a [Sub], signature: &str, form_id: u32) -> Result<&'a [u8], ConversionError> {
    subrecords
        .iter()
        .find(|subrecord| subrecord.sig == signature.as_bytes())
        .map(|subrecord| subrecord.data.as_slice())
        .ok_or_else(|| ConversionError::Missing(format!("legacy NAVM {form_id:08X} missing {signature}")))
}

fn optional_subrecord<'a>(subrecords: &'a [Sub], signature: &str) -> &'a [u8] {
    subrecords
        .iter()
        .find(|subrecord| subrecord.sig == signature.as_bytes())
        .map(|subrecord| subrecord.data.as_slice())
        .unwrap_or_default()
}

fn validate_rows(
    form_id: u32,
    signature: &str,
    bytes: &[u8],
    stride: usize,
    declared: u32,
) -> Result<(), ConversionError> {
    if bytes.len() % stride != 0 || bytes.len() / stride != declared as usize {
        return Err(ConversionError::InvalidData(format!(
            "legacy NAVM {form_id:08X} {signature} rows={} bytes={} declared={declared}",
            bytes.len() / stride,
            bytes.len()
        )));
    }
    Ok(())
}

fn push_counted_bytes(out: &mut Vec<u8>, bytes: &[u8], stride: usize) -> Result<(), ConversionError> {
    if bytes.len() % stride != 0 {
        return Err(ConversionError::InvalidData(format!(
            "row bytes {} not divisible by {stride}",
            bytes.len()
        )));
    }
    let count = u32::try_from(bytes.len() / stride).map_err(|_| ConversionError::InvalidData("row count exceeds u32".into()))?;
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn push_legacy_doors(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), ConversionError> {
    if bytes.len() % 8 != 0 {
        return Err(ConversionError::InvalidData(format!(
            "NVDP byte count {} is not divisible by 8",
            bytes.len()
        )));
    }
    let rows = bytes
        .chunks_exact(8)
        .filter(|row| u32::from_le_bytes(row[0..4].try_into().unwrap()) != 0)
        .collect::<Vec<_>>();
    let count = u32::try_from(rows.len()).map_err(|_| ConversionError::InvalidData("door count exceeds u32".into()))?;
    out.extend_from_slice(&count.to_le_bytes());
    for row in rows {
        out.extend_from_slice(&row[4..6]);
        out.extend_from_slice(&FO4_PATHING_DOOR_CRC_HASH.to_le_bytes());
        out.extend_from_slice(&row[0..4]);
    }
    Ok(())
}

fn push_legacy_grid(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), ConversionError> {
    if bytes.is_empty() {
        out.extend_from_slice(&0u32.to_le_bytes());
        return Ok(());
    }
    if bytes.len() < 36 {
        return Err(ConversionError::InvalidData(format!(
            "NVGD is {} bytes; expected at least 36",
            bytes.len()
        )));
    }
    let divisor = read_u32(bytes, 0)? as usize;
    out.extend_from_slice(&(divisor as u32).to_le_bytes());
    if divisor == 0 {
        if bytes[4..].iter().any(|byte| *byte != 0) {
            return Err(ConversionError::InvalidData("NVGD divisor is zero but bounds payload is nonzero".to_string()));
        }
        return Ok(());
    }
    out.extend_from_slice(&bytes[4..36]);
    let cell_count = divisor
        .checked_mul(divisor)
        .ok_or_else(|| ConversionError::InvalidData("NVGD cell count overflow".to_string()))?;
    let mut offset = 36usize;
    for _ in 0..cell_count {
        let count_bytes = bytes
            .get(offset..offset + 2)
            .ok_or_else(|| ConversionError::Missing("NVGD missing cell triangle count".to_string()))?;
        let count = u16::from_le_bytes(count_bytes.try_into().unwrap()) as usize;
        offset += 2;
        let end = offset
            .checked_add(count * 2)
            .ok_or_else(|| ConversionError::InvalidData("NVGD cell triangle byte overflow".to_string()))?;
        let rows = bytes
            .get(offset..end)
            .ok_or_else(|| ConversionError::InvalidData("NVGD cell triangle rows truncated".to_string()))?;
        out.extend_from_slice(&(count as u32).to_le_bytes());
        out.extend_from_slice(rows);
        offset = end;
    }
    if offset != bytes.len() {
        return Err(ConversionError::InvalidData(format!(
            "NVGD has {} trailing bytes",
            bytes.len().saturating_sub(offset)
        )));
    }
    Ok(())
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, ConversionError> {
    let row = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| ConversionError::InvalidData(format!("u32 at {offset} exceeds {} bytes", bytes.len())))?;
    Ok(u32::from_le_bytes(row.try_into().unwrap()))
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use esp_authoring_core::nvnm::{NvnmParent, parse_nvnm};
    use smol_str::SmolStr;

    use super::*;

    fn subrecord(
        signature: &'static str,
        data: Vec<u8>,
    ) -> esp_authoring_core::plugin_runtime::ParsedSubrecord {
        esp_authoring_core::plugin_runtime::ParsedSubrecord {
            signature: SmolStr::new_static(signature),
            data: Bytes::from(data),
            semantic_type: None,
        }
    }

    fn legacy_record(declared_vertices: u32) -> Rec {
        let mut data = Vec::new();
        for value in [0x000801, declared_vertices, 1, 1, 1, 1] {
            data.extend_from_slice(&value.to_le_bytes());
        }

        let mut vertices = Vec::new();
        for vertex in [[0.0_f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for component in vertex {
                vertices.extend_from_slice(&component.to_le_bytes());
            }
        }

        let mut triangle = Vec::new();
        for vertex in [0_u16, 1, 2] {
            triangle.extend_from_slice(&vertex.to_le_bytes());
        }
        for link in [-1_i16; 3] {
            triangle.extend_from_slice(&link.to_le_bytes());
        }
        triangle.extend_from_slice(&0_u16.to_le_bytes());
        triangle.extend_from_slice(&0_u16.to_le_bytes());

        let mut edge = Vec::new();
        edge.extend_from_slice(&1_u32.to_le_bytes());
        edge.extend_from_slice(&0x000901_u32.to_le_bytes());
        edge.extend_from_slice(&0_u16.to_le_bytes());

        let mut door = Vec::new();
        door.extend_from_slice(&0x000A00_u32.to_le_bytes());
        door.extend_from_slice(&0_u16.to_le_bytes());
        door.extend_from_slice(&[0xAA, 0xBB]);

        let mut grid = Vec::new();
        grid.extend_from_slice(&1_u32.to_le_bytes());
        for value in [1.0_f32, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0] {
            grid.extend_from_slice(&value.to_le_bytes());
        }
        grid.extend_from_slice(&1_u16.to_le_bytes());
        grid.extend_from_slice(&0_u16.to_le_bytes());

        crate::rules_bridge::rec(esp_authoring_core::plugin_runtime::ParsedRecord {
            signature: SmolStr::new_static("NAVM"),
            form_id: 0x000900,
            flags: 0,
            version_control: 0,
            form_version: None,
            version2: None,
            subrecords: vec![
                subrecord("NVER", 11_u32.to_le_bytes().to_vec()),
                subrecord("DATA", data),
                subrecord("NVVX", vertices),
                subrecord("NVTR", triangle),
                subrecord("NVEX", edge),
                subrecord("NVDP", door),
                subrecord("NVCA", 0_u16.to_le_bytes().to_vec()),
                subrecord("NVGD", grid),
            ],
            raw_payload: None,
            parse_error: None,
        })
    }

    fn reciprocal_legacy_record(
        form_id: u32,
        linked_form_id: u32,
        external_slot: usize,
        vertices: [[f32; 3]; 3],
    ) -> Rec {
        let mut record = legacy_record(3);
        record.form_id = form_id;
        record.subs.retain(|subrecord| !matches!(&subrecord.sig, b"NVCA" | b"NVDP" | b"NVGD"));

        let data = record
            .subs
            .iter_mut()
            .find(|subrecord| subrecord.sig == *b"DATA")
            .expect("DATA");
        let mut data_bytes = data.data.to_vec();
        data_bytes[16..24].fill(0);
        data.data = data_bytes;

        let vertex_data = record
            .subs
            .iter_mut()
            .find(|subrecord| subrecord.sig == *b"NVVX")
            .expect("NVVX");
        let mut vertex_bytes = Vec::new();
        for vertex in vertices {
            for component in vertex {
                vertex_bytes.extend_from_slice(&component.to_le_bytes());
            }
        }
        vertex_data.data = vertex_bytes;

        let triangle_data = record
            .subs
            .iter_mut()
            .find(|subrecord| subrecord.sig == *b"NVTR")
            .expect("NVTR");
        let mut triangle = Vec::new();
        for vertex in [0_u16, 1, 2] {
            triangle.extend_from_slice(&vertex.to_le_bytes());
        }
        for slot in 0..3 {
            triangle.extend_from_slice(
                &(if slot == external_slot { 0_i16 } else { -1_i16 }).to_le_bytes(),
            );
        }
        triangle.extend_from_slice(&(0x0800_u16 | (1 << external_slot)).to_le_bytes());
        triangle.extend_from_slice(&0_u16.to_le_bytes());
        triangle_data.data = triangle;

        let edge_data = record
            .subs
            .iter_mut()
            .find(|subrecord| subrecord.sig == *b"NVEX")
            .expect("NVEX");
        let mut edge = Vec::new();
        edge.extend_from_slice(&0_u32.to_le_bytes());
        edge.extend_from_slice(&linked_form_id.to_le_bytes());
        edge.extend_from_slice(&0_i16.to_le_bytes());
        edge_data.data = edge;
        record
    }

    #[test]
    fn assembles_all_legacy_rows_into_parseable_fo4_nvnm() {
        let parents = HashMap::from([(0x000801, LegacyNavmeshParent::Interior { cell: 0x000801 })]);
        let skyrim = assemble_legacy_navmesh(&legacy_record(3), &parents).expect("assemble");
        let converted = esp_authoring_core::nvnm::convert_skyrim_nvnm_set_to_fo4_lossy(&[(
            0x000900,
            skyrim.as_slice(),
        )]);
        assert!(converted.failures.is_empty());
        let converted = &converted.converted[0];
        assert_eq!(converted.report.edge_links_dropped, 1);
        let target = parse_nvnm(&converted.bytes).expect("parse FO4 NVNM");
        assert_eq!(target.version, 15);
        assert_eq!(target.flags, FO4_PATHING_CELL_CRC_HASH);
        assert_eq!(target.parent, NvnmParent::Interior { cell: 0x000801 });
        assert_eq!(target.vertices.len(), 3);
        assert_eq!(target.triangles.len(), 1);
        assert!(target.edge_links.is_empty());
        assert_eq!(target.door_refs.len(), 1);
        assert_eq!(target.door_refs[0].door_ref_form_id, 0x000A00);
        assert_eq!(
            target.door_refs[0].padding,
            FO4_PATHING_DOOR_CRC_HASH.to_le_bytes()
        );
        assert_eq!(target.grid.divisor, 1);
        assert_eq!(target.grid.cells[0].triangle_indices, vec![0]);
    }

    #[test]
    fn legacy_doors_emit_fo4_pathing_door_rows() {
        let mut source = Vec::new();
        source.extend_from_slice(&0_u32.to_le_bytes());
        source.extend_from_slice(&7_u16.to_le_bytes());
        source.extend_from_slice(&[0xAA, 0xBB]);
        source.extend_from_slice(&0x0012_3456_u32.to_le_bytes());
        source.extend_from_slice(&9_u16.to_le_bytes());
        source.extend_from_slice(&[0xCC, 0xDD]);

        let mut target = Vec::new();
        push_legacy_doors(&mut target, &source).expect("convert legacy doors");

        let mut expected = Vec::new();
        expected.extend_from_slice(&1_u32.to_le_bytes());
        expected.extend_from_slice(&9_u16.to_le_bytes());
        expected.extend_from_slice(&FO4_PATHING_DOOR_CRC_HASH.to_le_bytes());
        expected.extend_from_slice(&0x0012_3456_u32.to_le_bytes());
        assert_eq!(target, expected);
    }

    #[test]
    fn reciprocal_legacy_links_survive_v15_lowering() {
        let parents = HashMap::from([(
            0x000801,
            LegacyNavmeshParent::Exterior {
                world: 0x000821,
                x: 0,
                y: 0,
            },
        )]);
        let a = reciprocal_legacy_record(
            0x000921,
            0x000922,
            2,
            [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        );
        let b = reciprocal_legacy_record(
            0x000922,
            0x000921,
            1,
            [[-1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        );
        let a_bytes = assemble_legacy_navmesh(&a, &parents).expect("assemble A");
        let b_bytes = assemble_legacy_navmesh(&b, &parents).expect("assemble B");

        let converted = esp_authoring_core::nvnm::convert_skyrim_nvnm_set_to_fo4_lossy(&[
            (a.form_id, a_bytes.as_slice()),
            (b.form_id, b_bytes.as_slice()),
        ]);

        assert!(converted.failures.is_empty());
        assert_eq!(converted.converted[0].report.edge_links_resolved, 1);
        assert_eq!(converted.converted[1].report.edge_links_resolved, 1);
        let target_a = parse_nvnm(&converted.converted[0].bytes).expect("parse A");
        let target_b = parse_nvnm(&converted.converted[1].bytes).expect("parse B");
        assert_eq!(target_a.edge_links.len(), 1);
        assert_eq!(target_b.edge_links.len(), 1);
        assert_eq!(&target_a.edge_links[0].row[4..8], &b.form_id.to_le_bytes());
        assert_eq!(&target_b.edge_links[0].row[4..8], &a.form_id.to_le_bytes());
        assert_eq!(target_a.edge_links[0].row[10], 1);
        assert_eq!(target_b.edge_links[0].row[10], 2);
    }

    #[test]
    fn invalid_legacy_edge_index_drops_only_unproven_links_with_diagnostics() {
        let parents = HashMap::from([(
            0x000801,
            LegacyNavmeshParent::Exterior {
                world: 0x000821,
                x: 0,
                y: 0,
            },
        )]);
        let mut a = reciprocal_legacy_record(
            0x000921,
            0x000922,
            2,
            [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        );
        let b = reciprocal_legacy_record(
            0x000922,
            0x000921,
            1,
            [[-1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        );
        let triangle = a
            .subs
            .iter_mut()
            .find(|subrecord| subrecord.sig == *b"NVTR")
            .expect("NVTR");
        let mut triangle_bytes = triangle.data.to_vec();
        triangle_bytes[10..12].copy_from_slice(&1_i16.to_le_bytes());
        triangle.data = triangle_bytes;
        let assembled = vec![
            (
                a.form_id,
                assemble_legacy_navmesh(&a, &parents).expect("assemble A"),
            ),
            (
                b.form_id,
                assemble_legacy_navmesh(&b, &parents).expect("assemble B"),
            ),
        ];

        let lowered = lower_assembled_legacy_navmeshes(&assembled);

        assert!(lowered.failures.is_empty());
        for form_id in [a.form_id, b.form_id] {
            let target = parse_nvnm(&lowered.converted[&form_id]).expect("parse FO4 NVNM");
            assert!(target.edge_links.is_empty());
            assert_eq!(target.triangles[0].flags & 0x0007, 0);
            assert_eq!(
                lowered.diagnostics[&form_id],
                [format!(
                    "legacy NAVM {form_id:08X} dropped 1 invalid or nonreciprocal NVEX link(s)"
                )]
            );
        }
    }

    #[test]
    fn rejects_declared_row_count_mismatch() {
        let parents = HashMap::from([(0x000801, LegacyNavmeshParent::Interior { cell: 0x000801 })]);
        let error = assemble_legacy_navmesh(&legacy_record(4), &parents)
            .expect_err("mismatched DATA count must fail");
        assert!(error.to_string().contains("NVVX"));
        assert!(error.to_string().contains("declared=4"));
    }
}
