//! Scrip, gold bullion and treasury-note rewards: `B21:CurrencyQuestRewards` pays them per stage, each
//! row gated by a quest-stage item (`QSDT` + the row's conditions) appended to its stage. Only
//! deterministic, single-entry currency chains are flattened; mixed or random lists keep the item path.

use conv_core::error::ConversionError;
use conv_codecs::vmad::{Value, Vmad};
use conv_codecs::{Codec, Game};
use rustc_hash::FxHashSet;

use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use super::super::rewards::{Attach, attach_script, form_field, object, property, raw_form, raw_form_at0, script, stage_index};
use super::{MAX_REWARD_LIST_DEPTH, condition_forms, reward_items};

const SCRIPT: &str = "B21:CurrencyQuestRewards";
const SCRIP: u32 = 0x3F7410;
const BULLION: u32 = 0x55C1C8;
const NOTES: u32 = 0x5A5443;
const GET_RANDOM_PERCENT: u16 = 77;

#[derive(Clone)]
struct CurrencyRow {
    stage: i32,
    item: FormKey,
    count: i32,
    amount: Option<FormKey>,
    conditions: Vec<Sub>,
}

#[derive(Default)]
pub(super) struct CurrencyRepair {
    pub changed: bool,
    pub consumed: FxHashSet<(i32, FormKey)>,
}

fn is_currency(world: &World, form: FormKey) -> bool {
    matches!(form.local, SCRIP | BULLION | NOTES) && world.source.as_ref().is_some_and(|s| world.name(form) == s.name)
}

fn is_condition(sub: &Sub) -> bool {
    matches!(&sub.sig, b"CTDA" | b"CIS1" | b"CIS2")
}

fn scalar(data: &[u8]) -> Option<f32> {
    Some(f32::from_le_bytes(data.get(..4)?.try_into().ok()?))
}

fn currency_item(world: &World, form: FormKey, stage: i32, count: i32, depth: usize) -> Option<CurrencyRow> {
    if is_currency(world, form) {
        return Some(CurrencyRow { stage, item: form, count, amount: None, conditions: Vec::new() });
    }
    if depth >= MAX_REWARD_LIST_DEPTH {
        return None;
    }
    let rec = world.source_record(form).filter(|r| r.sig == *b"LVLI")?;
    let entries: Vec<&Sub> = rec.subs.iter().filter(|s| s.sig == *b"LVLO").collect();
    if entries.len() != 1 {
        return None;
    }
    for sub in &rec.subs {
        if matches!(&sub.sig, b"LVCV" | b"LVOV") && scalar(&sub.data).is_some_and(|v| v != 0.0) {
            return None;
        }
        if matches!(&sub.sig, b"LVLG" | b"LVOC" | b"LVIT" | b"LVOT") && form_field(world, &sub.data).is_some() {
            return None;
        }
    }
    let entry = &entries[0].data;
    let (member, entry_count) = if entry.len() >= 12 {
        (raw_form_at0(world, &entry[4..])?, i32::from(u16::from_le_bytes([entry[8], entry[9]])))
    } else {
        (raw_form_at0(world, entry)?, 1)
    };
    if entry_count <= 0 {
        return None;
    }
    let quantity_global = rec.subs.iter().find(|s| s.sig == *b"LVIG").and_then(|s| form_field(world, &s.data));
    let quantity = if quantity_global.is_some() {
        1
    } else {
        let value = rec.subs.iter().find(|s| s.sig == *b"LVIV").and_then(|s| scalar(&s.data)).unwrap_or(1.0);
        if !value.is_finite() || value <= 0.0 || value >= i32::MAX as f32 || value.fract() != 0.0 {
            return None;
        }
        value as i32
    };
    let mut row = currency_item(world, member, stage, count.checked_mul(quantity)?.checked_mul(entry_count)?, depth + 1)?;
    if quantity_global.is_some() && row.amount.is_some() {
        return None;
    }
    row.amount = row.amount.or(quantity_global);
    row.conditions.extend(rec.subs.iter().filter(|s| is_condition(s)).cloned());
    Some(row)
}

fn collect(world: &World, quest: &Rec) -> (Vec<CurrencyRow>, FxHashSet<(i32, FormKey)>) {
    let mut rows = Vec::new();
    let mut consumed = FxHashSet::default();
    let mut stage = None;
    for (index, sub) in quest.subs.iter().enumerate() {
        match &sub.sig {
            b"INDX" => stage = stage_index(&sub.data),
            b"QRWD" => {
                let Some(stage) = stage else { continue };
                let Some(reward) = form_field(world, &sub.data).and_then(|r| world.source_record(r)).filter(|r| r.sig == *b"GMRW") else {
                    continue;
                };
                let start = quest.subs[..index].iter().rposition(|s| matches!(&s.sig, b"QSDT" | b"INDX")).unwrap_or(index);
                let stage_conditions: Vec<Sub> = quest.subs[start + 1..]
                    .iter()
                    .take_while(|s| !matches!(&s.sig, b"QSDT" | b"INDX" | b"QOBJ" | b"ANAM"))
                    .filter(|s| is_condition(s))
                    .cloned()
                    .collect();
                for group in reward.subs.split(|s| s.sig == *b"ITME") {
                    let mut guards = stage_conditions.clone();
                    guards.extend(group.iter().filter(|s| is_condition(s)).cloned());
                    let field = |sig: &[u8; 4]| group.iter().find(|s| s.sig == *sig).and_then(|s| form_field(world, &s.data));
                    if let (Some(item), Some(amount)) = (field(b"QRCO").filter(|item| is_currency(world, *item)), field(b"NAM8")) {
                        rows.push(CurrencyRow { stage, item, count: 1, amount: Some(amount), conditions: guards.clone() });
                    }
                    for qsrd in group.iter().filter(|s| s.sig == *b"QSRD") {
                        for (item, count) in reward_items(world, &qsrd.data) {
                            if let Some(mut row) = currency_item(world, item, stage, count, 0) {
                                let mut conditions = guards.clone();
                                conditions.append(&mut row.conditions);
                                row.conditions = conditions;
                                rows.push(row);
                                consumed.insert((stage, item));
                            }
                        }
                    }
                }
            }
            b"QOBJ" | b"ANAM" => stage = None,
            _ => {}
        }
    }
    (rows, consumed)
}

fn encode_target(world: &World, fk: FormKey) -> u32 {
    if fk.local == 0 {
        return 0;
    }
    world.target_raw(fk).unwrap_or((world.target.own_index() << 24) | fk.local)
}

pub(super) fn mapped_condition(world: &World, sub: &Sub, owner: u32) -> Result<Sub, ConversionError> {
    if sub.sig != *b"CTDA" {
        return Ok(sub.clone());
    }
    if sub.data.len() != 32 {
        return Err(ConversionError::InvalidData("currency_condition_wrong_size".into()));
    }
    let mut bytes = lower_quest_predicate(&sub.data);
    let u32_at = |bytes: &[u8], at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let mapped = |raw: u32| -> Result<u32, ConversionError> {
        raw_form(world, raw)
            .and_then(|form| world.map_source(form))
            .map(|form| encode_target(world, form))
            .ok_or_else(|| ConversionError::InvalidData(format!("currency_condition_unmapped:{raw:08X}")))
    };
    let function = u16::from_le_bytes([bytes[8], bytes[9]]);
    if bytes[0] & 0x04 != 0 {
        let value = mapped(u32_at(&bytes, 4))?;
        bytes[4..8].copy_from_slice(&value.to_le_bytes());
    }
    match function {
        837 => {
            let Some(vanilla) = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")) else {
                return Err(ConversionError::Missing("currency_player_master_missing".into()));
            };
            let vanilla = (vanilla as u32) << 24;
            bytes[8..12].copy_from_slice(&72u32.to_le_bytes());
            bytes[12..16].copy_from_slice(&(vanilla | 7).to_le_bytes());
            bytes[16..20].fill(0);
            bytes[20..24].copy_from_slice(&2u32.to_le_bytes());
            bytes[24..28].copy_from_slice(&(vanilla | 0x14).to_le_bytes());
            bytes[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
        }
        59 if u32_at(&bytes, 16) == 0 => {
            let stage = u32_at(&bytes, 12);
            if stage > u16::MAX as u32 {
                return Err(ConversionError::InvalidData("currency_stage_condition_ambiguous".into()));
            }
            bytes[12..16].copy_from_slice(&owner.to_le_bytes());
            bytes[16..20].copy_from_slice(&stage.to_le_bytes());
        }
        14 | 56 | 59 | 74 | 543 | 629 => {
            let value = mapped(u32_at(&bytes, 12))?;
            bytes[12..16].copy_from_slice(&value.to_le_bytes());
        }
        GET_RANDOM_PERCENT => {}
        _ => return Err(ConversionError::Unsupported(format!("currency_condition_unsupported:{function}"))),
    }
    if function != 837 && u32_at(&bytes, 20) == 2 {
        let value = mapped(u32_at(&bytes, 24))?;
        bytes[24..28].copy_from_slice(&value.to_le_bytes());
    }
    Ok(Sub { sig: sub.sig, data: bytes })
}

fn lower_quest_predicate(raw: &[u8]) -> Vec<u8> {
    let mut bytes = raw.to_vec();
    if bytes.len() != 32 {
        return bytes;
    }
    match u16::from_le_bytes([bytes[8], bytes[9]]) {
        5004 => bytes[8..12].copy_from_slice(&56u32.to_le_bytes()),
        833 | 917 => bytes[8..12].copy_from_slice(&59u32.to_le_bytes()),
        834 => bytes[8..12].copy_from_slice(&629u32.to_le_bytes()),
        857 => return condition_forms::lower_completion_count(&bytes).unwrap_or(bytes),
        _ => {}
    }
    bytes
}

/// One more item per row in its stage, gated by the row's conditions; returns their item indices.
pub(super) fn append_items(target: &mut Rec, rows: &[(i32, Vec<Sub>)]) -> Result<Vec<i32>, ConversionError> {
    let mut indices = vec![-1; rows.len()];
    let mut out = Vec::with_capacity(target.subs.len());
    let mut stage = None;
    let mut item_index = 0;
    let flush = |out: &mut Vec<Sub>, stage: Option<i32>, item_index: &mut i32, indices: &mut Vec<i32>| {
        let Some(stage) = stage else { return };
        for (index, row) in rows.iter().enumerate().filter(|(_, row)| row.0 == stage) {
            out.push(Sub { sig: *b"QSDT", data: vec![0] });
            out.extend(row.1.iter().cloned());
            indices[index] = *item_index;
            *item_index += 1;
        }
    };
    for sub in std::mem::take(&mut target.subs) {
        if matches!(&sub.sig, b"INDX" | b"QOBJ" | b"ANAM") {
            flush(&mut out, stage, &mut item_index, &mut indices);
            stage = if sub.sig == *b"INDX" { stage_index(&sub.data) } else { None };
            item_index = 0;
        }
        if sub.sig == *b"QSDT" {
            item_index += 1;
        }
        out.push(sub);
    }
    flush(&mut out, stage, &mut item_index, &mut indices);
    target.subs = out;
    if indices.iter().any(|index| *index < 0) {
        return Err(ConversionError::Missing("currency_reward_stage_missing".into()));
    }
    Ok(indices)
}

pub(super) fn repair(world: &World, source: &Rec, target: &mut Rec) -> Result<CurrencyRepair, ConversionError> {
    let (mut rows, consumed) = collect(world, source);
    if rows.is_empty() {
        return Ok(CurrencyRepair::default());
    }
    let mut edited = target.clone();
    let vmad = edited.first(b"VMAD").ok_or(ConversionError::Missing("currency_vmad_missing".into()))?.to_vec();
    let existing = Vmad::parse(&vmad, (Game::Fo4, *b"QUST"))
        .filter(|v| v.version == 6 && v.object_format == 2)
        .ok_or(ConversionError::InvalidData("currency_vmad_invalid".into()))?
        .scripts
        .into_iter()
        .filter(|s| s.name == SCRIPT.as_bytes())
        .collect::<Vec<_>>();
    let existing_indices = match existing.as_slice() {
        [] => None,
        [script] => {
            let indices = script
                .properties
                .iter()
                .find(|p| p.name == b"RewardStageItems")
                .and_then(|p| match &p.value {
                    Value::IntArray(values) => Some(values.clone()),
                    _ => None,
                })
                .ok_or(ConversionError::Missing("currency_existing_indices_missing".into()))?;
            if indices.len() != rows.len() {
                return Err(ConversionError::InvalidData("currency_existing_row_count_changed".into()));
            }
            Some(indices)
        }
        _ => return Err(ConversionError::Conflict("currency_duplicate_script".into())),
    };
    let limits: Vec<i32> = rows.iter().map(|row| if row.item.local == BULLION { 10000 } else { i32::MAX }).collect();
    for row in &mut rows {
        row.item = world.map_source(row.item).ok_or(ConversionError::InvalidData("currency_item_unmapped".into()))?;
        if let Some(amount) = row.amount {
            row.amount = Some(world.map_source(amount).ok_or(ConversionError::InvalidData("currency_amount_unmapped".into()))?);
        }
        if row.conditions.iter().any(|s| s.sig == *b"CTDA" && s.data.get(8..10) == Some(&875u16.to_le_bytes())) {
            if row.conditions.iter().any(|s| s.sig != *b"CTDA") {
                return Err(ConversionError::InvalidData("currency_condition_form_with_parameter_strings".into()));
            }
            let rows: Vec<Vec<u8>> = row.conditions.iter().map(|s| s.data.clone()).collect();
            row.conditions = condition_forms::expand_condition_forms(world, &rows, lower_quest_predicate)?
                .into_iter()
                .map(|data| Sub { sig: *b"CTDA", data })
                .collect();
        }
        row.conditions = row.conditions.iter().map(|s| mapped_condition(world, s, edited.form_id)).collect::<Result<_, _>>()?;
    }
    let indices = match existing_indices {
        Some(indices) => indices,
        None => append_items(&mut edited, &rows.iter().map(|row| (row.stage, row.conditions.clone())).collect::<Vec<_>>())?,
    };
    let objects = |forms: Vec<Option<FormKey>>| -> Option<Value> {
        Some(Value::ObjectArray(
            forms
                .into_iter()
                .map(|form| match form {
                    Some(form) => object(world, form),
                    None => Some(conv_codecs::vmad::Object { form_id: 0, alias: -1, unused: 0 }),
                })
                .collect::<Option<_>>()?,
        ))
    };
    let properties = vec![
        property("RewardStages", Value::IntArray(rows.iter().map(|row| row.stage).collect())),
        property("RewardStageItems", Value::IntArray(indices)),
        property("RewardItems", objects(rows.iter().map(|row| Some(row.item)).collect()).ok_or("currency_vmad_encode")?),
        property("RewardAmounts", objects(rows.iter().map(|row| row.amount).collect()).ok_or("currency_vmad_encode")?),
        property("RewardMultipliers", Value::IntArray(rows.iter().map(|row| row.count).collect())),
        property("HoldingLimits", Value::IntArray(limits)),
    ];
    let sub = edited.subs.iter_mut().find(|s| s.sig == *b"VMAD").expect("checked above");
    match attach_script(&mut sub.data, &script(SCRIPT, properties)) {
        Attach::AlreadyPresent => Ok(CurrencyRepair { changed: false, consumed }),
        Attach::Changed => {
            *target = edited;
            Ok(CurrencyRepair { changed: true, consumed })
        }
        Attach::Conflict(reason) => Err(ConversionError::InvalidData(format!("currency_vmad_attach:{reason}"))),
    }
}
