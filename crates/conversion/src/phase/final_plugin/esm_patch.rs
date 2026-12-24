//! `EsmPatch`: CELL stamps (precombine and previs) applied to the held final plugin
//! before its one write, instead of rewriting the written ESM.

use conv_core::error::ConversionError;
use bytes::Bytes;
use esp_authoring_core::plugin_runtime::{ParsedItem, plugin_handle_store_ref};
use rustc_hash::{FxHashMap, FxHashSet};

const HEADER_SIZE: usize = 24;
const CELL_CHILDREN_GROUP: i32 = 6;

#[derive(Clone, Debug, Default)]
pub struct EsmPatch {
    /// Whole replacement CELL records (header and payload) by FormID, as the stamped plugin holds
    /// them; written verbatim.
    pub records: Vec<(u32, Vec<u8>)>,
    /// CELLs every record under which takes `date` as its version-control date.
    pub dated_cells: FxHashSet<u32>,
    pub date: u16,
}

/// The stamped records' version-control date (previs `date_version_control`): a record with no
/// date, or one newer than the stamp, would have its precalculated data cleared by the game.
fn dated(version_control: u32, date: u16) -> u32 {
    let current = version_control as u16;
    if current == 0 || current > date { (version_control & 0xFFFF_0000) | u32::from(date) } else { version_control }
}

/// Applies `patch` to the plugin behind `handle_id`; returns the CELLs replaced.
pub fn apply_esm_patch(handle_id: u64, patch: &EsmPatch) -> Result<usize, ConversionError> {
    let mut records: FxHashMap<u32, &[u8]> = FxHashMap::default();
    for (form_id, bytes) in &patch.records {
        if bytes.len() < HEADER_SIZE || &bytes[..4] != b"CELL" || bytes[12..16] != form_id.to_le_bytes() {
            return Err(ConversionError::InvalidData(format!("EsmPatch: replacement for {form_id:08X} is not that CELL record")));
        }
        records.insert(*form_id, bytes);
    }
    let mut store = plugin_handle_store_ref().lock().map_err(|_| ConversionError::InvalidData("plugin handle store poisoned".to_string()))?;
    let slot = store.get_mut(&handle_id).ok_or_else(|| ConversionError::Missing(format!("unknown plugin handle: {handle_id}")))?;
    let mut replaced = 0;
    walk(&mut slot.parsed.root_items, patch, &records, false, &mut replaced);
    slot.invalidate_sections();
    if replaced != records.len() {
        return Err(ConversionError::InvalidData(format!("EsmPatch: replaced {replaced} CELL records but {} were requested", records.len())));
    }
    Ok(replaced)
}

fn walk(items: &mut [ParsedItem], patch: &EsmPatch, records: &FxHashMap<u32, &[u8]>, in_dated: bool, replaced: &mut usize) {
    for item in items {
        match item {
            ParsedItem::Group(group) => {
                let dated = in_dated
                    || (group.group_type == CELL_CHILDREN_GROUP && patch.dated_cells.contains(&u32::from_le_bytes(group.label)));
                walk(&mut group.children, patch, records, dated, replaced);
            }
            ParsedItem::Record(record) => match records.get(&record.form_id).filter(|_| record.signature == "CELL") {
                Some(bytes) => {
                    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                    let half = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
                    record.flags = word(8);
                    record.version_control = word(16);
                    record.form_version = Some(half(20));
                    record.version2 = Some(half(22));
                    record.subrecords = Vec::new();
                    record.raw_payload = Some(Bytes::copy_from_slice(&bytes[HEADER_SIZE..]));
                    record.parse_error = None;
                    *replaced += 1;
                }
                None if in_dated => record.version_control = dated(record.version_control, patch.date),
                None => {}
            },
        }
    }
}
