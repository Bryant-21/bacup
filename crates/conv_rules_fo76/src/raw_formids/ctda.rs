//! FO76 condition (`CTDA`/`CTDT`) FormID parameters: which slots hold a FormID, and their rewrite. Also read
//! by the conversion phases that export conditions.

use rustc_hash::FxHashMap;

use super::{Cx, Field, put};
use crate::actor_values::fo4_hardcoded_actor_value;
use crate::family::u32_at;
use crate::translate::conditions::FO4_PLAYER_REF_FORM_ID;

const PARAM1_FORMID_FUNCTIONS: &[u16] = &[
    1, 14, 27, 32, 42, 43, 44, 45, 47, 56, 59, 60, 62, 66, 67, 68, 69, 71, 72, 73, 74, 75, 79, 84, 99, 105, 109, 117, 122, 129, 131,
    132, 136, 142, 148, 149, 152, 161, 162, 163, 172, 180, 181, 182, 193, 195, 197, 199, 214, 223, 228, 230, 246, 248, 250, 258, 259,
    261, 262, 264, 266, 267, 277, 278, 280, 359, 360, 362, 366, 370, 372, 373, 375, 376, 378, 398, 403, 408, 409, 410, 414, 426, 438,
    439, 444, 445, 448, 449, 450, 459, 463, 465, 477, 479, 493, 494, 497, 501, 506, 507, 510, 511, 512, 513, 515, 516, 517, 518, 522,
    523, 524, 525, 533, 534, 535, 543, 550, 552, 560, 561, 562, 563, 565, 566, 567, 577, 579, 584, 591, 592, 595, 596, 598, 600, 601,
    603, 604, 605, 606, 608, 610, 617, 624, 625, 626, 629, 637, 639, 640, 650, 651, 652, 661, 664, 678, 682, 691, 692, 693, 696, 697,
    699, 705, 707, 713, 719, 720, 722, 736, 737, 741, 742, 749, 753, 754, 766, 772, 773, 783, 802, 804, 806, 807, 808, 809, 810, 832,
    833, 834, 835, 836, 840, 841, 844, 845, 849, 852, 853, 854, 856, 857, 858, 859, 863, 865, 869, 870, 871, 875, 876, 881, 882, 884,
    890, 891, 895, 904, 905, 906, 907, 911, 914, 917, 920, 921, 931, 936, 937, 5001, 5004, 8003, 8005, 8007, 10005, 10007, 10009,
    10010, 10011, 10013, 10016, 12002,
];

const PARAM2_FORMID_FUNCTIONS: &[u16] = &[149, 180, 181, 230, 280, 576, 577, 600, 601, 603, 604, 605, 608, 610, 650, 846];

const ACTOR_VALUE_PARAMETER_1_FUNCTIONS: &[u16] = &[14, 109, 277, 494, 506, 511, 640, 661, 696];

const USE_ALIASES_FLAG: u8 = 0x02;

const USE_PACKDATA_FLAG: u8 = 0x08;

/// Functions whose Parameter #1 is typed `ptAlias` in xEdit's FO76 condition table (`GetIsAliasRef` 566,
/// ...): always a quest-alias index, flag or not.
const QUEST_ALIAS_PARAMETER_1_FUNCTIONS: &[u16] = &[181, 360, 566, 567, 598, 600, 601, 604, 605, 608, 610, 626, 907];

/// Functions whose Parameter #1 is a reference / actor / package type, which xEdit reads as an alias index
/// under `USE_ALIASES_FLAG` (validating an alias index as a FormID drops or retargets the condition).
const ALIAS_INDEX_PARAMETER_1_FUNCTIONS: &[u16] = &[
    1, 27, 32, 42, 43, 44, 45, 66, 79, 99, 105, 122, 132, 136, 161, 162, 172, 180, 258, 259, 261, 370, 378, 403, 408, 414, 438, 449,
    463, 477, 512, 513, 515, 516, 517, 518, 522, 523, 524, 525, 577, 584, 603, 624, 639, 650, 652, 678, 705, 719, 720, 753, 754, 772,
    773, 802, 804, 806, 807, 808, 809, 810, 835, 836, 863, 920,
];

const GET_IS_CURRENT_PACKAGE: u16 = 161;
const RUN_ON_QUEST_ALIAS: u32 = 5;

pub fn fo76_condition_has_reference_parameter(function_id: u16) -> bool {
    [PARAM1_FORMID_FUNCTIONS, PARAM2_FORMID_FUNCTIONS, QUEST_ALIAS_PARAMETER_1_FUNCTIONS, ALIAS_INDEX_PARAMETER_1_FUNCTIONS]
        .iter()
        .any(|functions| functions.contains(&function_id))
}

/// `GetStageDone` (59) in its FO76 shape carries the stage in Parameter #1 with Parameter #2 = 0, no FormID;
/// `strip_invalid_quest_condition_params` lowers it later.
fn is_source_shaped_get_stage_done(bytes: &[u8], function_id: u16) -> bool {
    function_id == 59 && u32_at(bytes, 16) == Some(0)
}

pub(super) fn local_stage_collides_with_nonquest(bytes: &[u8], cx: &Cx) -> bool {
    if bytes.len() != 32 || bytes[0] & 0x04 != 0 || !is_source_shaped_get_stage_done(bytes, u16::from_le_bytes([bytes[8], bytes[9]])) {
        return false;
    }
    let Some(stage) = u32_at(bytes, 12).filter(|n| *n <= u16::MAX as u32) else { return false };
    cx.encoded.get(&stage).and_then(|target| cx.sig(*target)).is_some_and(|sig| sig != b"QUST")
}

fn holds_alias_index_parameter_1(bytes: &[u8], function_id: u16) -> bool {
    if QUEST_ALIAS_PARAMETER_1_FUNCTIONS.contains(&function_id) {
        return true;
    }
    if bytes[0] & USE_ALIASES_FLAG == 0 || !ALIAS_INDEX_PARAMETER_1_FUNCTIONS.contains(&function_id) {
        return false;
    }
    !(function_id == GET_IS_CURRENT_PACKAGE && u32_at(bytes, 20) == Some(RUN_ON_QUEST_ALIAS))
}

pub fn condition_reads_owner_alias(bytes: &[u8]) -> bool {
    bytes.len() >= 32 && (u32_at(bytes, 20) == Some(RUN_ON_QUEST_ALIAS) || holds_alias_index_parameter_1(bytes, u16::from_le_bytes([bytes[8], bytes[9]])))
}

/// A package's procedure-tree condition under `USE_PACKDATA_FLAG` names one of the package's data inputs in a
/// reference / actor / package parameter (Skyrim ForceGreet's `GetDetected(PackData 17)`), not a FormID.
fn holds_package_data_index_parameter_1(bytes: &[u8], function_id: u16) -> bool {
    bytes[0] & USE_PACKDATA_FLAG != 0 && ALIAS_INDEX_PARAMETER_1_FUNCTIONS.contains(&function_id)
}

fn param1_is_formid(bytes: &[u8], function_id: u16) -> bool {
    PARAM1_FORMID_FUNCTIONS.binary_search(&function_id).is_ok()
        && !is_source_shaped_get_stage_done(bytes, function_id)
        && !holds_alias_index_parameter_1(bytes, function_id)
        && !holds_package_data_index_parameter_1(bytes, function_id)
}

pub fn fo76_condition_references(bytes: &[u8]) -> Vec<u32> {
    fo76_condition_reference_offsets(bytes).into_iter().filter_map(|offset| u32_at(bytes, offset)).filter(|value| *value != 0).collect()
}

pub fn fo76_condition_reference_offsets(bytes: &[u8]) -> Vec<usize> {
    if bytes.len() < 32 {
        return Vec::new();
    }
    let function_id = u16::from_le_bytes([bytes[8], bytes[9]]);
    let mut offsets = Vec::new();
    if bytes[0] & 0x04 != 0 {
        offsets.push(4);
    }
    if param1_is_formid(bytes, function_id) {
        offsets.push(12);
    }
    if PARAM2_FORMID_FUNCTIONS.binary_search(&function_id).is_ok() {
        offsets.push(16);
    }
    if u32_at(bytes, 20) == Some(2) {
        offsets.push(24);
    }
    offsets
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RawConditionRewrite {
    Unchanged,
    Changed,
    Drop,
}

/// Rewrites a condition's FormID parameters: a mapped source-local id becomes its target, an unmapped one the
/// first master lacks drops the condition.
pub fn rewrite_raw_condition_bytes(bytes: &mut [u8], encoded: &FxHashMap<u32, u32>, valid: &mut dyn FnMut(u32) -> bool, fo76_source: bool) -> RawConditionRewrite {
    rewrite_condition(bytes, encoded, valid, fo76_source, false)
}

fn rewrite_condition(bytes: &mut [u8], encoded: &FxHashMap<u32, u32>, valid: &mut dyn FnMut(u32) -> bool, fo76_source: bool, quest: bool) -> RawConditionRewrite {
    if bytes.len() < 10 {
        return RawConditionRewrite::Unchanged;
    }
    let function_id = u16::from_le_bytes([bytes[8], bytes[9]]);
    let mut offsets = Vec::new();
    if bytes[0] & 0x04 != 0 {
        offsets.push(4);
    }
    if param1_is_formid(bytes, function_id) {
        offsets.push(12);
    }
    if PARAM2_FORMID_FUNCTIONS.binary_search(&function_id).is_ok() {
        offsets.push(16);
    }
    if bytes.len() >= 28 && u32_at(bytes, 20) == Some(2) {
        offsets.push(24);
    }
    let mut changed = false;
    for offset in offsets {
        let Some(raw) = u32_at(bytes, offset) else { continue };
        if raw == 0 || raw >> 24 != 0 {
            continue;
        }
        match encoded.get(&raw) {
            Some(target) if *target == raw => {}
            Some(target) => {
                put(bytes, offset, *target);
                changed = true;
            }
            None if valid(raw) => {}
            // Story Manager tests distance from Reference1 to persistent markers. The placed-child
            // pass repair_final_quest_reference_conditions can rebind or reject them after terrain.
            None if fo76_source && quest && offset == 12 && function_id == 1 && u32_at(bytes, 20) == Some(7) && u32_at(bytes, 28) == Some(0x3152) => {}
            // PlayerRef has no record in Fallout4.esm. Objective gates run on it or use GetDistance(PlayerRef).
            None if fo76_source && raw == FO4_PLAYER_REF_FORM_ID && (offset == 24 || (offset == 12 && function_id == 1)) => {}
            // FO76 shares FO4's engine-registered actor value ids, which have no record to map or validate.
            None if offset == 12 && ACTOR_VALUE_PARAMETER_1_FUNCTIONS.contains(&function_id) && fo4_hardcoded_actor_value(raw, fo76_source).is_some() => {}
            None => return RawConditionRewrite::Drop,
        }
    }
    if changed { RawConditionRewrite::Changed } else { RawConditionRewrite::Unchanged }
}

pub(super) fn rewrite_record(fs: &mut Vec<Field<'_>>, cx: &Cx, quest: bool) -> bool {
    let mut changed = false;
    let mut dropping_strings = false;
    let before = fs.len();
    let mut kept = Vec::with_capacity(fs.len());
    for mut f in fs.drain(..) {
        if dropping_strings {
            if matches!(&f.sub.sig, b"CIS1" | b"CIS2") {
                changed = true;
                continue;
            }
            dropping_strings = false;
        }
        if matches!(&f.sub.sig, b"CTDA" | b"CTDT") && f.is_bytes() {
            match rewrite_condition(&mut f.sub.data, &cx.encoded, &mut |raw| cx.valid(raw), cx.fo76_source, quest) {
                RawConditionRewrite::Unchanged => {}
                RawConditionRewrite::Changed => changed = true,
                RawConditionRewrite::Drop => {
                    changed = true;
                    dropping_strings = true;
                    continue;
                }
            }
        }
        kept.push(f);
    }
    if kept.len() != before {
        sync_condition_counts(&mut kept);
    }
    *fs = kept;
    changed
}

/// Each `CITC` counts the `CTDA`/`CTDT` after it: FO4's procedure-tree loader reads exactly that many and
/// then expects the branch's `PNAM`/`PRCB`, so a stale count leaves the branch with a null procedure (CTD).
fn sync_condition_counts(fs: &mut [Field<'_>]) {
    for i in 0..fs.len() {
        if fs[i].sub.sig != *b"CITC" || fs[i].sub.data.len() < 4 {
            continue;
        }
        let count = fs[i + 1..].iter().take_while(|f| matches!(&f.sub.sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2")).filter(|f| matches!(&f.sub.sig, b"CTDA" | b"CTDT")).count() as u32;
        fs[i].sub.data[..4].copy_from_slice(&count.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(function_id: u16, parameter_1: u32) -> Vec<u8> {
        let mut b = vec![0u8; 32];
        b[8..10].copy_from_slice(&function_id.to_le_bytes());
        b[12..16].copy_from_slice(&parameter_1.to_le_bytes());
        b
    }

    #[test]
    fn fo76_objective_conditions_keep_player_ref_in_reference_slots() {
        const CELL: u32 = 0x12_94F4;
        const TARGET_CELL: u32 = 0x0812_94F4;
        let encoded = FxHashMap::from_iter([(CELL, TARGET_CELL)]);
        let mut in_cell = row(67, CELL);
        put(&mut in_cell, 20, 2);
        put(&mut in_cell, 24, 0x14);
        for comparison in [1.0_f32, 0.0] {
            let mut condition = in_cell.clone();
            put(&mut condition, 4, comparison.to_bits());
            let mut expected = condition.clone();
            put(&mut expected, 12, TARGET_CELL);
            assert_eq!(rewrite_raw_condition_bytes(&mut condition, &encoded, &mut |_| false, true), RawConditionRewrite::Changed);
            assert_eq!(condition, expected);
        }
        assert_eq!(rewrite_raw_condition_bytes(&mut row(1, 0x14), &encoded, &mut |_| false, true), RawConditionRewrite::Unchanged);
        assert_eq!(rewrite_raw_condition_bytes(&mut in_cell.clone(), &encoded, &mut |_| false, false), RawConditionRewrite::Drop);
        assert_eq!(rewrite_raw_condition_bytes(&mut row(67, 0x14), &encoded, &mut |_| false, true), RawConditionRewrite::Drop);
        put(&mut in_cell, 24, 0x12_3456);
        assert_eq!(rewrite_raw_condition_bytes(&mut in_cell, &encoded, &mut |_| false, true), RawConditionRewrite::Drop);
    }

    #[test]
    fn engine_actor_values_survive_and_other_unmapped_ids_drop() {
        let encoded = FxHashMap::default();
        let mut none_valid = |_: u32| false;
        assert_eq!(rewrite_raw_condition_bytes(&mut row(14, 0x2BC), &encoded, &mut none_valid, true), RawConditionRewrite::Unchanged);
        assert_eq!(rewrite_raw_condition_bytes(&mut row(67, 0x2BC), &encoded, &mut none_valid, true), RawConditionRewrite::Drop);
        assert_eq!(rewrite_raw_condition_bytes(&mut row(14, 0x32C), &encoded, &mut none_valid, true), RawConditionRewrite::Drop);
        assert_eq!(rewrite_raw_condition_bytes(&mut row(14, 0x2F5), &encoded, &mut none_valid, false), RawConditionRewrite::Unchanged);
        assert_eq!(rewrite_raw_condition_bytes(&mut row(14, 0x12_3456), &encoded, &mut none_valid, true), RawConditionRewrite::Drop);
    }
}
