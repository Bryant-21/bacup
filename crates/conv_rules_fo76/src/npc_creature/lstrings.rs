//! Localized string ids allocated over the world's target tables.

use conv_core::strings::{Kind, StringTables};

pub fn table_type(field: &[u8; 4]) -> Kind {
    match field {
        b"DESC" | b"ITXT" => Kind::DlStrings,
        b"NAM1" => Kind::IlStrings,
        _ => Kind::Strings,
    }
}

pub fn id_for_text(strings: &mut StringTables, text: &str, kind: Kind) -> u32 {
    strings.id_for_text(text, kind).unwrap_or_else(|| strings.allocate(text, kind))
}

/// An lstring whose text could not be resolved: kept when the id already names a string of this table type,
/// else a `LOC_xxxxxxxx` placeholder text.
pub fn id_for_unresolved(strings: &mut StringTables, id: u32, kind: Kind) -> u32 {
    if strings.has_id(id, kind) { id } else { id_for_text(strings, &format!("LOC_{id:08X}"), kind) }
}
