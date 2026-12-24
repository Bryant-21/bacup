//! Byte-level object-template (`OBTS`) edits shared by the family.

use rustc_hash::FxHashMap;

use conv_core::world::World;

use super::{encode_target, is_source_key};

const FIXED_HEADER_LEN: usize = 16;
const KEYWORD_COUNT_OFFSET: usize = 15;
const INCLUDE_PADDING_LEN: usize = 2;
const INCLUDE_ROW_LEN: usize = 7;
const PROPERTY_ROW_LEN: usize = 24;

/// Source object id to target FormID numbered for the output.
pub fn encoded_targets(world: &World<'_>) -> FxHashMap<u32, u32> {
    world
        .mappings()
        .filter(|(source, _)| is_source_key(world, *source))
        .filter_map(|(source, target)| Some((source.local, encode_target(world, target)?)))
        .collect()
}

pub fn keywords(bytes: &[u8]) -> Option<Vec<u32>> {
    let count = usize::from(*bytes.get(KEYWORD_COUNT_OFFSET)?);
    let keywords = bytes.get(FIXED_HEADER_LEN..FIXED_HEADER_LEN + count * 4)?;
    Some(keywords.chunks_exact(4).map(|raw| u32::from_le_bytes(raw.try_into().unwrap())).collect())
}

pub fn retain_includes(bytes: &mut Vec<u8>, keep: impl Fn(u32) -> bool) -> Option<u32> {
    let include_count = usize::try_from(u32::from_le_bytes(bytes.get(0..4)?.try_into().ok()?)).ok()?;
    let keyword_count = usize::from(*bytes.get(KEYWORD_COUNT_OFFSET)?);
    let start = FIXED_HEADER_LEN + keyword_count * 4 + INCLUDE_PADDING_LEN;
    let end = start + include_count * INCLUDE_ROW_LEN;
    let rows = bytes.get(start..end)?;
    let kept: Vec<u8> = rows
        .chunks_exact(INCLUDE_ROW_LEN)
        .filter(|row| keep(u32::from_le_bytes(row[..4].try_into().unwrap())))
        .flatten()
        .copied()
        .collect();
    let kept_count = kept.len() / INCLUDE_ROW_LEN;
    let dropped = u32::try_from(include_count - kept_count).ok()?;
    if dropped > 0 {
        let mut rebuilt = bytes[..start].to_vec();
        rebuilt[0..4].copy_from_slice(&u32::try_from(kept_count).ok()?.to_le_bytes());
        rebuilt.extend_from_slice(&kept);
        rebuilt.extend_from_slice(&bytes[end..]);
        *bytes = rebuilt;
    }
    Some(dropped)
}

fn rewrite_formid_at(bytes: &mut [u8], offset: usize, encoded: &FxHashMap<u32, u32>) -> bool {
    let Some(chunk) = bytes.get_mut(offset..offset + 4) else { return false };
    let raw = u32::from_le_bytes((&*chunk).try_into().unwrap());
    if raw == 0 || raw >> 24 != 0 {
        return false;
    }
    match encoded.get(&raw) {
        Some(target) if *target != raw => {
            chunk.copy_from_slice(&target.to_le_bytes());
            true
        }
        _ => false,
    }
}

fn is_material_swap_property(bytes: &[u8], row: usize) -> bool {
    bytes.get(row + 8..row + 10).is_some_and(|p| matches!(u16::from_le_bytes([p[0], p[1]]), 5 | 13 | 89))
}

/// Rewrites the keywords, includes and FormID property values of one OBTS.
pub fn rewrite_obts(bytes: &mut [u8], encoded: &FxHashMap<u32, u32>, is_valid_first_master: &mut dyn FnMut(u32) -> bool) -> bool {
    if bytes.len() < FIXED_HEADER_LEN + 2 {
        return false;
    }
    let include_count = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let property_count = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let keyword_count = bytes[KEYWORD_COUNT_OFFSET] as usize;
    let Some(after_keywords) = keyword_count.checked_mul(4).and_then(|l| FIXED_HEADER_LEN.checked_add(l)) else {
        return false;
    };
    let includes_start = after_keywords + INCLUDE_PADDING_LEN;
    let Some(includes_end) = include_count.checked_mul(INCLUDE_ROW_LEN).and_then(|l| includes_start.checked_add(l)) else {
        return false;
    };
    if bytes.len() < includes_end {
        return false;
    }
    let scan_properties = property_count
        .checked_mul(PROPERTY_ROW_LEN)
        .and_then(|l| includes_end.checked_add(l))
        .is_some_and(|end| end <= bytes.len());
    let mut changed = false;
    for index in 0..keyword_count {
        changed |= rewrite_formid_at(bytes, FIXED_HEADER_LEN + index * 4, encoded);
    }
    for index in 0..include_count {
        changed |= rewrite_formid_at(bytes, includes_start + index * INCLUDE_ROW_LEN, encoded);
    }
    if scan_properties {
        for index in 0..property_count {
            let row = includes_end + index * PROPERTY_ROW_LEN;
            if matches!(bytes.get(row), Some(4) | Some(6)) {
                changed |= rewrite_formid_at(bytes, row + 12, encoded);
                let raw = u32::from_le_bytes(bytes[row + 12..row + 16].try_into().unwrap());
                if raw != 0 && raw >> 24 == 0 && !is_valid_first_master(raw) {
                    bytes[row + 12..row + 16].copy_from_slice(&0u32.to_le_bytes());
                    changed = true;
                }
            } else if is_material_swap_property(bytes, row) {
                changed |= rewrite_formid_at(bytes, row + 12, encoded);
            }
            if is_material_swap_property(bytes, row) {
                changed |= rewrite_formid_at(bytes, row + 16, encoded);
            }
        }
    }
    changed
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyTarget {
    Weapon,
    Armor,
    Actor,
    Object,
}

impl PropertyTarget {
    pub fn of_form_type(form_type: u32) -> Self {
        match &form_type.to_le_bytes() {
            b"WEAP" => Self::Weapon,
            b"ARMO" | b"ARMA" => Self::Armor,
            b"NPC_" => Self::Actor,
            _ => Self::Object,
        }
    }

    pub fn accepts(self, property: u16) -> bool {
        match self {
            Self::Weapon => property <= 94,
            Self::Armor => property <= 13,
            Self::Actor => property <= 5,
            Self::Object => false,
        }
    }
}

pub fn strip_template_property_rows(bytes: &mut Vec<u8>, target: PropertyTarget) -> u32 {
    let Some((start, count)) = property_rows_span(bytes) else { return 0 };
    strip_property_rows(bytes, 4, start, count, target)
}

pub fn property_rows_span(bytes: &[u8]) -> Option<(usize, usize)> {
    if bytes.len() < FIXED_HEADER_LEN + 2 {
        return None;
    }
    let include_count = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let property_count = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let keyword_count = bytes[KEYWORD_COUNT_OFFSET] as usize;
    let start = keyword_count
        .checked_mul(4)
        .and_then(|l| FIXED_HEADER_LEN.checked_add(l))
        .and_then(|o| o.checked_add(INCLUDE_PADDING_LEN))
        .and_then(|o| include_count.checked_mul(INCLUDE_ROW_LEN).and_then(|l| o.checked_add(l)))?;
    Some((start, property_count))
}

pub fn strip_property_rows(bytes: &mut Vec<u8>, count_offset: usize, start: usize, count: usize, target: PropertyTarget) -> u32 {
    let Some(end) = count.checked_mul(PROPERTY_ROW_LEN).and_then(|l| start.checked_add(l)) else { return 0 };
    if end > bytes.len() {
        return 0;
    }
    let kept: Vec<u8> = bytes[start..end]
        .chunks_exact(PROPERTY_ROW_LEN)
        .filter(|row| target.accepts(u16::from_le_bytes([row[8], row[9]])))
        .flatten()
        .copied()
        .collect();
    let kept_count = kept.len() / PROPERTY_ROW_LEN;
    if kept_count == count {
        return 0;
    }
    bytes.splice(start..end, kept);
    bytes[count_offset..count_offset + 4].copy_from_slice(&(kept_count as u32).to_le_bytes());
    (count - kept_count) as u32
}
