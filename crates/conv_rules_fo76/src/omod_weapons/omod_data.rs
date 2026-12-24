//! OMOD `DATA` layout: header, attach-parent slots, items, include rows, property rows.

pub const HEADER_LEN: usize = 20;
pub const INCLUDE_ROW_LEN: usize = 7;
pub const PROPERTY_ROW_LEN: usize = 24;
pub const FORM_TYPE_OFFSET: usize = 10;
const ITEM_ROW_LEN: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct DataLayout {
    pub include_count: usize,
    pub property_count: usize,
    pub includes_start: usize,
    pub includes_end: usize,
    pub properties_start: usize,
    pub properties_end: usize,
}

pub fn layout(bytes: &[u8]) -> Option<DataLayout> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize);
    if bytes.len() < HEADER_LEN + 8 {
        return None;
    }
    let include_count = u32_at(0)?;
    let property_count = u32_at(4)?;
    let item_count_offset = (HEADER_LEN + 4).checked_add(u32_at(HEADER_LEN)?.checked_mul(4)?)?;
    let includes_start = item_count_offset.checked_add(4)?.checked_add(u32_at(item_count_offset)?.checked_mul(ITEM_ROW_LEN)?)?;
    let includes_end = includes_start.checked_add(include_count.checked_mul(INCLUDE_ROW_LEN)?)?;
    let properties_end = includes_end.checked_add(property_count.checked_mul(PROPERTY_ROW_LEN)?)?;
    (properties_end <= bytes.len()).then_some(DataLayout {
        include_count,
        property_count,
        includes_start,
        includes_end,
        properties_start: includes_end,
        properties_end,
    })
}

pub fn form_type(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(FORM_TYPE_OFFSET..FORM_TYPE_OFFSET + 4)?.try_into().ok()?))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PropertyRow {
    pub value_type: u8,
    pub function: u8,
    pub property: u16,
    pub value1: u32,
    pub curve: u32,
}

impl PropertyRow {
    pub fn from_bytes(row: &[u8]) -> Self {
        Self {
            value_type: row[0],
            function: row[4],
            property: u16::from_le_bytes([row[8], row[9]]),
            value1: u32::from_le_bytes(row[12..16].try_into().unwrap()),
            curve: u32::from_le_bytes(row[20..24].try_into().unwrap()),
        }
    }
}

pub fn property_rows(bytes: &[u8]) -> Vec<PropertyRow> {
    layout(bytes)
        .map(|l| bytes[l.properties_start..l.properties_end].chunks_exact(PROPERTY_ROW_LEN).map(PropertyRow::from_bytes).collect())
        .unwrap_or_default()
}
