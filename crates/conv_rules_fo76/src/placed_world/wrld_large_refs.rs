//! Rewrites raw WRLD large-reference (RNAM) table FormIDs.
//!
//! Each RNAM subrecord is a grid header (i16 gridY + i16 gridX + u32 count) followed by rows of (u32 ref
//! FormID, i16 cellY, i16 cellX). A `00xxxxxx` source-local FormID left after FO4 masters are added resolves
//! against `Fallout4.esm`, so it is remapped here. This only fires on a WRLD.RNAM table that survives
//! translation: the translator strips WRLD runtime tables, and the shipped RNAM comes from
//! `conv_world::worldspace_carry`.

use bytes::Bytes;
use esp_authoring_core::plugin_runtime::{ParsedItem, effective_subrecords_for_record};
use rustc_hash::FxHashSet;

use super::{for_each_record_mut, materialize, read_u32_at};

const RNAM_HEADER_SIZE: usize = 8;
const RNAM_ROW_SIZE: usize = 8;

#[derive(Debug, Default)]
pub struct WrldLargeRefsReport {
    pub changed: Vec<u32>,
    pub warnings: Vec<String>,
}

pub fn rewrite(items: &mut [ParsedItem], remap: &mut dyn FnMut(u32) -> Option<u32>) -> WrldLargeRefsReport {
    let mut report = WrldLargeRefsReport::default();
    let mut seen = FxHashSet::default();
    for_each_record_mut(items, &mut |record| {
        if record.signature.as_str() != "WRLD" || !seen.insert(record.form_id) {
            return;
        }
        if !effective_subrecords_for_record(record).iter().any(|sub| sub.signature.as_str() == "RNAM") {
            return;
        }
        materialize(record);
        let mut changed = false;
        for sub in record.subrecords.iter_mut().filter(|sub| sub.signature.as_str() == "RNAM") {
            let mut bytes = sub.data.to_vec();
            if rewrite_rnam(&mut bytes, remap, &mut report.warnings) {
                sub.data = Bytes::from(bytes);
                changed = true;
            }
        }
        if changed {
            record.raw_payload = None;
            report.changed.push(record.form_id);
        }
    });
    report
}

pub(crate) fn rewrite_rnam(bytes: &mut [u8], remap: &mut dyn FnMut(u32) -> Option<u32>, warnings: &mut Vec<String>) -> bool {
    let count = read_u32_at(bytes, 4).map(|count| count as usize);
    if count.is_none_or(|count| bytes.len() != RNAM_HEADER_SIZE + count * RNAM_ROW_SIZE) {
        warnings.push(format!("rewrite_raw_wrld_large_refs_bad_rnam_len:{}", bytes.len()));
        return false;
    }
    let mut changed = false;
    for row in bytes[RNAM_HEADER_SIZE..].chunks_exact_mut(RNAM_ROW_SIZE) {
        let raw = u32::from_le_bytes(row[..4].try_into().unwrap());
        if raw == 0 || raw >> 24 != 0 {
            continue;
        }
        match remap(raw) {
            Some(target) => {
                if target != raw {
                    row[..4].copy_from_slice(&target.to_le_bytes());
                    changed = true;
                }
            }
            None => warnings.push(format!("rewrite_raw_wrld_large_refs_unmapped:{raw:08X}")),
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::placed_world::test_support::{raw_u32, record, sub};

    fn rnam(rows: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(-3_i16).to_le_bytes());
        out.extend_from_slice(&7_i16.to_le_bytes());
        out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
        for row in rows {
            out.extend_from_slice(&row.to_le_bytes());
            out.extend_from_slice(&[1, 0, 2, 0]);
        }
        out
    }

    #[test]
    fn rewrites_source_local_rows_and_warns_on_bad_tables() {
        let mut items = vec![
            ParsedItem::Record(record("WRLD", 0x0800_0001, 0, vec![sub("RNAM", rnam(&[0x0000_1234, 0x0100_5555, 0x0000_9999]))])),
            ParsedItem::Record(record("WRLD", 0x0800_0002, 0, vec![sub("RNAM", vec![0; 9])])),
        ];
        let report = rewrite(&mut items, &mut |raw| (raw == 0x1234).then_some(0x0800_1234));
        assert_eq!(report.changed, vec![0x0800_0001]);
        assert_eq!(
            report.warnings,
            vec!["rewrite_raw_wrld_large_refs_unmapped:00009999".to_string(), "rewrite_raw_wrld_large_refs_bad_rnam_len:9".to_string()]
        );
        let ParsedItem::Record(world) = &items[0] else { unreachable!() };
        let data = &world.subrecords[0].data;
        assert_eq!(raw_u32(data, 4), 3, "header count untouched");
        assert_eq!([raw_u32(data, 8), raw_u32(data, 16), raw_u32(data, 24)], [0x0800_1234, 0x0100_5555, 0x0000_9999]);
    }
}
