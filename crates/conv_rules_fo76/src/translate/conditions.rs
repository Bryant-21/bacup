//! FO76 condition rows (`CTDA`/`CTDT`, 32 raw bytes) to FO4: function remaps, condition-form (CNDF, function
//! 875) inlining, and the FO4-incompatible drop.

use conv_core::error::ConversionError;
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, World};
use rustc_hash::FxHashMap;

use super::fields::{edit, from_fo76, Entry, V};

pub const FO76_IS_IN_INTERIOR_ACOUSTIC_SPACE: u16 = 276;
pub const FO4_IS_IN_INTERIOR: u16 = 300;
pub const FO76_GET_STRONGEST_ENEMY_HAS_KEYWORD: u16 = 692;
pub const FO4_GET_COMBAT_TARGET_HAS_KEYWORD: u16 = 707;
pub const FO76_GET_IS_CURRENT_LOCATION_EXACT: u16 = 844;
pub const FO4_GET_IN_CURRENT_LOCATION: u16 = 359;
pub const FO76_EDITOR_LOCATION_HAS_KEYWORD: u16 = 579;
pub const FO4_LOCATION_HAS_KEYWORD: u16 = 562;
pub const FO76_GET_ACTOR_VALUE_FOR_CURRENT_LOCATION: u16 = 846;
pub const FO76_IS_QUEST_ACTIVE: u16 = 876;
pub const FO76_GET_QUEST_RUNNING_UNIQUE: u16 = 856;
pub const FO4_GET_QUEST_RUNNING: u16 = 56;
pub const FO76_GET_NUM_TIMES_COMPLETED_QUEST: u16 = 857;
pub const FO4_GET_QUEST_COMPLETED: u16 = 543;
pub const FO76_GET_STAGE_DONE_PLAYER_INSTANCE: u16 = 917;
pub const FO76_GET_STAGE_DONE_UNIQUE: u16 = 833;
pub const FO76_GET_STAGE_UNIQUE: u16 = 832;
pub const FO4_GET_STAGE_DONE: u16 = 59;
const FO76_GET_VM_QUEST_VARIABLE_UNIQUE: u16 = 834;
const FO4_GET_VM_QUEST_VARIABLE: u16 = 629;
const FO76_COMPLETION_COUNT_PROBES: [f32; 6] = [1.0, 2.0, 3.0, 5.0, 10.0, 1.0e9];
pub const FO76_GET_EVENT_DATA: u16 = 576;
const FO76_EVENT_DATA_KEYWORD_1_SELECTOR: u32 = 0x314B_0000;
const FO76_EVENT_DATA_LEVEL_SELECTOR: u32 = 0x3156_0002;
pub const FO4_INCREASE_LEVEL_STORY_MANAGER_ROOT: u32 = 0x0016_556F;
pub const FO76_HAS_KEYWORD: u16 = 560;
const FO76_EVENT_DATA_REFERENCE_3_SELECTOR: u32 = 0x0000_3352;
pub const RUN_ON_SUBJECT: u32 = 0;
pub const RUN_ON_TARGET: u32 = 1;
pub const RUN_ON_REFERENCE: u32 = 2;
pub const RUN_ON_QUEST_ALIAS: u32 = 5;
pub const RUN_ON_EVENT_DATA: u32 = 7;
const FO4_GET_IS_SEX: u16 = 70;
const GET_LEVEL: u16 = 80;
const GET_IS_CURRENT_WEATHER: u16 = 149;
const FO76_WEATHER_HAS_KEYWORD: u16 = 737;
const GET_VALUE: u16 = 14;
const FO76_PLAYER_LEVEL: u32 = 0x32C;
const FO4_WORKSHOP_PLAYER_OWNERSHIP: u32 = 0x33C;
/// The workshop belongs to a player, or to a teammate.
const FO76_WORKSHOP_OWNER_FUNCTIONS: [u16; 2] = [835, 836];
const USE_ALIASES_FLAG: u8 = 0x02;
const GET_GLOBAL_VALUE: u16 = 74;
/// `Update02_Quest_Meat`, 0 in the plugin.
const PRIMAL_CUTS_SEASON_GLOBAL: u32 = 0x54_E31F;
/// Primal Cuts and the story node that starts it and the Meat Cook's personal quest.
const PRIMAL_CUTS_START_RECORDS: [(&[u8; 4], u32); 2] = [(b"QUST", 0x54_B3F3), (b"SMBN", 0x54_F6D3)];
const WAYWARD_PLAYER_GENDER_INFO_FORM_IDS: [u32; 4] = [0x56_A169, 0x56_A16A, 0x56_A178, 0x56_A179];
pub const FO76_GET_IS_PLAYER: u16 = 828;
pub const FO4_GET_IS_ID: u16 = 72;
pub const FO4_PLAYER_ACTOR_FORM_ID: u32 = 0x0000_0007;
pub const FO4_PLAYER_REF_FORM_ID: u32 = 0x0000_0014;
pub const FO76_GET_CURRENCY_COUNT: u16 = 852;
pub const FO4_GET_ITEM_COUNT: u16 = 47;
pub const CAPS_FORM_ID: u32 = 0x0000_000F;
pub const FO76_REMAPPED_CONDITION_FUNCTION_IDS: &[u16] = &[
    10016,
    10017,
    FO76_IS_IN_INTERIOR_ACOUSTIC_SPACE,
    FO76_EDITOR_LOCATION_HAS_KEYWORD,
    FO76_GET_IS_PLAYER,
    FO76_GET_IS_CURRENT_LOCATION_EXACT,
    FO76_GET_QUEST_RUNNING_UNIQUE,
    FO76_IS_QUEST_ACTIVE,
    FO76_GET_STAGE_DONE_PLAYER_INSTANCE,
];
pub const FO4_COBJ_EXTERIOR_CELL_REJECTED: u16 = 310;
pub const FO4_QUEST_PARAMETER_1_FUNCTION_IDS: &[u16] = &[56, 58, 59, 543, 629, 664];
pub const FO4_GET_STAGE: u16 = 58;
pub const QUEST_CONTEXT_RECORD_SIGS: &[[u8; 4]] = &[*b"QUST", *b"SCEN", *b"PACK", *b"INFO", *b"DIAL"];
pub const FO4_QUEST_ALIAS_PARAMETER_1_FUNCTION_IDS: &[u16] = &[566];
pub const FO76_NUKE_ZONE: u16 = 849;
/// The region of the Cranberry Bog, and its location, which FO4 can ask for.
const CRANBERRY_BOG: (u32, u32) = (0x001C_943F, 0x0000_12A2);
pub const COMPARISON_GLOBAL_FLAG: u8 = 0x04;
pub const FO76_CONDITION_FORM: u16 = 875;
pub const OR_FLAG: u8 = 0x01;
const ROW_LEN: usize = 32;
const FO4_MAX_RUN_ON: u32 = 7;
const SUBJECT_RELATIVE_RUN_ONS: [u32; 5] = [1, 3, 4, 8, 10];
const FO76_STORY_MANAGER_PLAYER_EVENT_MEMBERS: [u32; 2] = [0x0000_3150, 0x0000_3352];

pub fn is_location_chance_gate(b: &[u8]) -> bool {
    b.len() >= ROW_LEN
        && function(b) == Some(FO76_GET_ACTOR_VALUE_FOR_CURRENT_LOCATION)
        && b[0] & 0xE0 == 0x40
        && b[0] & COMPARISON_GLOBAL_FLAG == 0
        && b[4..8] == 0f32.to_le_bytes()
        && parameter_2(b).is_some_and(|p| p != 0)
}

pub fn is_fo4_incompatible_function(id: u16) -> bool {
    !conv_core::fo4::condition_function_exists(id)
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()))
}

fn set_u32_at(b: &mut [u8], at: usize, v: u32) {
    if let Some(x) = b.get_mut(at..at + 4) {
        x.copy_from_slice(&v.to_le_bytes());
    }
}

pub fn function(b: &[u8]) -> Option<u16> {
    b.get(8..10).map(|x| u16::from_le_bytes([x[0], x[1]]))
}

pub fn set_function(b: &mut [u8], id: u16) {
    if let Some(x) = b.get_mut(8..10) {
        x.copy_from_slice(&id.to_le_bytes());
    }
}

pub fn parameter_1(b: &[u8]) -> Option<u32> {
    u32_at(b, 12)
}

pub fn set_parameter_1(b: &mut [u8], v: u32) {
    set_u32_at(b, 12, v);
}

pub fn parameter_2(b: &[u8]) -> Option<u32> {
    u32_at(b, 16)
}

pub fn set_parameter_2(b: &mut [u8], v: u32) {
    set_u32_at(b, 16, v);
}

pub fn run_on(b: &[u8]) -> Option<u32> {
    u32_at(b, 20)
}

pub fn set_run_on(b: &mut [u8], v: u32) {
    set_u32_at(b, 20, v);
}

pub fn reference(b: &[u8]) -> Option<u32> {
    u32_at(b, 24)
}

pub fn set_reference(b: &mut [u8], v: u32) {
    set_u32_at(b, 24, v);
}

pub fn parameter_3(b: &[u8]) -> Option<u32> {
    u32_at(b, 28)
}

pub fn set_parameter_3(b: &mut [u8], v: u32) {
    set_u32_at(b, 28, v);
}

pub fn operator(b: &[u8]) -> Option<u8> {
    b.first().map(|x| (x >> 5) & 0x07)
}

pub fn comparison_value(b: &[u8]) -> Option<f32> {
    if b.len() < 8 || b[0] & COMPARISON_GLOBAL_FLAG != 0 {
        return None;
    }
    Some(f32::from_le_bytes(b[4..8].try_into().unwrap()))
}

pub fn numeric_condition_matches(value: f32, op: u8, comparison: f32) -> bool {
    match op {
        0 => value == comparison,
        1 => value != comparison,
        2 => value > comparison,
        3 => value >= comparison,
        4 => value < comparison,
        5 => value <= comparison,
        _ => false,
    }
}

/// Rewrites a row into FO4 `GetIsID(Player) == 1` (false for every actor but the player), keeping only its Or
/// flag; `false` when the row is too short.
pub fn close_condition_gate(b: &mut [u8]) -> bool {
    if b.len() < 24 {
        return false;
    }
    b[0] &= OR_FLAG;
    b[1..4].fill(0);
    b[4..8].copy_from_slice(&1.0f32.to_le_bytes());
    set_function(b, FO4_GET_IS_ID);
    b[10..12].fill(0);
    set_parameter_1(b, FO4_PLAYER_ACTOR_FORM_ID);
    set_parameter_2(b, 0);
    set_run_on(b, RUN_ON_SUBJECT);
    set_reference(b, 0);
    set_parameter_3(b, 0);
    true
}

fn is_source_shaped_context_get_stage(b: &[u8]) -> bool {
    b.len() == 32
        && function(b) == Some(FO4_GET_STAGE)
        && parameter_1(b) == Some(0)
        && parameter_2(b) == Some(0)
        // FO76 dialogue also runs the context GetStage on the Target (the player's instance); FO4's GetStage is quest-wide.
        && matches!(run_on(b), Some(RUN_ON_SUBJECT | RUN_ON_TARGET))
        && reference(b) == Some(0)
        && parameter_3(b) == Some(u32::MAX)
        && operator(b).is_some_and(|op| op <= 5)
        && comparison_value(b).is_some_and(|c| c.is_finite() && c >= 0.0 && c <= u16::MAX as f32 && c.fract() == 0.0)
}

pub fn story_manager_start_keyword(b: &[u8]) -> Option<u32> {
    (b.len() >= 32
        && b[0] == 0
        && function(b) == Some(FO76_GET_EVENT_DATA)
        && parameter_1(b) == Some(FO76_EVENT_DATA_KEYWORD_1_SELECTOR)
        && parameter_2(b).is_some_and(|k| k != 0)
        && run_on(b) == Some(RUN_ON_SUBJECT)
        && reference(b) == Some(0)
        && parameter_3(b) == Some(u32::MAX)
        && comparison_value(b) == Some(1.0))
    .then(|| parameter_2(b).unwrap())
}

pub fn story_manager_active_keyword(b: &[u8]) -> Option<u32> {
    (b.len() >= 32
        && b[0] == 0
        && function(b) == Some(FO76_HAS_KEYWORD)
        && parameter_1(b).is_some_and(|k| k != 0)
        && parameter_2(b) == Some(0)
        && run_on(b) == Some(RUN_ON_EVENT_DATA)
        && reference(b) == Some(0)
        && parameter_3(b) == Some(FO76_EVENT_DATA_REFERENCE_3_SELECTOR)
        && comparison_value(b) == Some(0.0))
    .then(|| parameter_1(b).unwrap())
}

pub fn story_manager_completion_quest(b: &[u8]) -> Option<u32> {
    (b.len() >= 32
        && matches!(b[0], 0x00 | 0xA0)
        && function(b) == Some(FO76_GET_NUM_TIMES_COMPLETED_QUEST)
        && parameter_1(b).is_some_and(|q| q != 0)
        && parameter_2(b) == Some(0)
        && run_on(b) == Some(RUN_ON_EVENT_DATA)
        && reference(b) == Some(0)
        && parameter_3(b) == Some(FO76_EVENT_DATA_REFERENCE_3_SELECTOR)
        && matches!(operator(b), Some(0 | 5))
        && comparison_value(b) == Some(0.0))
    .then(|| parameter_1(b).unwrap())
}

pub fn quest_completed_comparison_for_count_predicate(op: u8, comparison: f32) -> Option<(f32, bool)> {
    if op > 5 || !comparison.is_finite() {
        return None;
    }
    let holds_at_zero = numeric_condition_matches(0.0, op, comparison);
    let positive = FO76_COMPLETION_COUNT_PROBES.iter().filter(|&&n| numeric_condition_matches(n, op, comparison)).count();
    match (holds_at_zero, positive) {
        (true, 0) => Some((0.0, true)),
        (false, 0) => None,
        (false, matched) => Some((1.0, matched == FO76_COMPLETION_COUNT_PROBES.len())),
        (true, _) => None,
    }
}

fn normalize_story_manager_quest_condition(b: &mut [u8]) {
    set_parameter_2(b, 0);
    set_run_on(b, RUN_ON_SUBJECT);
    set_reference(b, 0);
    set_parameter_3(b, u32::MAX);
}

pub fn lower_quest_completion_count_condition(b: &mut [u8]) -> Option<bool> {
    if story_manager_completion_quest(b).is_some() && operator(b) == Some(5) {
        return None;
    }
    if b.len() < 32 || function(b) != Some(FO76_GET_NUM_TIMES_COMPLETED_QUEST) || parameter_1(b).is_none_or(|q| q == 0) {
        return None;
    }
    let op = operator(b)?;
    let comparison = comparison_value(b)?;
    let (target, exact) = quest_completed_comparison_for_count_predicate(op, comparison)?;
    set_function(b, FO4_GET_QUEST_COMPLETED);
    b[0] &= 0x1F;
    b[4..8].copy_from_slice(&target.to_le_bytes());
    normalize_story_manager_quest_condition(b);
    Some(exact)
}

fn condition_rows(entries: &mut [Entry]) -> impl Iterator<Item = &mut Vec<u8>> {
    entries.iter_mut().filter(|e| e.is(b"CTDA") || e.is(b"CTDT")).filter_map(Entry::raw_mut)
}

fn normalize_wayward_player_gender_conditions(sig: &[u8; 4], local: u32, entries: &mut [Entry]) {
    if sig != b"INFO" || !WAYWARD_PLAYER_GENDER_INFO_FORM_IDS.contains(&local) {
        return;
    }
    for b in entries.iter_mut().filter(|e| e.is(b"CTDA")).filter_map(Entry::raw_mut) {
        let exact = b.len() == 32
            && b[..4] == [0, 0, 0, 0]
            && comparison_value(b) == Some(1.0)
            && function(b) == Some(FO4_GET_IS_SEX)
            && b[10..12] == [0, 0]
            && matches!(parameter_1(b), Some(0 | 1))
            && parameter_2(b) == Some(0)
            && run_on(b) == Some(RUN_ON_TARGET)
            && reference(b) == Some(0)
            && parameter_3(b) == Some(u32::MAX);
        if exact {
            set_run_on(b, RUN_ON_REFERENCE);
            set_reference(b, FO4_PLAYER_REF_FORM_ID);
        }
    }
}

/// Nothing in FO4 turns the season global on, and it has to stay 0: roaming hordes, Grahm's packages and
/// year-round dialogue ask for 0. So only the rows that hold the hunt back are opened, as `>= 0`.
fn open_primal_cuts_season(sig: &[u8; 4], local: u32, entries: &mut [Entry]) {
    if !PRIMAL_CUTS_START_RECORDS.contains(&(sig, local & 0x00FF_FFFF)) {
        return;
    }
    for b in condition_rows(entries) {
        if function(b) == Some(GET_GLOBAL_VALUE)
            && parameter_1(b).is_some_and(|p| p & 0x00FF_FFFF == PRIMAL_CUTS_SEASON_GLOBAL)
            && operator(b) == Some(0)
            && comparison_value(b) == Some(1.0)
        {
            b[0] |= 3 << 5;
            b[4..8].fill(0);
        }
    }
}

fn get_is_player(entries: &mut [Entry]) {
    for b in condition_rows(entries) {
        if function(b) == Some(FO76_GET_IS_PLAYER) {
            set_function(b, FO4_GET_IS_ID);
            set_parameter_1(b, FO4_PLAYER_ACTOR_FORM_ID);
        }
    }
}

fn editor_location_has_keyword(entries: &mut [Entry]) {
    for b in condition_rows(entries) {
        if function(b) == Some(FO76_EDITOR_LOCATION_HAS_KEYWORD) {
            set_function(b, FO4_LOCATION_HAS_KEYWORD);
        }
    }
}

fn quest_completion_conditions(entries: &mut [Entry]) {
    for b in condition_rows(entries) {
        if function(b) == Some(FO76_GET_NUM_TIMES_COMPLETED_QUEST) {
            lower_quest_completion_count_condition(b);
        }
    }
}

fn nested_form_id(e: &Entry) -> Option<u32> {
    match e.v() {
        V::Fk(k) => Some(k.local & 0x00FF_FFFF),
        V::Uint(v) => u32::try_from(v).ok().map(|v| v & 0x00FF_FFFF),
        V::Int(v) => u32::try_from(v).ok().map(|v| v & 0x00FF_FFFF),
        V::Bytes(b) if b.len() >= 4 => Some(u32::from_le_bytes(b[..4].try_into().unwrap()) & 0x00FF_FFFF),
        _ => None,
    }
}

fn story_manager_level_event_data(sig: &[u8; 4], entries: &mut [Entry]) {
    if sig != b"SMQN" {
        return;
    }
    let mut parents = entries.iter().filter(|e| e.is(b"PNAM"));
    let exact = parents.next().is_some_and(|e| nested_form_id(e) == Some(FO4_INCREASE_LEVEL_STORY_MANAGER_ROOT)) && parents.next().is_none();
    if !exact {
        return;
    }
    for b in condition_rows(entries) {
        if b.len() != 32
            || function(b) != Some(FO76_GET_EVENT_DATA)
            || parameter_1(b) != Some(FO76_EVENT_DATA_LEVEL_SELECTOR)
            || parameter_2(b) != Some(0)
            || run_on(b) != Some(RUN_ON_SUBJECT)
            || reference(b) != Some(0)
            || parameter_3(b) != Some(u32::MAX)
        {
            continue;
        }
        set_function(b, GET_LEVEL);
        b[10..12].fill(0);
        set_parameter_1(b, 0);
        normalize_story_manager_quest_condition(b);
        if operator(b) == Some(0) {
            b[0] |= 3 << 5;
        }
    }
}

fn player_event_data_run_on(entries: &mut [Entry], run: u32, reference_id: u32) {
    for b in condition_rows(entries) {
        if run_on(b) != Some(RUN_ON_EVENT_DATA) || !parameter_3(b).is_some_and(|m| FO76_STORY_MANAGER_PLAYER_EVENT_MEMBERS.contains(&m)) {
            continue;
        }
        set_run_on(b, run);
        set_reference(b, reference_id);
        set_parameter_3(b, u32::MAX);
    }
}

pub fn normalize_raw_condition_functions(sig: &[u8; 4], local: u32, entries: &mut [Entry]) {
    normalize_wayward_player_gender_conditions(sig, local, entries);
    open_primal_cuts_season(sig, local, entries);
    get_is_player(entries);
    editor_location_has_keyword(entries);
    quest_completion_conditions(entries);
    story_manager_level_event_data(sig, entries);
    if matches!(sig, b"SMQN" | b"SMBN" | b"SMEN") {
        player_event_data_run_on(entries, RUN_ON_SUBJECT, 0);
    }
    if sig == b"QUST" {
        player_event_data_run_on(entries, RUN_ON_REFERENCE, FO4_PLAYER_REF_FORM_ID);
    }
    let music_track = sig == b"MUST";
    let quest = sig == b"QUST";
    for b in condition_rows(entries) {
        let Some(id) = function(b) else { continue };
        if id == 10017 && b.len() >= 32 {
            set_function(b, 560);
            set_parameter_1(b, 0x0079_CCE5);
            b[10..12].fill(0);
            b[16..20].fill(0);
        } else if id == 10016 && b.len() >= 32 {
            set_function(b, 682);
            b[10..12].fill(0);
        } else if id == GET_VALUE && parameter_1(b) == Some(FO76_PLAYER_LEVEL) {
            set_function(b, GET_LEVEL);
            b[10..12].fill(0);
            set_parameter_1(b, 0);
        } else if quest && FO76_WORKSHOP_OWNER_FUNCTIONS.contains(&id) {
            set_function(b, GET_VALUE);
            set_parameter_1(b, FO4_WORKSHOP_PLAYER_OWNERSHIP);
            b[0] &= !USE_ALIASES_FLAG;
        } else if id == FO76_GET_CURRENCY_COUNT && parameter_1(b) == Some(CAPS_FORM_ID) {
            set_function(b, FO4_GET_ITEM_COUNT);
        } else if matches!(id, FO76_GET_STAGE_DONE_PLAYER_INSTANCE | FO76_GET_STAGE_DONE_UNIQUE) {
            set_function(b, FO4_GET_STAGE_DONE);
        } else if id == FO76_GET_VM_QUEST_VARIABLE_UNIQUE {
            set_function(b, FO4_GET_VM_QUEST_VARIABLE);
        } else if id == FO76_GET_STAGE_UNIQUE {
            set_function(b, FO4_GET_STAGE);
        } else if id == FO76_IS_IN_INTERIOR_ACOUSTIC_SPACE {
            set_function(b, FO4_IS_IN_INTERIOR);
        } else if music_track && id == FO76_GET_STRONGEST_ENEMY_HAS_KEYWORD {
            set_function(b, FO4_GET_COMBAT_TARGET_HAS_KEYWORD);
        } else if id == FO76_GET_IS_CURRENT_LOCATION_EXACT {
            set_function(b, FO4_GET_IN_CURRENT_LOCATION);
        } else if id == FO76_NUKE_ZONE && parameter_1(b) == Some(CRANBERRY_BOG.0) {
            set_function(b, FO4_GET_IN_CURRENT_LOCATION);
            set_parameter_1(b, CRANBERRY_BOG.1);
        } else if matches!(id, FO76_GET_QUEST_RUNNING_UNIQUE | FO76_IS_QUEST_ACTIVE) {
            set_function(b, FO4_GET_QUEST_RUNNING);
        }
    }
}

pub fn sync_condition_count(entries: &mut [Entry]) {
    for i in 0..entries.len() {
        if !entries[i].is(b"CITC") {
            continue;
        }
        let mut count = 0u32;
        for e in &entries[i + 1..] {
            match &e.sig {
                b"CTDA" | b"CTDT" => count += 1,
                b"CIS1" | b"CIS2" => {}
                _ => break,
            }
        }
        entries[i].write_u32(count);
    }
}

pub fn normalize_fo76_get_is_player_conditions(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.subs.iter().any(|s| matches!(&s.sig, b"CTDA" | b"CTDT")) {
        edit(c, |e| get_is_player(e));
    }
    Outcome::KEEP
}

pub fn normalize_fo76_editor_location_has_keyword_conditions(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.subs.iter().any(|s| matches!(&s.sig, b"CTDA" | b"CTDT")) {
        edit(c, |e| editor_location_has_keyword(e));
    }
    Outcome::KEEP
}

/// FO76 quest-target (`QSTA`) conditions run on the Target mean the player looking at the objective; FO4
/// gives quest targets no Target, so those rows fail and the marker never shows (Fallout4.esm never runs a
/// QSTA row on the Target: it names `PlayerRef` as the Reference instead).
pub fn normalize_player_objective_conditions(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"QUST" || !from_fo76(world, c) {
        return Outcome::KEEP;
    }
    edit(c, |entries| player_objective_conditions(entries));
    Outcome::KEEP
}

fn player_objective_conditions(entries: &mut [Entry]) {
    let mut in_target = false;
    for e in entries.iter_mut() {
        match &e.sig {
            b"QSTA" => in_target = true,
            b"CTDA" if in_target => {
                if let Some(b) = e.raw_mut()
                    && b.len() == ROW_LEN
                    && run_on(b) == Some(RUN_ON_TARGET)
                {
                    set_run_on(b, RUN_ON_REFERENCE);
                    set_reference(b, FO4_PLAYER_REF_FORM_ID);
                }
            }
            b"CIS1" | b"CIS2" => {}
            _ => in_target = false,
        }
    }
}

/// Post hook: the raw function rewrites, then every row FO4 cannot evaluate goes (PACK closes it to
/// `GetIsID(Player)` instead), with its CIS1/CIS2 strings; CITC counts follow.
pub fn drop_fo4_incompatible_conditions(_: &World, c: &mut Cand) -> Outcome {
    let sig = c.rec.sig;
    if !c.rec.subs.iter().any(|s| matches!(&s.sig, b"CTDA" | b"CTDT" | b"CITC")) {
        return Outcome::KEEP;
    }
    let local = c.rec.key.local;
    edit(c, |entries| {
        normalize_raw_condition_functions(&sig, local, entries);
        let close_gates = sig == *b"PACK";
        let mut dropping_strings = false;
        let mut kept = Vec::with_capacity(entries.len());
        for mut e in entries.drain(..) {
            match &e.sig {
                b"CTDA" | b"CTDT" => {
                    let drop = e.raw().and_then(|b| Some((function(b)?, b))).is_some_and(|(id, b)| condition_is_incompatible(&sig, id, b));
                    if drop && close_gates && e.raw_mut().is_some_and(|b| close_condition_gate(b)) {
                        dropping_strings = true;
                        kept.push(e);
                        continue;
                    }
                    dropping_strings = drop;
                    if !drop {
                        kept.push(e);
                    }
                }
                b"CIS1" | b"CIS2" => {
                    if !dropping_strings {
                        kept.push(e);
                    }
                }
                _ => {
                    dropping_strings = false;
                    kept.push(e);
                }
            }
        }
        *entries = kept;
        if entries.iter().any(|e| e.is(b"CITC")) {
            sync_condition_count(entries);
        }
    });
    Outcome::KEEP
}

fn condition_is_incompatible(sig: &[u8; 4], id: u16, b: &[u8]) -> bool {
    if sig == b"QUST" && is_location_chance_gate(b) {
        return false;
    }
    if is_fo4_incompatible_function(id) {
        return true;
    }
    let p1 = parameter_1(b).unwrap_or(0);
    if p1 == 0 && FO4_QUEST_PARAMETER_1_FUNCTION_IDS.contains(&id) {
        let deferred = QUEST_CONTEXT_RECORD_SIGS.contains(sig) && id == FO4_GET_STAGE && is_source_shaped_context_get_stage(b);
        if !deferred {
            return true;
        }
    }
    if FO4_QUEST_ALIAS_PARAMETER_1_FUNCTION_IDS.contains(&id) && !QUEST_CONTEXT_RECORD_SIGS.contains(sig) {
        return true;
    }
    if run_on(b).unwrap_or(0) == RUN_ON_QUEST_ALIAS && !QUEST_CONTEXT_RECORD_SIGS.contains(sig) {
        return true;
    }
    sig == b"COBJ" && id == FO4_COBJ_EXTERIOR_CELL_REJECTED && p1 != 0
}

// In FO4 an OR bit joins the next row. The first unflagged row closes the group.

struct ConditionForm {
    rows: Vec<Vec<u8>>,
    has_parameter_strings: bool,
}

pub struct ConditionForms {
    own_master_index: u8,
    forms: FxHashMap<u32, ConditionForm>,
    function: u16,
    unusable: fn(&[u8]) -> Option<String>,
    /// Starfield (true): a form row run on another target runs the form's Subject rows there, and a refused
    /// form row stays as it is while the block's other form rows inline.
    per_row: bool,
}

impl ConditionForms {
    pub fn from_source(world: &World) -> Self {
        Self { per_row: false, ..Self::for_function(world, FO76_CONDITION_FORM, unusable_inlined_row) }
    }

    pub fn for_function(world: &World, function: u16, unusable: fn(&[u8]) -> Option<String>) -> Self {
        let source = &world.source;
        let mut forms = FxHashMap::default();
        for &id in source.form_ids(b"CNDF") {
            let Some(rec) = source.read(id) else { continue };
            let mut rows = Vec::new();
            let mut has_parameter_strings = false;
            for s in &rec.subs {
                match &s.sig {
                    b"CTDA" | b"CTDT" => rows.push(s.data.clone()),
                    b"CIS1" | b"CIS2" => has_parameter_strings = true,
                    _ => {}
                }
            }
            forms.insert(id & 0x00FF_FFFF, ConditionForm { rows, has_parameter_strings });
        }
        ConditionForms { own_master_index: u8::try_from(source.masters.len()).unwrap_or(0), forms, function, unusable, per_row: true }
    }

    fn get(&self, raw: u32) -> Option<&ConditionForm> {
        ((raw >> 24) as u8 == self.own_master_index).then(|| self.forms.get(&(raw & 0x00FF_FFFF))).flatten()
    }

    pub fn len(&self) -> usize {
        self.forms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.forms.is_empty()
    }
}

fn ored(row: &[u8]) -> bool {
    row.first().is_some_and(|f| f & OR_FLAG != 0)
}

fn with_or(row: &[u8], or: bool) -> Vec<u8> {
    let mut out = row.to_vec();
    if let Some(f) = out.first_mut() {
        if or {
            *f |= OR_FLAG;
        } else {
            *f &= !OR_FLAG;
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
    match (operator(row)?, comparison_value(row)?) {
        (0, v) if v == 1.0 => Some(true),
        (0, v) if v == 0.0 => Some(false),
        (1, v) if v == 0.0 => Some(true),
        (1, v) if v == 1.0 => Some(false),
        _ => None,
    }
}

struct Expanded {
    origin: Option<usize>,
    bytes: Vec<u8>,
}

fn unusable_inlined_row(row: &[u8]) -> Option<String> {
    let id = function(row)?;
    let remapped = FO76_REMAPPED_CONDITION_FUNCTION_IDS.contains(&id) || id == FO76_GET_NUM_TIMES_COMPLETED_QUEST;
    if !remapped && is_fo4_incompatible_function(id) {
        return Some(format!("inlined condition function {id} has no FO4 slot"));
    }
    let run = run_on(row)?;
    (run > FO4_MAX_RUN_ON).then(|| format!("inlined condition run_on={run} has no FO4 slot"))
}

fn compose(expanded: &[Vec<u8>], slot_ored: bool, positive: bool, previous: Option<&[u8]>, next: Option<&[u8]>) -> Result<Vec<Vec<u8>>, ConversionError> {
    if expanded.is_empty() {
        return Err(ConversionError::InvalidData("condition form has no conditions".into()));
    }
    if expanded.len() == 1 {
        let row = if positive { expanded[0].clone() } else { negated(&expanded[0]).ok_or(ConversionError::InvalidData("condition operator has no complement".into()))? };
        return Ok(vec![with_or(&row, slot_ored)]);
    }
    if positive {
        if slot_ored {
            return Err(ConversionError::InvalidData("multi-condition form in an OR slot would need an AND inside an OR group".into()));
        }
        if ored(&expanded[0]) && previous.is_some_and(ored) {
            return Err(ConversionError::InvalidData("spliced OR group would merge with the preceding host group".into()));
        }
        if ored(expanded.last().unwrap()) && next.is_some_and(ored) {
            return Err(ConversionError::InvalidData("spliced OR group would merge with the following host group".into()));
        }
        return Ok(expanded.to_vec());
    }
    if expanded.iter().any(|r| ored(r)) {
        return Err(ConversionError::InvalidData("negating a form that contains an OR group would need an OR of ANDs".into()));
    }
    if !slot_ored {
        if previous.is_some_and(ored) {
            return Err(ConversionError::InvalidData("negated OR group would merge with the preceding host group".into()));
        }
        if next.is_some_and(ored) {
            return Err(ConversionError::InvalidData("negated OR group would merge with the following host group".into()));
        }
    }
    expanded.iter().map(|r| negated(r).map(|n| with_or(&n, true)).ok_or_else(|| ConversionError::InvalidData("condition operator has no complement".to_string()))).collect()
}

fn expand(rows: &[Vec<u8>], catalog: &ConditionForms, path: &mut Vec<u32>, top: bool) -> Result<Vec<Expanded>, ConversionError> {
    let mut out = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        if row.len() != ROW_LEN || function(row) != Some(catalog.function) {
            out.push(Expanded { origin: top.then_some(index), bytes: row.clone() });
            continue;
        }
        match inline_row(rows, index, catalog, path) {
            Ok(inlined) => out.extend(inlined.into_iter().map(|bytes| Expanded { origin: None, bytes })),
            Err(_) if top && catalog.per_row => out.push(Expanded { origin: Some(index), bytes: row.clone() }),
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

fn inline_row(rows: &[Vec<u8>], index: usize, catalog: &ConditionForms, path: &mut Vec<u32>) -> Result<Vec<Vec<u8>>, ConversionError> {
    let row = &rows[index];
    let run = run_on(row).unwrap_or(u32::MAX);
    if !catalog.per_row {
        if run != RUN_ON_SUBJECT {
            return Err(ConversionError::InvalidData(format!("condition-form row run_on={run} is not Subject")));
        }
        if reference(row) != Some(0) {
            return Err(ConversionError::InvalidData("condition-form row targets an explicit reference".into()));
        }
    }
    let positive = polarity(row).ok_or(ConversionError::InvalidData("condition-form row is not a plain boolean test".into()))?;
    let target = parameter_1(row).unwrap_or(0);
    let form = catalog.get(target).ok_or_else(|| ConversionError::InvalidData(format!("condition form {target:08X} is not in the source plugin")))?;
    if form.has_parameter_strings {
        return Err(ConversionError::InvalidData(format!("condition form {target:08X} carries CIS1/CIS2 parameter strings")));
    }
    if path.contains(&target) {
        return Err(ConversionError::InvalidData(format!("cycle through condition form {target:08X}")));
    }
    path.push(target);
    let inner = expand(&form.rows, catalog, path, false);
    path.pop();
    let mut inner: Vec<Vec<u8>> = inner?.into_iter().map(|r| r.bytes).collect();
    if run != RUN_ON_SUBJECT {
        for r in &mut inner {
            match run_on(r) {
                Some(RUN_ON_SUBJECT) => {
                    set_run_on(r, run);
                    set_reference(r, reference(row).unwrap_or(0));
                    set_parameter_3(r, parameter_3(row).unwrap_or(u32::MAX));
                }
                Some(relative) if SUBJECT_RELATIVE_RUN_ONS.contains(&relative) => {
                    return Err(ConversionError::InvalidData(format!("condition-form row run_on={run} holds a row run on {relative}, relative to the subject")));
                }
                _ => {}
            }
        }
    }
    if let Some(reason) = inner.iter().find_map(|r| (catalog.unusable)(r)) {
        return Err(reason.into());
    }
    let previous = (index > 0).then(|| rows[index - 1].as_slice());
    let next = rows.get(index + 1).map(Vec::as_slice);
    let mut inlined = compose(&inner, ored(row), positive, previous, next)?;
    // A trailing OR ends at the CNDF boundary. In the middle of a host list
    // it would consume the next required check (e.g. 572C0A's location filter).
    if catalog.function == FO76_CONDITION_FORM && positive && !ored(row) && !previous.is_some_and(ored) && next.is_some() {
        if let Some(flags) = inlined.last_mut().and_then(|r| r.first_mut()) {
            *flags &= !OR_FLAG;
        }
    }
    Ok(inlined)
}

/// Pre hook: every condition-form row (FO76 875) is replaced by its CNDF's own rows where that is exact; a
/// refused row (or block, for FO76) is left as it is (the incompatible drop removes the form row).
pub fn inline_condition_forms(_: &World, catalog: &ConditionForms, c: &mut Cand) -> Outcome {
    let has_form = c.rec.subs.iter().zip(&c.kinds).any(|(s, k)| matches!(&s.sig, b"CTDA" | b"CTDT") && k.is_bytes() && function(&s.data) == Some(catalog.function));
    if !has_form || catalog.is_empty() {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        let mut out: Vec<Entry> = Vec::with_capacity(fields.len());
        let mut changed = false;
        let mut index = 0;
        while index < fields.len() {
            if !(fields[index].is(b"CTDA") || fields[index].is(b"CTDT")) {
                out.push(fields[index].clone());
                index += 1;
                continue;
            }
            let start = index;
            let mut end = index;
            while end < fields.len() && matches!(&fields[end].sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2") {
                end += 1;
            }
            index = end;
            let block = &fields[start..end];
            let mut rows: Vec<Vec<u8>> = Vec::new();
            let mut attachments: Vec<Vec<Entry>> = Vec::new();
            let mut row_sigs = Vec::new();
            let mut readable = true;
            for e in block {
                if e.is(b"CTDA") || e.is(b"CTDT") {
                    match e.raw() {
                        Some(b) if b.len() == ROW_LEN => {
                            rows.push(b.to_vec());
                            row_sigs.push(e.sig);
                            attachments.push(Vec::new());
                        }
                        _ => {
                            readable = false;
                            break;
                        }
                    }
                } else if let Some(slot) = attachments.last_mut() {
                    slot.push(e.clone());
                } else {
                    readable = false;
                    break;
                }
            }
            let expansion = (readable && rows.iter().any(|r| function(r) == Some(catalog.function))).then(|| expand(&rows, catalog, &mut Vec::new(), true));
            match expansion {
                Some(Ok(expanded)) => {
                    changed = true;
                    for row in expanded {
                        let sig = row.origin.map_or(row_sigs[0], |o| row_sigs[o]);
                        out.push(Entry::bytes(&sig, &row.bytes));
                        if let Some(o) = row.origin {
                            out.extend(attachments[o].iter().cloned());
                        }
                    }
                }
                _ => out.extend(block.iter().cloned()),
            }
        }
        *fields = out;
        if changed && fields.iter().any(|e| e.is(b"CITC")) {
            sync_condition_count(fields);
        }
    });
    Outcome::KEEP
}

/// Weathers by the keyword they carry. Fallout 4's weathers carry none, so a condition has to name the weathers.
pub struct WeatherKeywords(FxHashMap<u32, Vec<u32>>);

impl WeatherKeywords {
    pub fn from_source(world: &World) -> Self {
        let mut weathers: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for &id in world.source.form_ids(b"WTHR") {
            let Some(rec) = world.source.read(id) else { continue };
            for keyword in rec.subs.iter().filter(|s| s.sig == *b"KWDA").flat_map(|s| s.data.chunks_exact(4)) {
                weathers.entry(u32::from_le_bytes(keyword.try_into().unwrap())).or_default().push(id);
            }
        }
        Self(weathers)
    }

    fn rows(&self, row: &[u8], previous_ored: bool) -> Option<Vec<Vec<u8>>> {
        let weathers = self.0.get(&parameter_1(row)?)?;
        let asked = polarity(row)?;
        // "None of them" is a run of ANDs, which has no place inside an OR group.
        if !asked && weathers.len() > 1 && (ored(row) || previous_ored) {
            return None;
        }
        let last = weathers.len() - 1;
        Some(
            weathers
                .iter()
                .enumerate()
                .map(|(i, &weather)| {
                    let mut b = with_or(row, if i == last { ored(row) } else { asked });
                    set_function(&mut b, GET_IS_CURRENT_WEATHER);
                    set_parameter_1(&mut b, weather);
                    b
                })
                .collect(),
        )
    }
}

/// Pre hook: a condition on the weather's keyword (FO76 737) becomes one row for each weather that carries it.
pub fn name_weathers_with_keyword(weathers: &WeatherKeywords, c: &mut Cand) -> Outcome {
    let asks = c.rec.subs.iter().zip(&c.kinds).any(|(s, k)| s.sig == *b"CTDA" && k.is_bytes() && function(&s.data) == Some(FO76_WEATHER_HAS_KEYWORD));
    if !asks {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        let mut out: Vec<Entry> = Vec::with_capacity(fields.len());
        let mut previous_ored = false;
        for e in fields.drain(..) {
            let row = e.raw().filter(|b| e.is(b"CTDA") && b.len() == ROW_LEN);
            let rows = row.filter(|b| function(b) == Some(FO76_WEATHER_HAS_KEYWORD)).and_then(|b| weathers.rows(b, previous_ored));
            previous_ored = row.is_some_and(ored);
            match rows {
                Some(rows) => out.extend(rows.iter().map(|b| Entry::bytes(b"CTDA", b))),
                None => out.push(e),
            }
        }
        *fields = out;
        if fields.iter().any(|e| e.is(b"CITC")) {
            sync_condition_count(fields);
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(function_id: u16, op: u8, comparison: f32, or: bool) -> Vec<u8> {
        let mut b = vec![0u8; 32];
        b[0] = (op << 5) | u8::from(or);
        b[4..8].copy_from_slice(&comparison.to_le_bytes());
        set_function(&mut b, function_id);
        set_parameter_3(&mut b, u32::MAX);
        b
    }

    #[test]
    fn weather_keyword_rows_name_every_weather_with_the_keyword() {
        let keywords = WeatherKeywords(FxHashMap::from_iter([(7, vec![0x10, 0x11])]));
        let ask = |value, or| {
            let mut b = row(FO76_WEATHER_HAS_KEYWORD, 0, value, or);
            set_parameter_1(&mut b, 7);
            b
        };
        let named = |value, or, previous| Some(keywords.rows(&ask(value, or), previous)?.iter().map(|b| (function(b).unwrap(), parameter_1(b).unwrap(), ored(b))).collect::<Vec<_>>());
        assert_eq!(named(1.0, false, false).unwrap(), [(GET_IS_CURRENT_WEATHER, 0x10, true), (GET_IS_CURRENT_WEATHER, 0x11, false)]);
        assert_eq!(named(1.0, true, true).unwrap(), [(GET_IS_CURRENT_WEATHER, 0x10, true), (GET_IS_CURRENT_WEATHER, 0x11, true)]);
        assert_eq!(named(0.0, false, false).unwrap(), [(GET_IS_CURRENT_WEATHER, 0x10, false), (GET_IS_CURRENT_WEATHER, 0x11, false)]);
        assert!(named(0.0, true, false).is_none() && named(0.0, false, true).is_none());
    }

    #[test]
    fn completion_counts_lower_onto_quest_completed() {
        assert_eq!(quest_completed_comparison_for_count_predicate(0, 0.0), Some((0.0, true)));
        assert_eq!(quest_completed_comparison_for_count_predicate(3, 1.0), Some((1.0, true)));
        assert_eq!(quest_completed_comparison_for_count_predicate(0, 1.0), Some((1.0, false)));
        assert_eq!(quest_completed_comparison_for_count_predicate(5, 1.0), None);
        let mut b = row(FO76_GET_NUM_TIMES_COMPLETED_QUEST, 3, 1.0, true);
        set_parameter_1(&mut b, 0x1234);
        assert_eq!(lower_quest_completion_count_condition(&mut b), Some(true));
        assert_eq!((function(&b), b[0], comparison_value(&b)), (Some(FO4_GET_QUEST_COMPLETED), 1, Some(1.0)));
    }

    #[test]
    fn condition_forms_preserve_fo76_radiant_location_and_boundary() {
        let condition = |function, id, value, or| {
            let mut b = row(function, 0, value, or);
            set_parameter_1(&mut b, id);
            b
        };
        let form = |rows| ConditionForm { rows, has_parameter_strings: false };
        for (filter, first, second) in [(0x563FB2, 0x3848CF, 0x4E855F), (0x572C1C, 0x55C69A, 0x04F21B)] {
            let a = condition(562, first, 1.0, true);
            let b = condition(562, second, 1.0, true);
            let excluded = condition(562, 0x01564F, 0.0, false);
            let reserved = condition(562, 0x553B1E, 1.0, false);
            let call = |id| condition(FO76_CONDITION_FORM, id, 1.0, false);
            let mut forms = FxHashMap::default();
            forms.insert(filter, form(vec![a.clone(), b.clone()]));
            forms.insert(0x559349, form(vec![excluded.clone()]));
            forms.insert(0x55934E, form(vec![call(0x559349), reserved.clone()]));
            let catalog = ConditionForms { own_master_index: 0, forms, function: FO76_CONDITION_FORM, unusable: unusable_inlined_row, per_row: false };
            let expand_rows = |rows: &[Vec<u8>]| {
                expand(rows, &catalog, &mut Vec::new(), true).unwrap().into_iter().map(|r| r.bytes).collect::<Vec<_>>()
            };
            assert_eq!(expand_rows(&[call(filter), call(0x55934E)]), [a.clone(), with_or(&b, false), excluded.clone(), reserved.clone()]);
            assert_eq!(expand_rows(&[call(0x55934E), call(filter)]), [excluded, reserved, a, b]);
        }
    }

    #[test]
    fn condition_forms_preserve_parent_or_and_existing_refusals() {
        let mut forms = FxHashMap::default();
        let test = row(562, 0, 1.0, false);
        forms.insert(1, ConditionForm { rows: vec![test.clone()], has_parameter_strings: false });
        forms.insert(2, ConditionForm { rows: vec![with_or(&test, true), test.clone()], has_parameter_strings: false });
        let catalog = ConditionForms { own_master_index: 0, forms, function: FO76_CONDITION_FORM, unusable: unusable_inlined_row, per_row: false };
        let mut call = row(FO76_CONDITION_FORM, 0, 1.0, true);
        set_parameter_1(&mut call, 1);
        let rows = [call.clone(), test.clone()];
        assert_eq!(inline_row(&rows, 0, &catalog, &mut Vec::new()).unwrap(), [with_or(&test, true)]);
        set_parameter_1(&mut call, 2);
        assert!(inline_row(&[call.clone(), test.clone()], 0, &catalog, &mut Vec::new()).is_err());
        assert!(inline_row(&[with_or(&test, true), with_or(&call, false), test], 1, &catalog, &mut Vec::new()).is_err());
    }

    #[test]
    fn incompatible_rows_drop_with_their_strings_and_pack_closes_them() {
        let bad = row(900, 0, 1.0, true);
        let mut kept = vec![Entry::uint(b"CITC", 2), Entry::bytes(b"CTDA", &row(1, 0, 1.0, false))];
        sync_condition_count(&mut kept);
        assert_eq!(kept[0].u32(), Some(1));
        let mut closed = bad.clone();
        assert!(close_condition_gate(&mut closed));
        assert_eq!((closed[0], function(&closed), parameter_1(&closed)), (1, Some(FO4_GET_IS_ID), Some(FO4_PLAYER_ACTOR_FORM_ID)));
        assert!(condition_is_incompatible(b"INFO", 900, &bad));
    }

    #[test]
    fn quests_keep_the_family_chance_gate_for_its_rewrite() {
        let mut gate = row(FO76_GET_ACTOR_VALUE_FOR_CURRENT_LOCATION, 2, 0.0, false);
        set_parameter_1(&mut gate, 0x52_556B);
        set_parameter_2(&mut gate, 0x3A_404E);
        assert!(!condition_is_incompatible(b"QUST", FO76_GET_ACTOR_VALUE_FOR_CURRENT_LOCATION, &gate));
        assert!(condition_is_incompatible(b"INFO", FO76_GET_ACTOR_VALUE_FOR_CURRENT_LOCATION, &gate));
        let at_least = row(FO76_GET_ACTOR_VALUE_FOR_CURRENT_LOCATION, 3, 0.0, false);
        assert!(condition_is_incompatible(b"QUST", FO76_GET_ACTOR_VALUE_FOR_CURRENT_LOCATION, &at_least), "only `> 0` is rewritten");
    }

    #[test]
    fn a_quest_asks_for_the_players_own_workshop() {
        let mut owner = row(836, 0, 1.0, true);
        owner[0] |= USE_ALIASES_FLAG;
        set_parameter_1(&mut owner, 0x11);
        let mut entries = vec![Entry::bytes(b"CTDA", &owner)];
        normalize_raw_condition_functions(b"QUST", 0, &mut entries);
        let owned = entries[0].raw().unwrap();
        assert_eq!((owned[0], function(owned), parameter_1(owned)), (1, Some(GET_VALUE), Some(FO4_WORKSHOP_PLAYER_OWNERSHIP)));
        assert!(!condition_is_incompatible(b"QUST", GET_VALUE, owned));
    }

    #[test]
    fn get_value_player_level_becomes_get_level_on_the_same_run_on() {
        let mut level = row(14, 5, 30.0, false);
        set_parameter_1(&mut level, 0x32C);
        set_run_on(&mut level, RUN_ON_QUEST_ALIAS);
        set_parameter_3(&mut level, 2);
        let mut health = row(14, 3, 1.0, false);
        set_parameter_1(&mut health, 0x2D4);
        let mut entries = vec![Entry::bytes(b"CTDA", &level), Entry::bytes(b"CTDA", &health)];
        normalize_raw_condition_functions(b"INFO", 0, &mut entries);
        let V::Bytes(b) = entries[0].v() else { panic!("CTDA is bytes") };
        assert_eq!((function(b), parameter_1(b), run_on(b), parameter_3(b)), (Some(GET_LEVEL), Some(0), Some(RUN_ON_QUEST_ALIAS), Some(2)));
        assert_eq!((operator(b), comparison_value(b)), (Some(5), Some(30.0)));
        assert!(!condition_is_incompatible(b"INFO", GET_LEVEL, b));
        assert_eq!(entries[1].raw(), Some(health.as_slice()), "other actor values stay GetValue");
    }

    #[test]
    fn primal_cuts_starts_without_its_season_and_the_global_keeps_its_other_readers() {
        let mut season = row(GET_GLOBAL_VALUE, 0, 1.0, false);
        set_parameter_1(&mut season, PRIMAL_CUTS_SEASON_GLOBAL);
        let mut other = row(GET_GLOBAL_VALUE, 0, 1.0, false);
        set_parameter_1(&mut other, 0x5A_543C);
        let passes = |sig: &[u8; 4], local, global_value: f32| {
            let mut entries = vec![Entry::bytes(b"CTDA", &season), Entry::bytes(b"CTDA", &other)];
            normalize_raw_condition_functions(sig, local, &mut entries);
            assert_eq!(entries[1].raw(), Some(other.as_slice()), "other globals keep their row");
            let b = entries[0].raw().unwrap();
            numeric_condition_matches(global_value, operator(b).unwrap(), comparison_value(b).unwrap())
        };
        for (sig, local) in PRIMAL_CUTS_START_RECORDS {
            assert!(passes(sig, local, 0.0) && passes(sig, local, 1.0));
        }
        assert!(!passes(b"QUST", 0x54_E320, 0.0), "the Meat Week master quest stays seasonal");
    }

    #[test]
    fn unique_quest_stage_rows_become_get_stage() {
        const FEED_THE_PEOPLE: u32 = 0x09_210E;
        let mut stage = row(FO76_GET_STAGE_UNIQUE, 0, 600.0, false);
        set_parameter_1(&mut stage, FEED_THE_PEOPLE);
        let mut entries = vec![Entry::bytes(b"CTDA", &stage)];
        normalize_raw_condition_functions(b"TERM", 0, &mut entries);
        let b = entries[0].raw().unwrap();
        assert_eq!((function(b), parameter_1(b), comparison_value(b)), (Some(FO4_GET_STAGE), Some(FEED_THE_PEOPLE), Some(600.0)));
        assert!(!condition_is_incompatible(b"TERM", FO4_GET_STAGE, b));
    }

    #[test]
    fn quest_target_rows_on_the_target_run_on_player_ref() {
        let mut in_cell = row(67, 0, 1.0, false);
        set_run_on(&mut in_cell, RUN_ON_TARGET);
        let stage = row(FO4_GET_STAGE, 0, 1.0, false);
        let mut entries = vec![
            Entry::bytes(b"QSTA", &[0; 12]),
            Entry::bytes(b"CTDA", &in_cell),
            Entry::bytes(b"CTDA", &in_cell),
            Entry::bytes(b"NNAM", &[0; 4]),
            Entry::bytes(b"CTDA", &in_cell),
            Entry::bytes(b"CTDA", &stage),
        ];
        player_objective_conditions(&mut entries);
        let at = |i: usize| entries[i].raw().map(|b| (run_on(b), reference(b)));
        let player = Some((Some(RUN_ON_REFERENCE), Some(FO4_PLAYER_REF_FORM_ID)));
        assert_eq!((at(1), at(2)), (player, player));
        assert_eq!(at(4), Some((Some(RUN_ON_TARGET), Some(0))), "rows outside a QSTA block keep their run-on");
        assert_eq!(entries[5].raw(), Some(stage.as_slice()));
    }
}
