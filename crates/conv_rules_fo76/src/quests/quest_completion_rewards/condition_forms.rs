//! FO76 condition forms (`CNDF`, dereferenced by condition function 875) inlined into currency-row
//! conditions, and the `GetNumTimesCompletedQuest` (857) lowering the inlined rows go through. The CNDF
//! catalog is built from the source plugin per call: only quests with a currency row behind a condition form
//! pay for it.

use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;

use conv_core::world::World;

const CONDITION_FORM: u16 = 875;
const GET_NUM_TIMES_COMPLETED_QUEST: u16 = 857;
const GET_QUEST_COMPLETED: u16 = 543;
const OR_FLAG: u8 = 0x01;
const GLOBAL_FLAG: u8 = 0x04;
const ROW_LEN: usize = 32;
const RUN_ON_EVENT_DATA: u32 = 7;
const EVENT_DATA_REFERENCE_3_SELECTOR: u32 = 0x0000_3352;
const COMPLETION_COUNT_PROBES: [f32; 6] = [1.0, 2.0, 3.0, 5.0, 10.0, 1.0e9];
const FO4_MAX_CONDITION_RUN_ON: u32 = 7;
const FO76_REMAPPED: &[u16] = &[10016, 10017, 276, 579, 828, 844, 856, 876, 833, 917];

fn u16_at(row: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(row.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(row: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(row.get(at..at + 4)?.try_into().ok()?))
}

fn operator(row: &[u8]) -> Option<u8> {
    row.first().map(|b| (b >> 5) & 0x07)
}

fn comparison(row: &[u8]) -> Option<f32> {
    (row.len() >= 8 && row[0] & GLOBAL_FLAG == 0).then(|| f32::from_le_bytes(row[4..8].try_into().unwrap()))
}

fn matches(value: f32, operator: u8, comparison: f32) -> bool {
    match operator {
        0 => value == comparison,
        1 => value != comparison,
        2 => value > comparison,
        3 => value >= comparison,
        4 => value < comparison,
        5 => value <= comparison,
        _ => false,
    }
}

fn quest_completed_comparison(operator: u8, comparison: f32) -> Option<(f32, bool)> {
    if operator > 5 || !comparison.is_finite() {
        return None;
    }
    let at_zero = matches(0.0, operator, comparison);
    let positive = COMPLETION_COUNT_PROBES.iter().filter(|&&count| matches(count, operator, comparison)).count();
    match (at_zero, positive) {
        (true, 0) => Some((0.0, true)),
        (false, 0) | (true, _) => None,
        (false, matched) => Some((1.0, matched == COMPLETION_COUNT_PROBES.len())),
    }
}

fn story_manager_completion_gate(row: &[u8]) -> bool {
    row.len() >= 32
        && matches!(row[0], 0x00 | 0xA0)
        && u16_at(row, 8) == Some(GET_NUM_TIMES_COMPLETED_QUEST)
        && u32_at(row, 12).is_some_and(|quest| quest != 0)
        && u32_at(row, 16) == Some(0)
        && u32_at(row, 20) == Some(RUN_ON_EVENT_DATA)
        && u32_at(row, 24) == Some(0)
        && u32_at(row, 28) == Some(EVENT_DATA_REFERENCE_3_SELECTOR)
        && matches!(operator(row), Some(0 | 5))
        && comparison(row) == Some(0.0)
}

pub(super) fn lower_completion_count(row: &[u8]) -> Option<Vec<u8>> {
    if story_manager_completion_gate(row) && operator(row) == Some(5) {
        return None;
    }
    if row.len() < 32 || u16_at(row, 8) != Some(GET_NUM_TIMES_COMPLETED_QUEST) || u32_at(row, 12).is_none_or(|quest| quest == 0) {
        return None;
    }
    let (target, exact) = quest_completed_comparison(operator(row)?, comparison(row)?)?;
    let mut out = row.to_vec();
    out[8..10].copy_from_slice(&GET_QUEST_COMPLETED.to_le_bytes());
    out[0] &= 0x1F;
    out[4..8].copy_from_slice(&target.to_le_bytes());
    out[16..20].fill(0);
    out[20..24].fill(0);
    out[24..28].fill(0);
    out[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
    exact.then_some(out)
}

struct ConditionForm {
    rows: Vec<Vec<u8>>,
    has_parameter_strings: bool,
}

fn is_ored(row: &[u8]) -> bool {
    row.first().is_some_and(|flags| flags & OR_FLAG != 0)
}

fn with_or_flag(row: &[u8], ored: bool) -> Vec<u8> {
    let mut out = row.to_vec();
    if let Some(flags) = out.first_mut() {
        if ored {
            *flags |= OR_FLAG;
        } else {
            *flags &= !OR_FLAG;
        }
    }
    out
}

fn negated(row: &[u8]) -> Option<Vec<u8>> {
    let complement = match operator(row)? {
        0 => 1,
        1 => 0,
        2 => 5,
        3 => 4,
        4 => 3,
        5 => 2,
        _ => return None,
    };
    let mut out = row.to_vec();
    out[0] = (out[0] & 0x1F) | (complement << 5);
    Some(out)
}

fn polarity(row: &[u8]) -> Option<bool> {
    match (operator(row)?, comparison(row)?) {
        (0, v) if v == 1.0 => Some(true),
        (0, v) if v == 0.0 => Some(false),
        (1, v) if v == 0.0 => Some(true),
        (1, v) if v == 1.0 => Some(false),
        _ => None,
    }
}

fn unusable_inlined_row(row: &[u8]) -> Option<String> {
    let function = u16_at(row, 8)?;
    let remapped = FO76_REMAPPED.contains(&function) || function == GET_NUM_TIMES_COMPLETED_QUEST;
    if !remapped && !conv_core::fo4::condition_function_exists(function) {
        return Some(format!("inlined condition function {function} has no FO4 slot"));
    }
    let run_on = u32_at(row, 20)?;
    (run_on > FO4_MAX_CONDITION_RUN_ON).then(|| format!("inlined condition run_on={run_on} has no FO4 slot"))
}

fn compose(expanded: &[Vec<u8>], slot_is_ored: bool, positive: bool, previous: Option<&[u8]>, next: Option<&[u8]>) -> Result<Vec<Vec<u8>>, ConversionError> {
    let no_complement = || ConversionError::Unsupported("condition operator has no complement".into());
    if expanded.is_empty() {
        return Err(ConversionError::InvalidData("condition form has no conditions".into()));
    }
    if expanded.len() == 1 {
        let row = if positive { expanded[0].clone() } else { negated(&expanded[0]).ok_or_else(no_complement)? };
        return Ok(vec![with_or_flag(&row, slot_is_ored)]);
    }
    if positive {
        if slot_is_ored {
            return Err(ConversionError::InvalidData("multi-condition form in an OR slot would need an AND inside an OR group".into()));
        }
        if is_ored(&expanded[0]) && previous.is_some_and(is_ored) {
            return Err(ConversionError::InvalidData("spliced OR group would merge with the preceding host group".into()));
        }
        if is_ored(expanded.last().unwrap()) && next.is_some_and(is_ored) {
            return Err(ConversionError::InvalidData("spliced OR group would merge with the following host group".into()));
        }
        return Ok(expanded.to_vec());
    }
    if expanded.iter().any(|row| is_ored(row)) {
        return Err(ConversionError::InvalidData("negating a form that contains an OR group would need an OR of ANDs".into()));
    }
    if !slot_is_ored {
        if previous.is_some_and(is_ored) {
            return Err(ConversionError::InvalidData("negated OR group would merge with the preceding host group".into()));
        }
        if next.is_some_and(is_ored) {
            return Err(ConversionError::InvalidData("negated OR group would merge with the following host group".into()));
        }
    }
    expanded.iter().map(|row| negated(row).map(|n| with_or_flag(&n, true)).ok_or_else(no_complement)).collect()
}

fn expand(rows: &[Vec<u8>], catalog: &FxHashMap<u32, ConditionForm>, own: u32, path: &mut Vec<u32>) -> Result<Vec<Vec<u8>>, ConversionError> {
    let mut out = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        if row.len() != ROW_LEN || u16_at(row, 8) != Some(CONDITION_FORM) {
            out.push(row.clone());
            continue;
        }
        let run_on = u32_at(row, 20).unwrap_or(u32::MAX);
        if run_on != 0 {
            return Err(ConversionError::InvalidData(format!("condition-form row run_on={run_on} is not Subject")));
        }
        if u32_at(row, 24) != Some(0) {
            return Err(ConversionError::InvalidData("condition-form row targets an explicit reference".into()));
        }
        let positive = polarity(row).ok_or(ConversionError::InvalidData("condition-form row is not a plain boolean test".into()))?;
        let target = u32_at(row, 12).unwrap_or(0);
        let form = (target >> 24 == own)
            .then(|| catalog.get(&(target & 0x00FF_FFFF)))
            .flatten()
            .ok_or_else(|| ConversionError::InvalidData(format!("condition form {target:08X} is not in the source plugin")))?;
        if form.has_parameter_strings {
            return Err(ConversionError::InvalidData(format!("condition form {target:08X} carries CIS1/CIS2 parameter strings")));
        }
        if path.contains(&target) {
            return Err(ConversionError::InvalidData(format!("cycle through condition form {target:08X}")));
        }
        path.push(target);
        let expanded = expand(&form.rows, catalog, own, path)?;
        path.pop();
        if let Some(reason) = expanded.iter().find_map(|row| unusable_inlined_row(row)) {
            return Err((reason).into());
        }
        let previous = index.checked_sub(1).and_then(|i| rows.get(i));
        out.extend(compose(&expanded, is_ored(row), positive, previous.map(Vec::as_slice), rows.get(index + 1).map(Vec::as_slice))?);
    }
    Ok(out)
}

fn clear_singleton_or_runs(rows: &mut [Vec<u8>]) {
    let mut index = 0;
    while index < rows.len() {
        if !is_ored(&rows[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < rows.len() && is_ored(&rows[index]) {
            index += 1;
        }
        if index == start + 1 {
            rows[start][0] &= !OR_FLAG;
        }
    }
}

pub(super) fn expand_condition_forms(world: &World, rows: &[Vec<u8>], lower: impl Fn(&[u8]) -> Vec<u8>) -> Result<Vec<Vec<u8>>, ConversionError> {
    let source = world.source.as_ref().ok_or(ConversionError::InvalidData("source condition-form catalog unavailable".into()))?;
    let mut catalog = FxHashMap::default();
    for raw in source.form_ids(b"CNDF") {
        let Some(rec) = source.read(*raw) else { continue };
        let mut rows: Vec<Vec<u8>> = rec.subs.iter().filter(|s| matches!(&s.sig, b"CTDA" | b"CTDT")).map(|s| lower(&s.data)).collect();
        clear_singleton_or_runs(&mut rows);
        let has_parameter_strings = rec.subs.iter().any(|s| matches!(&s.sig, b"CIS1" | b"CIS2"));
        catalog.insert(raw & 0x00FF_FFFF, ConditionForm { rows, has_parameter_strings });
    }
    let mut rows: Vec<Vec<u8>> = rows.iter().map(|row| lower(row)).collect();
    clear_singleton_or_runs(&mut rows);
    expand(&rows, &catalog, source.own_index(), &mut Vec::new())
}
