//! Oblivion (TES4) condition rows (`CTDA` 24 bytes, pre-1.2 `CTDT` 20 bytes) lowered to FO4 32-byte `CTDA`.
//!
//! A TES4 row is `type u8, pad[3], value f32, function u32, param1 u32, param2 u32[, unused u32]`, with no run-on or
//! reference slot. Rows are widened to the FNV 28-byte layout and lowered by the shared FNV/FO3 normaliser.
//! [`FUNCTIONS`] admits a TES4 index only where FO3/FNV kept the same function at the same index (checked against both
//! games' compiled `SCDA` opcodes); functions FO3 replaced or dropped get an explicit lowering or fail closed.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::fnv_legacy_scripting::fnv_conditions::{LegacyConditionFamily, normalize_legacy_condition_value};
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::record::FieldValue;

use conv_rules_legacy::translate::conditions::{TES4_RUN_ON_TARGET as RUN_ON_TARGET, TES4_SHARED_FUNCTIONS as FUNCTIONS};

const GET_RANDOM_PERCENT: u16 = 77;
const GET_QUEST_VARIABLE: u16 = 79;
const GET_IN_WORLDSPACE: u16 = 310;
const IS_XBOX: u16 = 309;
const GET_PLAYER_IN_SE_WORLD: u16 = 365;
const FO4_PLAYER_REF: u32 = 0x14;
/// Shivering Isles exterior worldspaces in Oblivion.esm. Interiors are covered by the flag TES4 scripts set with
/// `SetPlayerInSEWorld`, which converts to the `B21_OB_PlayerInSEWorld` global ([`SE_WORLD_GLOBAL`]).
const SE_WORLDSPACES: &[u32] = &[0x009F18, 0x011F7B, 0x011F7C, 0x011F7D, 0x011F7E, 0x0122E5, 0x014D44];
const GET_GLOBAL_VALUE: u16 = 74;
const GET_DEAD: u16 = 46;
/// TES4 functions with a fixed value in FO4: IsXBox (PC), and state FO4 lacks, which reads 0: GetVampire, IsPlayerInJail, IsActorEvil,
/// GetTotalPersuasionNumber, IsPlayersLastRiddenHorse, IsPlayerMovingIntoNewSpace.
const CONSTANT_ZERO: &[u16] = &[40, 171, IS_XBOX, 313, 315, 339, 358];
/// TES4 Fame and Infamy: the player's live in the globals below, nobody else has any.
const REPUTATION_ACTOR_VALUES: &[(u32, u16)] = &[(38, 249), (39, 251)];
const GET_ACTOR_VALUE: u16 = 14;
const GET_IS_RACE: u16 = 69;
const GET_CRIME_GOLD: u16 = 116;
/// Fallout4.esm's CrimeDiamondCity. TES4 has one bounty and FO4 one per crime faction; converted scripts write every faction's.
const FO4_CRIME_FACTION: u32 = 0x002CB4;
const FO4_GET_IS_VOICE_TYPE: u16 = 426;
/// TES4 actor value index → FO4 actor value FormID (Fallout4.esm); attributes, Magicka, Fatigue and skills use the generated `B21_OB_*` AVIFs ([`Variables::actor_values`]).
const ACTOR_VALUES: &[(u32, u32)] = &[(8, 0x2D4), (33, 0x2BC), (34, 0x2BD), (35, 0x2BE), (36, 0x2BF)];

const OR_FLAG: u8 = 0x01;
const USE_GLOBAL: u8 = 0x04;

pub(in crate::run) type QuestVariables = std::collections::HashMap<u32, std::collections::HashMap<u32, String>>;
/// `GetScriptVariable` reference (source raw FormID) → its translated object script class and variables by index.
pub(in crate::run) type ObjectVariables = std::collections::HashMap<u32, (String, std::collections::HashMap<u32, String>)>;

pub(in crate::run) struct Variables<'a> {
    pub quests: &'a QuestVariables,
    pub objects: &'a ObjectVariables,
    /// The synthesized globals (EditorID → FormID as the output plugin writes it) standing in for TES4 engine state.
    pub globals: &'a HashMap<&'static str, u32>,
    pub actor_values: &'a HashMap<u32, u32>,
    /// A TES4 race's local id → the voice types its NPCs speak with (FormIDs as written).
    pub race_voices: &'a HashMap<u32, Vec<u32>>,
}

/// TES4 keeps these as engine state FO4 lacks; the conversion writes one GLOB for each (0 at start, as in TES4).
pub(super) const SE_WORLD_GLOBAL: &str = "B21_OB_PlayerInSEWorld";
pub(super) const PC_FAME_GLOBAL: &str = "B21_OB_PCFame";
pub(super) const PC_INFAMY_GLOBAL: &str = "B21_OB_PCInfamy";
pub(in crate::run) const SYNTHESIZED_GLOBALS: [&str; 3] = [SE_WORLD_GLOBAL, PC_FAME_GLOBAL, PC_INFAMY_GLOBAL];
const GLOBAL_READS: &[(u16, &str)] = &[(249, PC_FAME_GLOBAL), (251, PC_INFAMY_GLOBAL)];

/// Functions the row-by-row record pass leaves never-true and [`lower`] can express: script state, and engine state kept in globals.
pub(in crate::run) fn needs_script_stage(function: u16) -> bool {
    matches!(function, GET_SCRIPT_VARIABLE | GET_QUEST_VARIABLE | GET_PLAYER_IN_SE_WORLD | GET_ACTOR_VALUE) || CONSTANT_ZERO.contains(&function)
        || GLOBAL_READS.iter().any(|(id, _)| *id == function)
}

/// A FO4 row for `function` with one target-FormID parameter: lowered as a parameterless FNV row, then given its FO4 function and parameter.
fn fo4_target_param(flags: u8, value: [u8; 4], run_on: u32, function: u16, param1: u32, mapper: &mut FormKeyMapper<'_>) -> Result<Vec<u8>, String> {
    let mut lowered = fo4(legacy_row(flags, value, GET_DEAD, 0, 0, run_on), mapper)?;
    lowered[8..10].copy_from_slice(&function.to_le_bytes());
    lowered[12..16].copy_from_slice(&param1.to_le_bytes());
    Ok(lowered)
}

const GET_IS_ID: u16 = 72;
const GET_SCRIPT_VARIABLE: u16 = 53;
/// FO4 `GetVMScriptVariable`: run on a reference, `CIS1` the script name, `CIS2` the `::name_var` backing variable (as Fallout4.esm and every DLC write it).
const FO4_GET_VM_SCRIPT_VARIABLE: u16 = 660;
const FO4_RUN_ON_REFERENCE: u32 = 2;
const GET_QUEST_RUNNING: u16 = 56;
const FO4_GET_VM_QUEST_VARIABLE: u16 = 629;

/// `GetQuestVariable quest variable` (`quest` a source raw FormID, looked up in `quests` by its local id) as FO4 `GetVMQuestVariable` plus its `CIS2`.
pub(in crate::run) fn quest_variable(flags: u8, value: [u8; 4], quest: u32, variable: u32, run_on: u32, quests: &QuestVariables,
    mapper: &mut FormKeyMapper<'_>) -> Result<Vec<Value>, String> {
    let local = quest & 0x00FF_FFFF;
    let name = quests.get(&local).and_then(|vars| vars.get(&variable))
        .ok_or_else(|| format!("GetQuestVariable {local:06X} variable {variable} has no source script name"))?;
    // The quest maps like GetQuestRunning's parameter; the legacy GetQuestVariable row does not lower without its variable name.
    let mut lowered = fo4(legacy_row(flags, value, GET_QUEST_RUNNING, quest, 0, run_on), mapper)?;
    lowered[8..10].copy_from_slice(&FO4_GET_VM_QUEST_VARIABLE.to_le_bytes());
    Ok(vec![ctda(&lowered), json!({ "CIS2": format!("::{name}_var") })])
}

/// `GetScriptVariable reference variable` (`reference` a source raw FormID, `variable` the script's variable index) as FO4
/// `GetVMScriptVariable` plus `CIS1`/`CIS2`. Fails when the script did not translate or keeps the variable as no auto property.
pub(in crate::run) fn script_variable(flags: u8, value: [u8; 4], reference: u32, variable: u32, objects: &ObjectVariables,
    mapper: &mut FormKeyMapper<'_>) -> Result<Vec<Value>, String> {
    let (class, names) = objects.get(&reference)
        .ok_or_else(|| format!("GetScriptVariable {reference:08X}: the reference's script did not translate"))?;
    let name = names.get(&variable)
        .ok_or_else(|| format!("GetScriptVariable {reference:08X} variable {variable} is not an auto property of {class}"))?;
    script_variable_row(flags, value, reference, FO4_RUN_ON_REFERENCE, class, name, mapper)
}

/// FO4 `GetVMScriptVariable` reading `class`'s `name` on `reference`, or on the run-on actor (`run_on` Subject/Target) when `reference` is null.
pub(in crate::run) fn script_variable_row(flags: u8, value: [u8; 4], reference: u32, run_on: u32, class: &str, name: &str,
    mapper: &mut FormKeyMapper<'_>) -> Result<Vec<Value>, String> {
    // The reference maps like GetIsID's parameter; FO4 then reads it from the run-on-reference slot.
    let mut lowered = fo4(legacy_row(flags, value, GET_IS_ID, reference, 0, 0), mapper)?;
    let target: [u8; 4] = lowered[12..16].try_into().unwrap();
    lowered[8..10].copy_from_slice(&FO4_GET_VM_SCRIPT_VARIABLE.to_le_bytes());
    lowered[12..20].fill(0);
    lowered[20..24].copy_from_slice(&run_on.to_le_bytes());
    lowered[24..28].copy_from_slice(&target);
    Ok(vec![ctda(&lowered), json!({ "CIS1": class }), json!({ "CIS2": format!("::{name}_var") })])
}

pub(super) fn script_variable_reference(bytes: &[u8]) -> Option<u32> {
    parse(bytes).ok().filter(|row| row.function == GET_SCRIPT_VARIABLE).map(|row| row.param1)
}

struct Row {
    flags: u8,
    value: [u8; 4],
    function: u16,
    param1: u32,
    param2: u32,
}

fn parse(bytes: &[u8]) -> Result<Row, String> {
    if !matches!(bytes.len(), 20 | 24) {
        return Err(format!("condition row has {} bytes, expected TES4 20 or 24", bytes.len()));
    }
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let function = u16::try_from(u32_at(8)).map_err(|_| format!("condition function {:#X} is out of range", u32_at(8)))?;
    Ok(Row { flags: bytes[0], value: bytes[4..8].try_into().unwrap(), function, param1: u32_at(12), param2: u32_at(16) })
}

fn compare(op: u8, left: f32, right: f32) -> Option<bool> {
    Some(match op {
        0 => left == right,
        1 => left != right,
        2 => left > right,
        3 => left >= right,
        4 => left < right,
        5 => left <= right,
        _ => return None,
    })
}

/// FO3/FNV 28-byte row: TES4 bytes with run-on and reference appended.
fn legacy_row(flags: u8, value: [u8; 4], function: u16, param1: u32, param2: u32, run_on: u32) -> Vec<u8> {
    let mut row = vec![flags, 0, 0, 0];
    row.extend_from_slice(&value);
    row.extend_from_slice(&u32::from(function).to_le_bytes());
    row.extend_from_slice(&param1.to_le_bytes());
    row.extend_from_slice(&param2.to_le_bytes());
    row.extend_from_slice(&run_on.to_le_bytes());
    row.extend_from_slice(&0u32.to_le_bytes());
    row
}

fn fo4(row: Vec<u8>, mapper: &mut FormKeyMapper<'_>) -> Result<Vec<u8>, String> {
    let function = u16::from_le_bytes([row[8], row[9]]);
    match normalize_legacy_condition_value(&FieldValue::Bytes(row.into_iter().collect()), LegacyConditionFamily::Fnv, mapper) {
        Ok((FieldValue::Bytes(bytes), _)) => Ok(bytes.to_vec()),
        Ok(_) => Err("normalised condition is not raw bytes".into()),
        Err(error) => Err(format!("condition function {function}: {error:?}")),
    }
}

fn ctda(bytes: &[u8]) -> Value {
    json!({ "CTDA": { "encoding": "raw-bytes-hex", "hex": hex::encode_upper(bytes) } })
}

/// `GetIsRace` over a race's voice types: the value each row compares with and the flag joining them. An OR'd neighbour would
/// regroup the AND chain of "not this race", so that stays a race row, which holds for everyone.
fn race_voice_chain(flags: u8, value: f32, after_or: bool) -> Option<(f32, u8)> {
    if flags & USE_GLOBAL != 0 { return None; }
    match (compare(flags >> 5, 1.0, value)?, compare(flags >> 5, 0.0, value)?) {
        (true, false) => Some((1.0, OR_FLAG)),
        (false, true) if !after_or && flags & OR_FLAG == 0 => Some((0.0, 0)),
        _ => None,
    }
}

/// Lowers one condition list in row order (OR chains stay intact): each output row is a FO4 `CTDA` field plus its `CIS2` when
/// the function takes a string. A row that cannot be lowered fails the whole list, since dropping one would widen the record.
pub(in crate::run) fn lower(rows: &[Vec<u8>], variables: &Variables<'_>, mapper: &mut FormKeyMapper<'_>) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for (index, bytes) in rows.iter().enumerate() {
        let row = parse(bytes)?;
        let run_on = u32::from(row.flags & RUN_ON_TARGET != 0);
        let flags = row.flags & !RUN_ON_TARGET;
        let value = f32::from_le_bytes(row.value);
        let reputation = REPUTATION_ACTOR_VALUES.iter().find(|(index, _)| row.function == GET_ACTOR_VALUE && *index == row.param1);
        let function = match reputation {
            Some((_, player_read)) if run_on != 0 => *player_read,
            Some(_) => IS_XBOX,
            None => row.function,
        };
        match function {
            function if CONSTANT_ZERO.contains(&function) => {
                if flags & USE_GLOBAL != 0 { return Err(format!("condition function {function} against a global is unsupported")); }
                // A constant: an always-true or always-false GetRandomPercent row keeps the OR chain.
                let holds = compare(flags >> 5, 0.0, value).ok_or("constant condition has an invalid comparison")?;
                let op: u8 = if holds { 3 } else { 4 };
                out.push(ctda(&fo4(legacy_row((op << 5) | (flags & OR_FLAG), 0f32.to_le_bytes(), GET_RANDOM_PERCENT, 0, 0, 0), mapper)?));
            }
            GET_PLAYER_IN_SE_WORLD => {
                if flags & USE_GLOBAL != 0 { return Err("GetPlayerInSEWorld against a global is unsupported".into()); }
                let in_se = compare(flags >> 5, 1.0, value).ok_or("GetPlayerInSEWorld has an invalid comparison")?;
                let out_se = compare(flags >> 5, 0.0, value).ok_or("GetPlayerInSEWorld has an invalid comparison")?;
                let previous_or = index > 0 && rows[index - 1].first().is_some_and(|f| f & OR_FLAG != 0);
                let (worlds, world_value, chain_or) = match (in_se, out_se) {
                    (true, true) | (false, false) => return Err("GetPlayerInSEWorld comparison is constant".into()),
                    // In any SI worldspace: an OR chain, which composes with OR'd neighbours.
                    (true, false) => (SE_WORLDSPACES, 1f32, OR_FLAG),
                    // In none of them: an AND chain, which an OR'd neighbour would regroup.
                    (false, true) if previous_or || flags & OR_FLAG != 0 => return Err("GetPlayerInSEWorld == 0 inside an OR group is unsupported".into()),
                    (false, true) => (SE_WORLDSPACES, 0f32, 0),
                };
                let se_world_global = variables.globals.get(SE_WORLD_GLOBAL).copied();
                let last = worlds.len() - usize::from(se_world_global.is_none());
                for (at, world) in worlds.iter().enumerate() {
                    let or = if at == last { flags & OR_FLAG } else { chain_or };
                    let mut lowered = fo4(legacy_row(or, world_value.to_le_bytes(), GET_IN_WORLDSPACE, *world, 0, 0), mapper)?;
                    lowered[20..24].copy_from_slice(&2u32.to_le_bytes());
                    lowered[24..28].copy_from_slice(&FO4_PLAYER_REF.to_le_bytes());
                    out.push(ctda(&lowered));
                }
                if let Some(global) = se_world_global {
                    out.push(ctda(&fo4_target_param(flags & OR_FLAG, world_value.to_le_bytes(), 0, GET_GLOBAL_VALUE, global, mapper)?));
                }
            }
            // GetPCIsClass/Race/Sex, GetPCInFaction: FO4 dropped them; the base function run on the player.
            129..=132 => {
                let mut lowered = fo4(legacy_row(flags, row.value, row.function - 61, row.param1, row.param2, 0), mapper)?;
                lowered[20..24].copy_from_slice(&2u32.to_le_bytes());
                lowered[24..28].copy_from_slice(&FO4_PLAYER_REF.to_le_bytes());
                out.push(ctda(&lowered));
            }
            GET_CRIME_GOLD => {
                if flags & USE_GLOBAL != 0 { return Err("GetCrimeGold against a global is unsupported".into()); }
                out.push(ctda(&fo4_target_param(flags, row.value, run_on, GET_CRIME_GOLD, FO4_CRIME_FACTION, mapper)?));
            }
            GET_QUEST_VARIABLE => out.extend(quest_variable(flags, row.value, row.param1, row.param2, run_on, variables.quests, mapper)?),
            function if GLOBAL_READS.iter().any(|(id, _)| *id == function) => {
                if flags & USE_GLOBAL != 0 { return Err(format!("condition function {function} against a global is unsupported")); }
                let name = GLOBAL_READS.iter().find(|(id, _)| *id == function).unwrap().1;
                let global = *variables.globals.get(name).ok_or_else(|| format!("condition function {function} needs the {name} global"))?;
                out.push(ctda(&fo4_target_param(flags, row.value, 0, GET_GLOBAL_VALUE, global, mapper)?));
            }
            GET_ACTOR_VALUE => {
                if flags & USE_GLOBAL != 0 { return Err("GetActorValue against a global is unsupported".into()); }
                let actor_value = variables.actor_values.get(&row.param1).copied()
                    .or_else(|| ACTOR_VALUES.iter().find(|(index, _)| *index == row.param1).map(|(_, value)| *value))
                    .ok_or_else(|| format!("GetActorValue: TES4 actor value {} has no FO4 counterpart", row.param1))?;
                let value = super::source_rewrites::fo4_ai_condition_value(row.param1, value).to_le_bytes();
                out.push(ctda(&fo4_target_param(flags, value, run_on, GET_ACTOR_VALUE, actor_value, mapper)?));
            }
            // Every converted NPC is FO4's HumanRace; a voice type belongs to one race and sex, so it still tells the race.
            GET_IS_RACE if let Some(voices) = variables.race_voices.get(&(row.param1 & 0x00FF_FFFF))
                && let Some((voice_value, chain_or)) = race_voice_chain(flags, value, index > 0 && rows[index - 1].first().is_some_and(|f| f & OR_FLAG != 0)) =>
            {
                for (at, voice) in voices.iter().enumerate() {
                    let or = if at + 1 == voices.len() { flags & OR_FLAG } else { chain_or };
                    out.push(ctda(&fo4_target_param(or, voice_value.to_le_bytes(), run_on, FO4_GET_IS_VOICE_TYPE, *voice, mapper)?));
                }
            }
            GET_SCRIPT_VARIABLE => out.extend(script_variable(flags, row.value, row.param1, row.param2, variables.objects, mapper)?),
            function if FUNCTIONS.binary_search_by_key(&function, |(id, _)| *id).is_ok() => {
                out.push(ctda(&fo4(legacy_row(flags, row.value, function, row.param1, row.param2, run_on), mapper)?));
            }
            function => return Err(format!("Oblivion condition function {function} has no verified FO4 lowering")),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions};
    use conv_legacy_model::sym::StringInterner;

    fn mapper(interner: &StringInterner) -> FormKeyMapper<'_> {
        FormKeyMapper::new(
            std::iter::empty(),
            MapperOptions {
                output_plugin_name: "Oblivion.esm".into(),
                source_plugin_name: "Oblivion.esm".into(),
                target_master_names: vec!["Fallout4.esm".into()],
                preserve_source_ids: true,
                ..MapperOptions::default()
            },
            interner,
        )
    }

    #[test]
    fn a_race_is_told_by_its_voice_types() {
        let interner = StringInterner::new();
        let (male, female) = (0x01FF_0001u32, 0x01FF_0002u32);
        let races = HashMap::from([(0x023FE9, vec![male, female])]);
        let variables = Variables { quests: &QuestVariables::new(), objects: &ObjectVariables::new(), globals: &NO_GLOBALS, actor_values: &NO_GLOBALS_AV, race_voices: &races };
        let lowered = |rows: &[Vec<u8>]| lower(rows, &variables, &mut mapper(&interner)).unwrap().iter().map(|field| {
            let b = bytes(field);
            (b[0], f32::from_le_bytes(b[4..8].try_into().unwrap()), u16::from_le_bytes([b[8], b[9]]), u32::from_le_bytes(b[12..16].try_into().unwrap()))
        }).collect::<Vec<_>>();
        let argonian = |flags, value| row(flags, value, 69, 0x023FE9, 0);
        assert_eq!(lowered(&[argonian(0, 1.0)]), [(1, 1.0, 426, male), (0, 1.0, 426, female)], "either voice");
        assert_eq!(lowered(&[argonian(1, 1.0), argonian(0, 1.0)]), [(1, 1.0, 426, male), (1, 1.0, 426, female), (1, 1.0, 426, male), (0, 1.0, 426, female)], "an OR group stays one group");
        assert_eq!(lowered(&[argonian(0, 0.0)]), [(0, 0.0, 426, male), (0, 0.0, 426, female)], "neither voice");
        assert_eq!(lowered(&[argonian(1, 0.0)]).iter().map(|row| row.2).collect::<Vec<_>>(), [69], "an OR'd negation cannot split");
    }

    fn row(flags: u8, value: f32, function: u32, param1: u32, param2: u32) -> Vec<u8> {
        [vec![flags, 0, 0, 0], value.to_le_bytes().to_vec(), function.to_le_bytes().to_vec(), param1.to_le_bytes().to_vec(),
            param2.to_le_bytes().to_vec(), vec![0; 4]].concat()
    }

    fn bytes(value: &Value) -> Vec<u8> {
        hex::decode(value["CTDA"]["hex"].as_str().unwrap()).unwrap()
    }

    static NO_GLOBALS: std::sync::LazyLock<HashMap<&'static str, u32>> = std::sync::LazyLock::new(HashMap::new);
    static NO_GLOBALS_AV: std::sync::LazyLock<HashMap<u32, u32>> = std::sync::LazyLock::new(HashMap::new);
    static NO_RACE_VOICES: std::sync::LazyLock<HashMap<u32, Vec<u32>>> = std::sync::LazyLock::new(HashMap::new);
    static NONE: std::sync::LazyLock<Variables<'static>> = std::sync::LazyLock::new(|| Variables {
        quests: Box::leak(Box::default()), objects: Box::leak(Box::default()), globals: &NO_GLOBALS, actor_values: &NO_GLOBALS_AV, race_voices: &NO_RACE_VOICES,
    });

    #[test]
    fn script_variable_condition_reads_the_reference_script_property() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        let objects = ObjectVariables::from([(0x0001_2345, ("B21_OB_S_00ABCD".to_string(), [(3, "doOnce".to_string())].into()))]);
        let variables = Variables { quests: &QuestVariables::new(), objects: &objects, globals: &NO_GLOBALS, actor_values: &NO_GLOBALS_AV, race_voices: &NO_RACE_VOICES };
        assert_eq!(script_variable_reference(&row(0, 1.0, 53, 0x0001_2345, 3)), Some(0x0001_2345));
        let lowered = lower(&[row(OR_FLAG, 1.0, 53, 0x0001_2345, 3)], &variables, &mut mapper).unwrap();
        let ctda = bytes(&lowered[0]);
        assert_eq!((ctda[0], u16::from_le_bytes([ctda[8], ctda[9]])), (OR_FLAG, 660));
        assert_eq!(&ctda[12..20], &[0; 8]);
        assert_eq!(&ctda[20..28], &[2, 0, 0, 0, 0x45, 0x23, 0x01, 0x01]);
        assert_eq!(lowered[1..], [json!({ "CIS1": "B21_OB_S_00ABCD" }), json!({ "CIS2": "::doOnce_var" })]);
        assert!(lower(&[row(0, 1.0, 53, 0x0001_2345, 4)], &variables, &mut mapper).is_err());
        assert!(lower(&[row(0, 1.0, 53, 0x0001_9999, 3)], &variables, &mut mapper).is_err());
    }

    #[test]
    fn mq01_quest_variable_condition_reads_the_converted_property() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        let quests = QuestVariables::from([(0x01E723, [(12, "TutorialDone".to_string())].into())]);
        let variables = Variables { quests: &quests, objects: &ObjectVariables::new(), globals: &NO_GLOBALS, actor_values: &NO_GLOBALS_AV, race_voices: &NO_RACE_VOICES };
        let lowered = lower(&[row(0, 1.0, 79, 0x01E723, 12)], &variables, &mut mapper).unwrap();
        let ctda = bytes(&lowered[0]);
        assert_eq!(ctda.len(), 32);
        assert_eq!(u16::from_le_bytes([ctda[8], ctda[9]]), 629);
        assert_eq!(u32::from_le_bytes(ctda[12..16].try_into().unwrap()), 0x0101E723);
        assert_eq!(&ctda[16..20], &[0; 4]);
        assert_eq!(lowered[1], json!({ "CIS2": "::TutorialDone_var" }));
        assert!(lower(&[row(0, 1.0, 79, 0x01E723, 13)], &variables, &mut mapper).is_err());
    }

    #[test]
    fn pc_functions_run_on_the_fo4_player_and_constants_fold() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        let lowered = lower(&[row(0, 1.0, 131, 1, 0), row(0x01, 1.0, 309, 0, 0)], &NONE, &mut mapper).unwrap();
        let sex = bytes(&lowered[0]);
        assert_eq!(u16::from_le_bytes([sex[8], sex[9]]), 70);
        assert_eq!(&sex[20..28], &[2, 0, 0, 0, 0x14, 0, 0, 0]);
        // IsXBox == 1 is false on PC: GetRandomPercent < 0 with the OR flag kept.
        let xbox = bytes(&lowered[1]);
        assert_eq!((xbox[0], u16::from_le_bytes([xbox[8], xbox[9]])), ((4 << 5) | 1, 77));
    }

    #[test]
    fn se_world_expands_over_si_worldspaces_and_unknown_functions_fail() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        let not_in_si = lower(&[row(0, 0.0, 365, 0, 0)], &NONE, &mut mapper).unwrap();
        assert_eq!(not_in_si.len(), SE_WORLDSPACES.len());
        for value in &not_in_si {
            let ctda = bytes(value);
            assert_eq!((ctda[0], u16::from_le_bytes([ctda[8], ctda[9]])), (0, 310));
            assert_eq!(&ctda[4..8], &0f32.to_le_bytes());
        }
        let in_si = lower(&[row(0, 1.0, 365, 0, 0)], &NONE, &mut mapper).unwrap();
        assert!(in_si[..in_si.len() - 1].iter().all(|value| bytes(value)[0] & OR_FLAG != 0));
        assert!(lower(&[row(OR_FLAG, 1.0, 72, 7, 0), row(0, 0.0, 365, 0, 0)], &NONE, &mut mapper).is_err());
        assert!(lower(&[row(0, 1.0, 249, 0, 0)], &NONE, &mut mapper).is_err());
        let flagged = Variables { quests: &QuestVariables::new(), objects: &ObjectVariables::new(), globals: &HashMap::from([(SE_WORLD_GLOBAL, 0x0100_0800)]), actor_values: &NO_GLOBALS_AV, race_voices: &NO_RACE_VOICES };
        let in_si = lower(&[row(0, 1.0, 365, 0, 0)], &flagged, &mut mapper).unwrap();
        assert_eq!(in_si.len(), SE_WORLDSPACES.len() + 1);
        assert!(in_si[..SE_WORLDSPACES.len()].iter().all(|value| bytes(value)[0] & OR_FLAG != 0));
        let global = bytes(in_si.last().unwrap());
        assert_eq!((global[0], u16::from_le_bytes([global[8], global[9]]), &global[12..16]), (0, 74, &[0, 8, 0, 1][..]));
        let fame_globals = HashMap::from([(PC_FAME_GLOBAL, 0x0100_0801)]);
        assert_eq!(lower(&[row(0x80, 1.0, 14, 39, 0)], &NONE, &mut mapper).map(|rows| bytes(&rows[0])[0] >> 5), Ok(3), "a speaker has no infamy of its own");
        let fame = Variables { quests: &QuestVariables::new(), objects: &ObjectVariables::new(), globals: &fame_globals, actor_values: &NO_GLOBALS_AV, race_voices: &NO_RACE_VOICES };
        assert_eq!(lower(&[row(3 << 5 | RUN_ON_TARGET, 10.0, 14, 38, 0)], &fame, &mut mapper), lower(&[row(3 << 5, 10.0, 249, 0, 0)], &fame, &mut mapper));
        let fame = bytes(&lower(&[row(3 << 5, 10.0, 249, 0, 0)], &fame, &mut mapper).unwrap()[0]);
        assert_eq!((fame[0] >> 5, u16::from_le_bytes([fame[8], fame[9]]), &fame[12..16]), (3, 74, &[1, 8, 0, 1][..]));
        let wanted = bytes(&lower(&[row(2 << 5 | RUN_ON_TARGET, 0.0, 116, 0, 0)], &NONE, &mut mapper).unwrap()[0]);
        assert_eq!((wanted[0], u16::from_le_bytes([wanted[8], wanted[9]]), &wanted[12..16], wanted[20]), (2 << 5, 116, &[0xB4, 0x2C, 0, 0][..], 1), "a bounty is one crime faction's");
        let folded = bytes(&lower(&[row(0, 1.0, 171, 0, 0)], &NONE, &mut mapper).unwrap()[0]);
        assert_eq!((folded[0] >> 5, u16::from_le_bytes([folded[8], folded[9]])), (4, 77));
        let confidence = bytes(&lower(&[row(3 << 5, 50.0, 14, 34, 0)], &NONE, &mut mapper).unwrap()[0]);
        assert_eq!((u16::from_le_bytes([confidence[8], confidence[9]]), &confidence[12..16], &confidence[4..8]), (14, &[0xBD, 2, 0, 0][..], &2f32.to_le_bytes()[..]));
        assert!(lower(&[row(0, 1.0, 14, 12, 0)], &NONE, &mut mapper).is_err());
        let target = bytes(&lower(&[row(RUN_ON_TARGET, 1.0, 46, 0, 0)], &NONE, &mut mapper).unwrap()[0]);
        assert_eq!((target[0], &target[20..24]), (0, &[1, 0, 0, 0][..]));
    }
}
