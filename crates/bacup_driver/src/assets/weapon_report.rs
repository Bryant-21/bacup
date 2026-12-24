//! Weapon metadata rows, their form-key index and the per-slot diagnostics store
//! (the report writer and collector are not part of the native driver).

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::model::{py_str, py_truthy};

pub type MetadataRow = Map<String, Value>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WeaponSlotDiagnostic {
    pub n: u8,
    pub omod_emitted: bool,
    pub nif_diff_block_count: i64,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StoredWeaponDiagnostic {
    pub ammo_decision: String,
    pub slots: BTreeMap<u8, WeaponSlotDiagnostic>,
}

/// The orchestrator's weapon diagnostics mapping, keyed by weapon EditorID.
#[derive(Clone, Debug, Default)]
pub struct WeaponDiagnosticStore {
    pub weapons: HashMap<String, StoredWeaponDiagnostic>,
}

impl WeaponDiagnosticStore {
    pub fn update_slot(&mut self, weap_eid: &str, slot: u8, status: &str, omod_emitted: bool, nif_diff_block_count: i64) {
        let weapon = self
            .weapons
            .entry(weap_eid.to_string())
            .or_insert_with(|| StoredWeaponDiagnostic { ammo_decision: "converted".into(), slots: BTreeMap::new() });
        weapon.slots.insert(
            slot,
            WeaponSlotDiagnostic { n: slot, omod_emitted, nif_diff_block_count, status: status.into() },
        );
    }
}

fn parse_hex(text: &str) -> Option<u32> {
    let text = text.trim();
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")).unwrap_or(text);
    u64::from_str_radix(digits, 16).ok().map(|value| (value & 0x00FF_FFFF) as u32)
}

pub fn form_key_variants(form_key: &str) -> Vec<String> {
    let Some((left, right)) = form_key.split_once(':') else {
        return vec![form_key.to_string()];
    };
    let mut variants = vec![form_key.to_string()];
    let extra = if left.contains('.') {
        parse_hex(right).map(|id| format!("{id:06X}:{left}"))
    } else if right.contains('.') {
        parse_hex(left).map(|id| format!("{right}:{id:06X}"))
    } else {
        None
    };
    if let Some(extra) = extra
        && !variants.contains(&extra)
    {
        variants.push(extra);
    }
    variants
}

fn row_str(row: &MetadataRow, key: &str) -> String {
    row.get(key).filter(|value| py_truthy(value)).map(py_str).unwrap_or_default()
}

/// The ordering `weapon_metadata_rows` applies to the rows the native run returns.
pub fn order_weapon_metadata_rows(mut rows: Vec<MetadataRow>) -> Vec<MetadataRow> {
    rows.sort_by_key(|row| (row_str(row, "source_form_key").to_lowercase(), row_str(row, "editor_id").to_lowercase()));
    rows
}

/// Rows keyed by every source form-key variant and by `eid:<casefolded editor id>`.
pub fn weapon_metadata_index(rows: &[MetadataRow]) -> HashMap<String, &MetadataRow> {
    let mut index = HashMap::new();
    for row in rows {
        for key in form_key_variants(&row_str(row, "source_form_key")) {
            index.insert(key, row);
        }
        let editor_id = row_str(row, "editor_id");
        if !editor_id.is_empty() {
            index.insert(format!("eid:{}", editor_id.to_lowercase()), row);
        }
    }
    index
}
