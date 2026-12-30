//! Raw FNV/FO3 condition (`CTDA`) lowering for FO4. A condition owns the CIS1/CIS2 rows that follow it, so callers pass
//! the complete scope and a failed conversion cannot leave companion strings behind.

use smallvec::SmallVec;

use crate::formkey_mapper::FormKeyMapper;
use crate::ids::SubrecordSig;
use crate::record::{FieldEntry, FieldValue};

pub const LEGACY_CTDA_LEN: usize = 28;
pub const LEGACY_OLD_CTDA_LEN: usize = 20;
pub const FO4_CTDA_LEN: usize = 32;

const FNV_PARAM1_FORMID_FUNCTIONS: &[u16] = &[
    1, 27, 32, 42, 43, 44, 45, 47, 53, 56, 58, 59, 60, 66, 67, 68, 69, 71, 72, 73, 74, 76, 79, 84,
    99, 122, 129, 130, 132, 136, 149, 161, 162, 163, 172, 180, 182, 193, 195, 197, 199, 214, 223,
    228, 230, 246, 278, 280, 310, 370, 372, 382, 399, 409, 410, 411, 415, 420, 421, 427, 446, 449,
    450, 451, 464, 478, 515, 518, 519, 520, 521, 525, 526, 527, 528, 546, 555, 573, 574, 575, 607,
    610, 612, 614, 4832, 4833, 4897, 9732,
];
const FNV_PARAM2_FORMID_FUNCTIONS: &[u16] = &[60, 230, 280, 411];
const FO3_PARAM1_FORMID_FUNCTIONS: &[u16] = &[
    1, 27, 32, 42, 43, 44, 45, 47, 53, 56, 58, 59, 60, 66, 67, 68, 69, 71, 72, 73, 74, 76, 79, 84,
    99, 122, 129, 130, 132, 136, 149, 161, 162, 163, 172, 180, 182, 193, 195, 197, 199, 214, 223,
    228, 230, 246, 278, 280, 310, 370, 372, 382, 399, 409, 410, 411, 415, 427, 446, 449, 450, 451,
    464, 478, 515, 518, 519, 520, 521, 525, 526, 527, 528, 546, 555,
];
const FO3_PARAM2_FORMID_FUNCTIONS: &[u16] = &[60, 230, 280, 411];
const DROPPED_FUNCTIONS: &[u16] = &[
    36, 53, 79, 81, 98, 116, 117, 128, 129, 130, 131, 132, 160, 180, 219, 226, 258, 259, 264, 274,
    313, 323, 339, 403, 420, 421, 430, 435, 436, 460, 462, 480, 500, 503, 586, 601, 607, 610, 614,
    619,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyConditionFamily {
    Fnv,
    Fo3,
}

impl LegacyConditionFamily {
    /// FO3's table for `fo3`, FNV's for every other GECK-language source (`fnv`, and Oblivion's FNV-shaped rows).
    pub fn for_source_game(game: &str) -> Self {
        if game.eq_ignore_ascii_case("fo3") { Self::Fo3 } else { Self::Fnv }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyConditionReferenceSlot {
    pub field: &'static str,
    pub offset: usize,
    pub source_raw: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConditionReferenceOutcome {
    SourceNull,
    MappedRaw { source_raw: u32, target_raw: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConditionReferenceDecision {
    pub field: &'static str,
    pub outcome: ConditionReferenceOutcome,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConditionNormalizeReport {
    pub converted: bool,
    pub preserved_target: bool,
    pub source_function: Option<u16>,
    pub target_function: Option<u16>,
    pub source_run_on: Option<u32>,
    pub target_run_on: Option<u32>,
    pub references: Vec<ConditionReferenceDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConditionNormalizeError {
    MissingCondition,
    OrphanCompanion,
    MalformedRow,
    UnsupportedFunction {
        source: u16,
    },
    UnsupportedRunOn {
        source: u32,
    },
    UnmappedRequiredReference {
        field: &'static str,
        source_raw: u32,
    },
}

/// Converts one complete `[CTDA, CIS1*, CIS2*]` scope. On error the caller must discard the whole scope.
/// Raw-only: this is the binary FNV/FO3 contract used by QUST, DIAL/INFO, SPEL/ENCH and PERK records.
pub fn normalize_legacy_condition_scope(
    scope: &[FieldEntry],
    family: LegacyConditionFamily,
    mapper: &mut FormKeyMapper<'_>,
) -> Result<(Vec<FieldEntry>, ConditionNormalizeReport), ConditionNormalizeError> {
    let Some(condition) = scope.first() else {
        return Err(ConditionNormalizeError::MissingCondition);
    };
    if condition.sig.0 != *b"CTDA" {
        return Err(ConditionNormalizeError::MissingCondition);
    }
    if scope[1..]
        .iter()
        .any(|entry| !matches!(entry.sig.0, sig if sig == *b"CIS1" || sig == *b"CIS2"))
    {
        return Err(ConditionNormalizeError::OrphanCompanion);
    }

    let (value, report) = normalize_legacy_condition_value(&condition.value, family, mapper)?;
    let mut output = Vec::with_capacity(scope.len());
    output.push(FieldEntry {
        sig: SubrecordSig(*b"CTDA"),
        value,
    });
    output.extend_from_slice(&scope[1..]);
    Ok((output, report))
}

pub fn normalize_legacy_condition_value(
    value: &FieldValue,
    family: LegacyConditionFamily,
    mapper: &mut FormKeyMapper<'_>,
) -> Result<(FieldValue, ConditionNormalizeReport), ConditionNormalizeError> {
    let FieldValue::Bytes(bytes) = value else {
        return Err(ConditionNormalizeError::MalformedRow);
    };
    if bytes.len() == FO4_CTDA_LEN {
        return Ok((
            value.clone(),
            ConditionNormalizeReport {
                preserved_target: true,
                ..ConditionNormalizeReport::default()
            },
        ));
    }
    if bytes.len() != LEGACY_CTDA_LEN {
        return Err(ConditionNormalizeError::MalformedRow);
    }
    let mut standing_row = bytes.to_vec();
    let (run_on_player, param1_player) = match prelower_row(&mut standing_row) {
        Ok(Prelowered::Fo4(row)) => {
            let report = ConditionNormalizeReport { converted: true, source_function: Some(read_u16(bytes, 8)), ..ConditionNormalizeReport::default() };
            return Ok((FieldValue::Bytes(SmallVec::from_slice(&row)), report));
        }
        Ok(Prelowered::Fo4Keyword { mut row, keyword }) => {
            let raw = mapper.raw_formid_for_named_target(FO4_MASTER, keyword)
                .ok_or(ConditionNormalizeError::UnmappedRequiredReference { field: "condition_parameter_1", source_raw: keyword })?;
            row[12..16].copy_from_slice(&raw.to_le_bytes());
            let report = ConditionNormalizeReport { converted: true, source_function: Some(read_u16(bytes, 8)), ..ConditionNormalizeReport::default() };
            return Ok((FieldValue::Bytes(SmallVec::from_slice(&row)), report));
        }
        Ok(Prelowered::Legacy { run_on_player, param1_player }) => (run_on_player, param1_player),
        Err(source) => return Err(ConditionNormalizeError::UnsupportedFunction { source }),
    };
    let standing = standing_value(&mut standing_row, family)?;
    let has_note = read_u16(&standing_row, 8) == GET_HAS_NOTE;
    if has_note {
        has_note_as_item_count(&mut standing_row);
    }
    let bytes = standing_row.as_slice();

    let source_function = read_u16(bytes, 8);
    let target_function = translate_condition_function(family, source_function).ok_or(
        ConditionNormalizeError::UnsupportedFunction {
            source: source_function,
        },
    )?;
    let source_run_on = read_u32(bytes, 20);
    let target_run_on =
        normalize_run_on(source_run_on).ok_or(ConditionNormalizeError::UnsupportedRunOn {
            source: source_run_on,
        })?;

    let mut target = bytes.to_vec();
    target[8..10].copy_from_slice(&target_function.to_le_bytes());
    target[20..24].copy_from_slice(&target_run_on.to_le_bytes());
    if source_function == GET_DISPOSITION {
        let threshold = disposition_as_relationship_rank(&target).ok_or(ConditionNormalizeError::UnsupportedFunction {
            source: source_function,
        })?;
        target[4..8].copy_from_slice(&threshold.to_le_bytes());
    }
    let mut report = ConditionNormalizeReport {
        converted: true,
        source_function: Some(source_function),
        target_function: Some(target_function),
        source_run_on: Some(source_run_on),
        target_run_on: Some(target_run_on),
        ..ConditionNormalizeReport::default()
    };

    if target[0] & 0x04 != 0 {
        remap_required_raw(
            &mut target,
            4,
            "condition_comparison_global",
            mapper,
            &mut report,
        )?;
    }
    let (param1, param2) = condition_formid_functions(family);
    if param1.binary_search(&source_function).is_ok() {
        remap_required_raw(
            &mut target,
            12,
            "condition_parameter_1",
            mapper,
            &mut report,
        )?;
    }
    if param2.binary_search(&source_function).is_ok() {
        remap_required_raw(
            &mut target,
            16,
            "condition_parameter_2",
            mapper,
            &mut report,
        )?;
    }
    if source_run_on == 2 {
        remap_required_raw(
            &mut target,
            24,
            "condition_run_on_reference",
            mapper,
            &mut report,
        )?;
    }
    if let Some(standing) = standing {
        match standing.fo4 {
            Some(local) => {
                let raw = mapper.raw_formid_for_named_target(FO4_MASTER, local).ok_or(
                    ConditionNormalizeError::UnmappedRequiredReference { field: "condition_parameter_1", source_raw: local },
                )?;
                target[12..16].copy_from_slice(&raw.to_le_bytes());
            }
            None => match standing.slot {
                Some(slot) => {
                    let source_raw = read_u32(&target, 12);
                    let unmapped = ConditionNormalizeError::UnmappedRequiredReference { field: "condition_parameter_1", source_raw };
                    let (plugin, local) = mapper.source_plugin_and_id_for_raw_formid(source_raw).ok_or_else(|| unmapped.clone())?;
                    let raw = mapper.keyed(&reputation_slot_key(&plugin, local, slot)).and_then(|key| mapper.raw_formid_for_target(key)).ok_or(unmapped)?;
                    target[12..16].copy_from_slice(&raw.to_le_bytes());
                    report.references.push(ConditionReferenceDecision { field: "condition_parameter_1", outcome: ConditionReferenceOutcome::MappedRaw { source_raw, target_raw: raw } });
                }
                None => remap_required_raw(&mut target, 12, "condition_parameter_1", mapper, &mut report)?,
            },
        }
        if standing.player {
            target[20..24].copy_from_slice(&2_u32.to_le_bytes());
            target[24..28].copy_from_slice(&FO4_PLAYER_REF.to_le_bytes());
        }
    }
    if has_note || run_on_player {
        target[20..24].copy_from_slice(&2_u32.to_le_bytes());
        target[24..28].copy_from_slice(&FO4_PLAYER_REF.to_le_bytes());
    }
    if param1_player {
        target[12..16].copy_from_slice(&FO4_PLAYER_REF.to_le_bytes());
    }
    target.extend_from_slice(&(-1_i32).to_le_bytes());
    Ok((FieldValue::Bytes(SmallVec::from_vec(target)), report))
}

const HAS_MAGIC_EFFECT: u16 = 214;
const GET_ACTOR_VALUE: u16 = 14;
const GET_BASE_ACTOR_VALUE: u16 = 277;
const GET_PERMANENT_ACTOR_VALUE: u16 = 495;
const IS_WEAPON_SKILL_TYPE: u16 = 109;
const GET_REPUTATION: u16 = 573;
const GET_REPUTATION_PCT: u16 = 574;
const GET_REPUTATION_THRESHOLD: u16 = 575;
const FO4_MASTER: &str = "Fallout4.esm";
pub const GET_HAS_NOTE: u16 = 382;

/// GetHasNote (the player holds the note; 0/1) as FO4 GetItemCount, which the caller runs on the player: `== 1` becomes
/// `>= 1` and `!= 1` becomes `< 1`. The source run-on slot is cleared because GetHasNote ignores it.
pub fn has_note_as_item_count(row: &mut [u8]) {
    let value = f32::from_le_bytes(row[4..8].try_into().unwrap());
    if row[0] & 0x04 == 0 && value == 1.0 {
        match row[0] >> 5 {
            0 => row[0] = 3 << 5 | row[0] & 0x1F,
            1 => row[0] = 4 << 5 | row[0] & 0x1F,
            _ => {}
        }
    }
    row[20..28].fill(0);
}

/// The value a legacy function always has in a converted FO4 game (PC, no Hardcore mode, no challenges):
/// IsXBox, IsPS3, IsWin32, IsHardcore, IsAlwaysHardcore, GetChallengeCompleted (CHAL does not convert), IsActorTalkingThroughActivator ([`speak_through_talking_activator`] rewrites the rows that name the
/// actor) and IsLastIdlePlayed (no FNV/FO3 IDLE converts).
pub fn constant_condition_value(function: u16) -> Option<f32> {
    Some(match function {
        309 | 430 | 451 | 523 | 586 | 614 | 619 => 0.0,
        524 => 1.0,
        _ => return None,
    })
}

/// `op` (the CTDA comparison in the high 3 bits) of `left` against `right`.
pub fn compare_condition(op: u8, left: f32, right: f32) -> Option<bool> {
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

const FO4_GET_RANDOM_PERCENT: u16 = 77;

/// An always-true or always-false FO4 row (GetRandomPercent >= 0 / < 0) keeping `flags`' OR bit, so a folded
/// constant leaves its AND/OR group exactly as the source evaluated it.
pub fn constant_row(flags: u8, holds: bool) -> [u8; FO4_CTDA_LEN] {
    let mut row = [0_u8; FO4_CTDA_LEN];
    row[0] = (if holds { 3 } else { 4 }) << 5 | flags & 0x01;
    row[8..10].copy_from_slice(&FO4_GET_RANDOM_PERCENT.to_le_bytes());
    row[28..32].copy_from_slice(&(-1_i32).to_le_bytes());
    row
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prelowered {
    Fo4([u8; FO4_CTDA_LEN]),
    /// The row was rewritten to a translatable legacy row; the flags say what to set after translation.
    Legacy { run_on_player: bool, param1_player: bool },
    /// The finished FO4 row once parameter 1 holds the raw FormID of `keyword`, a Fallout4.esm KYWD object id.
    Fo4Keyword { row: [u8; FO4_CTDA_LEN], keyword: u32 },
}

const FO4_EP_MAGIC_SPELL_HAS_KEYWORD: u16 = 693;

/// The Fallout4.esm ObjectType keyword (Chem, Stimpak, Food, Alcohol) the item carries, per GetIsUsedItemEquipType value.
fn used_item_object_type_keyword(equip_type: u32) -> Option<u32> {
    Some(match equip_type {
        10 => 0x0F4AE7,
        11 => 0x0F4AEB,
        12 => 0x055ECC,
        13 => 0x10C416,
        _ => return None,
    })
}

const GET_WEAPON_ANIM_TYPE: u16 = 108;
const FO4_WORN_HAS_KEYWORD: u16 = 682;

enum WeaponAnimTest {
    /// Compared with FO4's own WEAPON_TYPE number.
    Type(f32),
    /// FO4 calls pistols, rifles and heavy guns all one type: the WeaponType keyword of the held weapon.
    Keyword(u32),
}

/// An FO3/FNV animation type (1 hand to hand, 2 / 3 one / two-handed melee, 4 pistol, 5 / 6 rifle, 7 / 8 heavy) in a
/// `comparison` (`==` 0, `!=` 1, `>` 2, `>=` 3, `<` 4, `<=` 5) as FO4 tests it.
fn weapon_anim_test(comparison: u8, value: f32) -> Option<WeaponAnimTest> {
    use WeaponAnimTest::{Keyword, Type};
    if value.fract() != 0.0 {
        return None;
    }
    Some(match (comparison, value as i32) {
        (0 | 1, 1) => Type(0.0),
        (0 | 1, 2) => Keyword(0x04A0A4),
        (0 | 1, 3) => Keyword(0x04A0A5),
        (0 | 1, 4) => Keyword(0x04A0A0),
        (0 | 1, 5 | 6) => Keyword(0x04A0A1),
        (0 | 1, 7 | 8) => Keyword(0x04A0A3),
        (3 | 4, 3) => Type(5.0),
        (3 | 4, 4) => Type(7.0),
        (2 | 5, 3) => Type(6.0),
        (2 | 5, 8) => Type(9.0),
        _ => return None,
    })
}

const GET_IS_CREATURE: u16 = 64;
const GET_IS_CREATURE_TYPE: u16 = 438;
/// On FO4's people and every converted NPC, and on no creature.
const ACTOR_TYPE_NPC: u32 = 0x013794;
const FO4_HAS_KEYWORD: u16 = 560;

/// The Fallout4.esm ActorType keyword FO4's own actors of that kind carry and a converted creature of that type is
/// given. Mutated Animal, Abomination and Giant have none.
pub fn creature_type_keyword(creature_type: u32) -> Option<u32> {
    Some(match creature_type {
        0 => 0x013798,
        2 => 0x02866C,
        4 => 0x06D7B6,
        5 => 0x06B4F2,
        6 => 0x02CB73,
        _ => return None,
    })
}

const GET_IS_ID: u16 = 72;
const IS_TALKING_ACTIVATOR_ACTOR: u16 = 370;
const IS_ACTOR_TALKING_THROUGH_ACTIVATOR: u16 = 430;

/// FO4 speaks a line through a talking activator with the activator as the line's subject, and condition 370
/// IsTalkingActivatorActor asks which actor reference it speaks as. A GECK line names the actor instead: it ANDs
/// `GetIsID X == 1` with `IsActorTalkingThroughActivator == 1`, both on the subject. The GetIsID row becomes
/// `IsTalkingActivatorActor R == 1` (`R` = `actor_ref(X)`, both raw source FormIDs) and the other row reads `== 0`,
/// which [`constant_condition_value`] folds true. Returns whether a row changed.
pub fn speak_through_talking_activator(rows: &mut [Vec<u8>], mut actor_ref: impl FnMut(u32) -> Option<u32>) -> bool {
    let anded_equals_one_on_subject = |rows: &[Vec<u8>], at: usize, function: u16| {
        let row = &rows[at];
        row.len() == LEGACY_CTDA_LEN
            && read_u16(row, 8) == function
            && row[0] & !(0x08 | 0x10) == 0
            && row[4..8] == 1.0_f32.to_le_bytes()
            && read_u32(row, 20) == 0
            && (at == 0 || rows[at - 1][0] & 0x01 == 0)
    };
    let Some(through) = (0..rows.len()).find(|&at| anded_equals_one_on_subject(rows, at, IS_ACTOR_TALKING_THROUGH_ACTIVATOR)) else {
        return false;
    };
    let mut changed = false;
    for at in 0..rows.len() {
        if !anded_equals_one_on_subject(rows, at, GET_IS_ID) {
            continue;
        }
        let Some(reference) = actor_ref(read_u32(&rows[at], 12)) else { continue };
        rows[at][8..10].copy_from_slice(&IS_TALKING_ACTIVATOR_ACTOR.to_le_bytes());
        rows[at][12..16].copy_from_slice(&reference.to_le_bytes());
        changed = true;
    }
    if changed {
        rows[through][4..8].copy_from_slice(&0.0_f32.to_le_bytes());
    }
    changed
}

const GET_QUEST_RUNNING: u16 = 56;

/// The GECK's GetIsID holds for the actor a talking activator speaks for. A line said while the quest runs that gives an
/// activator its actor names him without the second row above, alone or as one of his forms: Hoover Dam's control panel
/// speaks as Mr. House or as Yes Man. That OR group becomes `IsTalkingActivatorActor R == 1`, `R` = `actor_of(quest, X)`,
/// all raw source FormIDs. Returns whether a row changed.
pub fn speak_for_running_quest(rows: &mut [Vec<u8>], actor_of: impl Fn(u32, u32) -> Option<u32>) -> bool {
    let holds = |row: &Vec<u8>, function: u16| {
        row.len() == LEGACY_CTDA_LEN && read_u16(row, 8) == function && row[0] & 0xE0 == 0 && row[4..8] == 1.0_f32.to_le_bytes() && read_u32(row, 20) == 0
    };
    if rows.iter().any(|row| row.len() == LEGACY_CTDA_LEN && read_u16(row, 8) == IS_ACTOR_TALKING_THROUGH_ACTIVATOR) {
        return false;
    }
    let quests: Vec<u32> = rows.iter().filter(|row| holds(row, GET_QUEST_RUNNING)).map(|row| read_u32(row, 12)).collect();
    let mut changed = false;
    for group in rows.split_inclusive_mut(|row| row.first().is_none_or(|flags| flags & 0x01 == 0)) {
        let actor = quests.iter().find_map(|&quest| group.iter().find_map(|row| actor_of(quest, read_u32(row.get(..LEGACY_CTDA_LEN)?, 12))));
        let Some(actor) = actor.filter(|_| group.iter().all(|row| holds(row, GET_IS_ID))) else { continue };
        for row in group {
            row[0] &= !0x01;
            row[8..10].copy_from_slice(&IS_TALKING_ACTIVATOR_ACTOR.to_le_bytes());
            row[12..16].copy_from_slice(&actor.to_le_bytes());
        }
        changed = true;
    }
    changed
}

/// On a null form (vestigial FO3 rows FNV kept with the form cleared) the engine reads 0 and FO4 rejects a null
/// parameter, so the row folds to 0.
const NULL_FORM_IS_ZERO_FUNCTIONS: &[u16] = &[56, 58, 59, 67, 71, 84, 427, 546];

/// GetIsUsedItemEquipType takes the legacy equip-type enum; FO4's takes an EQUP and its consumables carry none.
const GET_IS_USED_ITEM_EQUIP_TYPE: u16 = 480;

/// GetActorFactionPlayerEnemy (0/1) is the speaker's faction reaction toward the player being Enemy. FO4's reaction also
/// reads Ally and Friend, so the row becomes GetFactionRelation(PlayerRef) `== 1` (or `!= 1`), never a comparison against 0.
const GET_ACTOR_FACTION_PLAYER_ENEMY: u16 = 460;
const FNV_GET_FACTION_RELATION: u16 = 450;
const FACTION_RELATION_ENEMY: f32 = 1.0;

/// MenuMode (menu id, 0 = any menu): a dialogue condition is judged while the dialogue menu is the open one.
const MENU_MODE: u16 = 36;
const DIALOG_MENU: u32 = 1007;

const HAS_FRIEND_DISPOSITION: u16 = 403;
const HAS_PERK: u16 = 449;
/// xNVSE GetPerkRank, opcode 0x15C3 (CTDA function = opcode - 0x1000).
const GET_PERK_RANK: u16 = 1475;
/// Disposition 62.5 is FO4 relationship rank 1 (Friend) through [`disposition_as_relationship_rank`].
const FRIEND_DISPOSITION: f32 = 62.5;

/// The legacy rows FO4 has no same-index function for but can still express:
/// - [`constant_condition_value`] functions fold to an always-true / always-false row;
/// - GetPCIsClass / GetPCIsRace / GetPCIsSex / GetPCInFaction become GetIsClass / GetIsRace / GetIsSex / GetInFaction
///   run on the player (the GECK functions ignore their run-on reference);
/// - HasFriendDisposition (0/1) becomes GetDisposition toward the player at the Friend threshold, which translates to
///   FO4 GetRelationshipRank >= 1 / < 1.
///
/// `Err(function)`: a constant compared against a global, which cannot fold at convert time.
pub fn prelower_row(row: &mut [u8]) -> Result<Prelowered, u16> {
    // FO3/FNV flag 0x02 is "Run On Target" (the old 20-byte rows have no run-on field); on FO4 it is "Use Aliases",
    // which reads an actor parameter as a quest alias. 0x08/0x10 are undefined there (FO4: packdata, swap).
    if row[0] & 0x02 != 0 && read_u32(row, 20) == 0 {
        row[20..24].copy_from_slice(&1_u32.to_le_bytes());
    }
    row[0] &= !(0x02 | 0x08 | 0x10);
    let flags = row[0];
    let function = read_u16(row, 8);
    let value = f32::from_le_bytes(row[4..8].try_into().unwrap());
    let truth = |at: f32| if flags & 0x04 != 0 { None } else { compare_condition(flags >> 5, at, value) };
    if let Some(constant) = constant_condition_value(function) {
        return truth(constant).map(|holds| Prelowered::Fo4(constant_row(flags, holds))).ok_or(function);
    }
    if function == GET_IS_USED_ITEM_EQUIP_TYPE
        && let Some(keyword) = used_item_object_type_keyword(read_u32(row, 12))
    {
        if flags & 0x04 != 0 {
            return Err(function);
        }
        // Vanilla's used-item keyword test (PartyBoy02): EPMagic_SpellHasKeyword on the subject, comparison kept.
        let mut fo4 = [0_u8; FO4_CTDA_LEN];
        fo4[..8].copy_from_slice(&row[..8]);
        fo4[8..10].copy_from_slice(&FO4_EP_MAGIC_SPELL_HAS_KEYWORD.to_le_bytes());
        fo4[28..32].copy_from_slice(&(-1_i32).to_le_bytes());
        return Ok(Prelowered::Fo4Keyword { row: fo4, keyword });
    }
    // FO4's GetIsCreatureType always reads 0 (Script::GetIsCreatureTypeConditionFunction): HasKeyword on the same
    // subject. A row compared to a global or run on a named reference keeps the stub (the vanilla masters have none).
    if function == GET_IS_CREATURE_TYPE
        && flags & 0x04 == 0
        && let Some(keyword) = creature_type_keyword(read_u32(row, 12))
        && let run_on @ (0 | 1 | 3 | 4) = read_u32(row, 20)
    {
        let mut fo4 = [0_u8; FO4_CTDA_LEN];
        fo4[..8].copy_from_slice(&row[..8]);
        fo4[8..10].copy_from_slice(&FO4_HAS_KEYWORD.to_le_bytes());
        fo4[20..24].copy_from_slice(&run_on.to_le_bytes());
        fo4[28..32].copy_from_slice(&(-1_i32).to_le_bytes());
        return Ok(Prelowered::Fo4Keyword { row: fo4, keyword });
    }
    if function == GET_WEAPON_ANIM_TYPE
        && flags & 0x04 == 0
        && let Some(test) = weapon_anim_test(flags >> 5, value)
        && let run_on @ (0 | 1 | 3 | 4) = read_u32(row, 20)
    {
        let mut fo4 = [0_u8; FO4_CTDA_LEN];
        fo4[0] = flags;
        fo4[20..24].copy_from_slice(&run_on.to_le_bytes());
        fo4[28..32].copy_from_slice(&(-1_i32).to_le_bytes());
        return Ok(match test {
            WeaponAnimTest::Type(value) => {
                fo4[4..8].copy_from_slice(&value.to_le_bytes());
                fo4[8..10].copy_from_slice(&GET_WEAPON_ANIM_TYPE.to_le_bytes());
                Prelowered::Fo4(fo4)
            }
            WeaponAnimTest::Keyword(keyword) => {
                fo4[4..8].copy_from_slice(&1.0_f32.to_le_bytes());
                fo4[8..10].copy_from_slice(&FO4_WORN_HAS_KEYWORD.to_le_bytes());
                Prelowered::Fo4Keyword { row: fo4, keyword }
            }
        });
    }
    // FO4's GetIsCreature is the same stub: a creature is an actor without the NPC keyword.
    if function == GET_IS_CREATURE
        && let (Some(for_people), Some(for_creatures)) = (truth(0.0), truth(1.0))
        && let run_on @ (0 | 1 | 3 | 4) = read_u32(row, 20)
    {
        if for_people == for_creatures {
            return Ok(Prelowered::Fo4(constant_row(flags, for_people)));
        }
        let mut fo4 = [0_u8; FO4_CTDA_LEN];
        fo4[0] = flags & 0x01;
        fo4[4..8].copy_from_slice(&f32::from(u8::from(for_people)).to_le_bytes());
        fo4[8..10].copy_from_slice(&FO4_HAS_KEYWORD.to_le_bytes());
        fo4[20..24].copy_from_slice(&run_on.to_le_bytes());
        fo4[28..32].copy_from_slice(&(-1_i32).to_le_bytes());
        return Ok(Prelowered::Fo4Keyword { row: fo4, keyword: ACTOR_TYPE_NPC });
    }
    if NULL_FORM_IS_ZERO_FUNCTIONS.contains(&function) && read_u32(row, 12) == 0
        && let Some(holds) = truth(0.0)
    {
        return Ok(Prelowered::Fo4(constant_row(flags, holds)));
    }
    if function == MENU_MODE {
        let in_dialogue = matches!(read_u32(row, 12), 0 | DIALOG_MENU);
        return truth(if in_dialogue { 1.0 } else { 0.0 }).map(|holds| Prelowered::Fo4(constant_row(flags, holds))).ok_or(function);
    }
    match function {
        129..=132 => {
            row[8..10].copy_from_slice(&(function - 61).to_le_bytes());
            row[20..28].fill(0);
            Ok(Prelowered::Legacy { run_on_player: true, param1_player: false })
        }
        HAS_FRIEND_DISPOSITION => {
            let (friend, other) = (truth(1.0).ok_or(function)?, truth(0.0).ok_or(function)?);
            if friend == other {
                return Ok(Prelowered::Fo4(constant_row(flags, friend)));
            }
            row[0] = (if friend { 3 } else { 4 }) << 5 | flags & 0x01;
            row[4..8].copy_from_slice(&FRIEND_DISPOSITION.to_le_bytes());
            row[8..10].copy_from_slice(&GET_DISPOSITION.to_le_bytes());
            row[12..16].fill(0);
            Ok(Prelowered::Legacy { run_on_player: false, param1_player: true })
        }
        GET_ACTOR_FACTION_PLAYER_ENEMY => {
            let (enemy, other) = (truth(1.0).ok_or(function)?, truth(0.0).ok_or(function)?);
            if enemy == other {
                return Ok(Prelowered::Fo4(constant_row(flags, enemy)));
            }
            row[0] = (if enemy { 0 } else { 1 }) << 5 | flags & 0x01;
            row[4..8].copy_from_slice(&FACTION_RELATION_ENEMY.to_le_bytes());
            row[8..10].copy_from_slice(&FNV_GET_FACTION_RELATION.to_le_bytes());
            row[12..20].fill(0);
            Ok(Prelowered::Legacy { run_on_player: false, param1_player: true })
        }
        GET_PERK_RANK => {
            // A rank test that only tells 0 from any rank (Long 15's `GetPerkRank WildWasteland PlayerRef > 0`) is HasPerk.
            // shortcut: ranks above 10 are not compared; a test between two ranks stays unsupported.
            let (none, ranked) = (truth(0.0).ok_or(function)?, truth(1.0).ok_or(function)?);
            if (2..=10).any(|rank| truth(rank as f32) != Some(ranked)) {
                return Err(function);
            }
            if none == ranked {
                return Ok(Prelowered::Fo4(constant_row(flags, none)));
            }
            // xNVSE reads the actor parameter, else the calling reference.
            let actor = read_u32(row, 16);
            row[0] = flags & 0x01;
            row[4..8].copy_from_slice(&(if ranked { 1.0_f32 } else { 0.0 }).to_le_bytes());
            row[8..10].copy_from_slice(&HAS_PERK.to_le_bytes());
            row[16..20].fill(0);
            let run_on_player = actor & 0x00FF_FFFF == FO4_PLAYER_REF;
            if actor != 0 && !run_on_player {
                row[20..24].copy_from_slice(&2_u32.to_le_bytes());
                row[24..28].copy_from_slice(&actor.to_le_bytes());
            }
            Ok(Prelowered::Legacy { run_on_player, param1_player: false })
        }
        _ => Ok(Prelowered::Legacy { run_on_player: false, param1_player: false }),
    }
}

pub const FO4_PLAYER_REF: u32 = 0x14;
/// The converted records of a FNV REPU, by slot: eight AVIFs and one FLST, each with a converter key of its own.
pub const REPUTATION_SLOTS: [&str; 9] = ["fame", "infamy", "threshold_mixed", "threshold_good", "threshold_bad", "max", "fame_pct", "infamy_pct", "crime_factions"];
pub const REPUTATION_FAME: usize = 0;
pub const REPUTATION_INFAMY: usize = 1;
pub const REPUTATION_THRESHOLD_MIXED: usize = 2;
pub const REPUTATION_MAX: usize = 5;
pub const REPUTATION_FAME_PCT: usize = 6;
pub const REPUTATION_INFAMY_PCT: usize = 7;
pub const REPUTATION_CRIME_FACTIONS: usize = 8;

/// The converter key of a REPU's `slot` record: the seed and every lowering that reads it build the key here.
pub fn reputation_slot_key(plugin: &str, repu_local: u32, slot: usize) -> conv_core::converter_ids::ConverterKey {
    let repu = conv_core::converter_ids::form(plugin, repu_local);
    if slot == REPUTATION_CRIME_FACTIONS {
        conv_core::converter_ids::ConverterKey::new("FLST.reputation", repu)
    } else {
        conv_core::converter_ids::ConverterKey::new("AVIF.reputation", format_args!("{repu}|{}", REPUTATION_SLOTS[slot]))
    }
}

/// The synthetic source plugin a REPU's `slot` record is mapped from (the REPU itself for the fame slot), so a
/// world that only holds the run's mapping table finds the slot by name.
pub fn reputation_slot_source_plugin(repu_plugin: &str, slot: usize) -> String {
    format!("__b21_reputation_{}__:{repu_plugin}", REPUTATION_SLOTS[slot])
}

/// A reputation or karma row as GetValue on an actor value: `slot` is the REPU record parameter 1 names,
/// `player` when the value lives on the player whatever the source row ran on.
struct Standing {
    slot: Option<usize>,
    player: bool,
    /// A Fallout4.esm built-in AVIF instead of a remapped parameter 1.
    fo4: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyActorValue {
    Fo4(u32),
    /// The legacy AVIF record, by its object id in FalloutNV.esm / Fallout3.esm. The AVIF projection keeps that id.
    Source(u32),
}

/// FNV/FO3 actor value index (GetActorValue's parameter) → its FO4 actor value: the Fallout4.esm actor value
/// `conv_rules_legacy`'s MGEF table (`translate::mgef::ACTOR_VALUE_TARGETS`) resolves it to, else the legacy AVIF
/// record as projected (skills, Karma, ...). FO3 has no index 44 or 72+.
pub fn legacy_actor_value(family: LegacyConditionFamily, index: u32) -> Option<LegacyActorValue> {
    if matches!(family, LegacyConditionFamily::Fo3) && (index == 44 || index >= 72) {
        return None;
    }
    // Must agree with the MGEF table's Fallout4.esm rows (conv_rules_legacy checks it). Skills (32..=45) stay on the
    // projected legacy AVIFs B21_LegendsOfTheWasteland's skill system owns, never FO4's engine Sneak etc.
    const FO4: [(u32, u32); 45] = [
        (0, 0x2BC), (1, 0x2BD), (2, 0x2BE), (5, 0x2C2), (6, 0x2C3), (7, 0x2C4), (8, 0x2C5), (9, 0x2C6),
        (10, 0x2C7), (11, 0x2C8), (12, 0x2D5), (13, 0x2DC), (14, 0x2DD), (15, 0x2D7), (16, 0x2D4), (17, 0x2DE),
        (18, 0x2E3), (19, 0x2E4), (20, 0x2EA), (21, 0x2DA), (22, 0x34F), (24, 0x2C9), (25, 0x36C), (26, 0x36D),
        (27, 0x36E), (28, 0x36F), (29, 0x370), (30, 0x371), (31, 0x372), (47, 0x2F2), (48, 0x2F3), (49, 0x2F3), (50, 0x2F4), (52, 0x2E5), (53, 0x2F6),
        (54, 0x2E1), (55, 0x2ED), (56, 0x2DF), (57, 0x2C1), (58, 0x2E6), (59, 0x2E7), (60, 0x2EB), (72, 0x2F8),
        (73, 0x868), (74, 0x855),
    ];
    if let Some((_, local)) = FO4.iter().find(|(legacy, _)| *legacy == index) {
        return Some(LegacyActorValue::Fo4(*local));
    }
    match index {
        62..=71 => Some(LegacyActorValue::Fo4(0x301 + index - 62)),
        75 => Some(LegacyActorValue::Fo4(0x828)),
        _ => legacy_actor_value_record(index).map(LegacyActorValue::Source),
    }
}

/// The FalloutNV.esm / Fallout3.esm AVIF object id of an actor value index (GECK blocks: Aggression..Mood, SPECIAL,
/// derived stats, skills, then the rest).
pub fn legacy_actor_value_record(index: u32) -> Option<u32> {
    Some(match index {
        0..=4 => 0x514 + index,
        5..=11 => 0x3E8 + index - 5,
        12..=31 => 0x44C + index - 12,
        32..=45 => 0x4B0 + index - 32,
        46..=76 => 0x5DC + index - 46,
        _ => return None,
    })
}

/// GetReputation / GetReputationThreshold read the REPU's actor-value block (B21_LegendsOfTheWasteland keeps it),
/// and GetActorValue / GetBaseActorValue read [`legacy_actor_value`]; `row` becomes a GetActorValue row on
/// that block's base form. Other rows are left alone.
fn standing_value(row: &mut [u8], family: LegacyConditionFamily) -> Result<Option<Standing>, ConditionNormalizeError> {
    let function = read_u16(row, 8);
    let selector = read_u32(row, 16);
    let standing = match function {
        // The Fame/Infamy argument is a flag: any nonzero selector reads fame (three FNV rows pass 2).
        GET_REPUTATION => Standing { slot: Some(if selector != 0 { REPUTATION_FAME } else { REPUTATION_INFAMY }), player: true, fo4: None },
        GET_REPUTATION_PCT => Standing { slot: Some(if selector != 0 { REPUTATION_FAME_PCT } else { REPUTATION_INFAMY_PCT }), player: true, fo4: None },
        // Axis 3 is undocumented. Benny's two first greetings test 1, 2 and 3 together, one for "any", one for "none": 3 is the axis left.
        GET_REPUTATION_THRESHOLD if selector <= 3 => Standing { slot: Some(REPUTATION_THRESHOLD_MIXED + (selector % 3) as usize), player: true, fo4: None },
        GET_REPUTATION_THRESHOLD => return Err(ConditionNormalizeError::UnsupportedFunction { source: function }),
        GET_ACTOR_VALUE | GET_BASE_ACTOR_VALUE | GET_PERMANENT_ACTOR_VALUE | IS_WEAPON_SKILL_TYPE => {
            // The parameter is an actor value index, not a FormID; an index past 76 fails closed.
            let index = read_u32(row, 12);
            return match legacy_actor_value(family, index) {
                Some(LegacyActorValue::Fo4(local)) => Ok(Some(Standing { slot: None, player: false, fo4: Some(local) })),
                Some(LegacyActorValue::Source(local)) => {
                    row[12..16].copy_from_slice(&local.to_le_bytes());
                    Ok(Some(Standing { slot: None, player: false, fo4: None }))
                }
                None => Err(ConditionNormalizeError::UnmappedRequiredReference { field: "condition_parameter_1", source_raw: index }),
            };
        }
        _ => return Ok(None),
    };
    row[8..10].copy_from_slice(&GET_ACTOR_VALUE.to_le_bytes());
    row[16..20].fill(0);
    // The value is the player's: the source row's run-on reference is not needed.
    row[20..28].fill(0);
    Ok(Some(standing))
}

pub fn legacy_condition_reference_slots(
    value: &FieldValue,
    family: LegacyConditionFamily,
) -> Result<Vec<LegacyConditionReferenceSlot>, ConditionNormalizeError> {
    let FieldValue::Bytes(bytes) = value else {
        return Err(ConditionNormalizeError::MalformedRow);
    };
    if !matches!(bytes.len(), LEGACY_OLD_CTDA_LEN | LEGACY_CTDA_LEN) {
        return Err(ConditionNormalizeError::MalformedRow);
    }

    let source_function = read_u16(bytes, 8);
    let (param1, param2) = condition_formid_functions(family);
    let mut slots = Vec::with_capacity(4);
    if bytes[0] & 0x04 != 0 {
        slots.push(condition_reference_slot(
            bytes,
            4,
            "condition_comparison_global",
        ));
    }
    if param1.binary_search(&source_function).is_ok() {
        slots.push(condition_reference_slot(bytes, 12, "condition_parameter_1"));
    }
    if param2.binary_search(&source_function).is_ok() {
        slots.push(condition_reference_slot(bytes, 16, "condition_parameter_2"));
    }
    if bytes.len() == LEGACY_CTDA_LEN && read_u32(bytes, 20) == 2 {
        slots.push(condition_reference_slot(
            bytes,
            24,
            "condition_run_on_reference",
        ));
    }
    Ok(slots)
}

fn condition_reference_slot(
    bytes: &[u8],
    offset: usize,
    field: &'static str,
) -> LegacyConditionReferenceSlot {
    LegacyConditionReferenceSlot {
        field,
        offset,
        source_raw: read_u32(bytes, offset),
    }
}

fn remap_required_raw(
    bytes: &mut [u8],
    offset: usize,
    field: &'static str,
    mapper: &mut FormKeyMapper<'_>,
    report: &mut ConditionNormalizeReport,
) -> Result<(), ConditionNormalizeError> {
    let source_raw = read_u32(bytes, offset);
    if source_raw == 0 {
        report.references.push(ConditionReferenceDecision {
            field,
            outcome: ConditionReferenceOutcome::SourceNull,
        });
        return Ok(());
    }
    // The base game's PlayerRef is engine-owned: FO4's is Fallout4.esm 000014, never a converted record.
    if source_raw & 0x00FF_FFFF == FO4_PLAYER_REF {
        let raw = mapper.raw_formid_for_named_target(FO4_MASTER, FO4_PLAYER_REF).ok_or(ConditionNormalizeError::UnmappedRequiredReference { field, source_raw })?;
        bytes[offset..offset + 4].copy_from_slice(&raw.to_le_bytes());
        report.references.push(ConditionReferenceDecision { field, outcome: ConditionReferenceOutcome::MappedRaw { source_raw, target_raw: raw } });
        return Ok(());
    }
    if mapper.rewrite_raw_formid_at(bytes, offset).is_none() {
        return Err(ConditionNormalizeError::UnmappedRequiredReference { field, source_raw });
    }
    report.references.push(ConditionReferenceDecision {
        field,
        outcome: ConditionReferenceOutcome::MappedRaw {
            source_raw,
            target_raw: read_u32(bytes, offset),
        },
    });
    Ok(())
}

pub const GET_DISPOSITION: u16 = 76;
pub const FO4_GET_RELATIONSHIP_RANK: u16 = 403;

/// FO4 has no disposition. A legacy disposition (0..100, 50 = neutral) compares as FO4's
/// relationship rank (-4..4, 0 = acquaintance) at 12.5 points per rank. A global comparison value
/// cannot be rescaled, so that condition stays unsupported.
pub fn disposition_as_relationship_rank(row: &[u8]) -> Option<f32> {
    if row[0] & 0x04 != 0 {
        return None;
    }
    let disposition = f32::from_le_bytes(row[4..8].try_into().unwrap());
    Some(((disposition - 50.0) / 12.5).round().clamp(-4.0, 4.0))
}

pub fn condition_formid_functions(family: LegacyConditionFamily) -> (&'static [u16], &'static [u16]) {
    match family {
        LegacyConditionFamily::Fnv => (FNV_PARAM1_FORMID_FUNCTIONS, FNV_PARAM2_FORMID_FUNCTIONS),
        LegacyConditionFamily::Fo3 => (FO3_PARAM1_FORMID_FUNCTIONS, FO3_PARAM2_FORMID_FUNCTIONS),
    }
}

fn normalize_run_on(source: u32) -> Option<u32> {
    match source {
        0..=7 => Some(source),
        20 => Some(0),
        _ => None,
    }
}

pub fn translate_condition_function(family: LegacyConditionFamily, source: u16) -> Option<u16> {
    // PlayerInRegion is FNV only.
    if DROPPED_FUNCTIONS.binary_search(&source).is_ok()
        || matches!(family, LegacyConditionFamily::Fo3) && source == 612
    {
        return None;
    }
    Some(match source {
        GET_DISPOSITION => FO4_GET_RELATIONSHIP_RANK,
        GET_HAS_NOTE => 47,
        612 => 117,
        40 => 226,
        101 => 263,
        142 => 623,
        362 => 339,
        391 => 390,
        392 => 391,
        397 => 396,
        398 => 397,
        399 => 398,
        408 => 407,
        409 => 408,
        410 => 409,
        411 => 410,
        415 => 414,
        416 => 415,
        417 => 416,
        427 => 426,
        428 => 427,
        431 => 430,
        433 => 432,
        438 => 437,
        446 => 445,
        449 => 448,
        450 => 449,
        451 => 450,
        454 => 453,
        455 => 454,
        459 => 458,
        464 => 463,
        471 => 470,
        474 => 473,
        478 => 477,
        489 => 488,
        492 => 491,
        495 => 494,
        496 => 495,
        510 => 508,
        515 => 513,
        518 => 515,
        519 => 516,
        520 => 517,
        521 => 518,
        522 => 519,
        523 => 520,
        524 => 521,
        525 => 522,
        526 => 523,
        527 => 524,
        528 => 525,
        531 => 528,
        533 => 530,
        546 => 543,
        550 => 547,
        555 => 552,
        557 => 554,
        558 => 555,
        // JIP LN conditions: CTDA function = opcode - 0x1000 (GetDistance2D 0x22E0, GetDistance3D 0x22E1, ActorHasEffect 0x2321).
        // shortcut: FO4 has no 2D distance, so GetDistance2D reads the 3D one; upgrade with a Fusion condition if a vertical gap matters.
        4832 | 4833 if matches!(family, LegacyConditionFamily::Fnv) => 1,
        4897 if matches!(family, LegacyConditionFamily::Fnv) => HAS_MAGIC_EFFECT,
        // AnhNVSE GetQuestCompletedAlt (opcode 0x3604): GetQuestCompleted.
        9732 if matches!(family, LegacyConditionFamily::Fnv) => 56,
        1030 if matches!(family, LegacyConditionFamily::Fnv) => 14,
        5993 if matches!(family, LegacyConditionFamily::Fnv) => 672,
        6013 if matches!(family, LegacyConditionFamily::Fnv) => 801,
        6204 if matches!(family, LegacyConditionFamily::Fnv) => 329,
        value => value,
    })
    .filter(|&id| conv_core::fo4::condition_function_exists(id))
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formkey_mapper::MapperOptions;
    use crate::ids::FormKey;
    use crate::sym::StringInterner;

    fn scope(bytes: Vec<u8>, companions: &[&[u8]]) -> Vec<FieldEntry> {
        let mut fields = vec![FieldEntry {
            sig: SubrecordSig(*b"CTDA"),
            value: FieldValue::Bytes(SmallVec::from_vec(bytes)),
        }];
        fields.extend(
            companions
                .iter()
                .enumerate()
                .map(|(index, value)| FieldEntry {
                    sig: SubrecordSig(if index == 0 { *b"CIS1" } else { *b"CIS2" }),
                    value: FieldValue::Bytes(SmallVec::from_slice(value)),
                }),
        );
        fields
    }

    fn mapper<'a>(interner: &'a StringInterner) -> FormKeyMapper<'a> {
        FormKeyMapper::new(
            std::iter::empty(),
            MapperOptions {
                output_plugin_name: "Converted.esm".into(),
                source_plugin_name: "FalloutNV.esm".into(),
                target_master_names: vec!["Fallout4.esm".into()],
                ..MapperOptions::default()
            },
            interner,
        )
    }

    #[test]
    fn tables_are_sorted_for_binary_search() {
        for t in [FNV_PARAM1_FORMID_FUNCTIONS, FNV_PARAM2_FORMID_FUNCTIONS, FO3_PARAM1_FORMID_FUNCTIONS, FO3_PARAM2_FORMID_FUNCTIONS, DROPPED_FUNCTIONS] {
            assert!(t.windows(2).all(|w| w[0] < w[1]));
        }
    }

    #[test]
    fn jip_conditions_and_menu_mode_lower() {
        let family = LegacyConditionFamily::Fnv;
        assert_eq!(translate_condition_function(family, 4833), Some(1));
        assert_eq!(translate_condition_function(family, 4832), Some(1));
        assert_eq!(translate_condition_function(family, 4897), Some(214));
        assert_eq!(translate_condition_function(LegacyConditionFamily::Fo3, 4897), None);
        assert_eq!(translate_condition_function(family, 9732), Some(56), "AnhNVSE GetQuestCompletedAlt");
        let mut row = vec![0u8; LEGACY_CTDA_LEN];
        row[8..10].copy_from_slice(&MENU_MODE.to_le_bytes());
        row[12..16].copy_from_slice(&1009u32.to_le_bytes());
        // `MenuMode 1009 == 0` while talking: the pause menu is not open, so the row holds.
        let Ok(Prelowered::Fo4(held)) = prelower_row(&mut row.clone()) else { panic!("MenuMode must fold") };
        assert_eq!((held[0] >> 5, read_u16(&held, 8)), (3, FO4_GET_RANDOM_PERCENT));
        row[12..16].copy_from_slice(&DIALOG_MENU.to_le_bytes());
        let Ok(Prelowered::Fo4(open)) = prelower_row(&mut row) else { panic!("MenuMode must fold") };
        assert_eq!(open[0] >> 5, 4, "`MenuMode 1007 == 0` never holds in a dialogue");

        {
            for family in [LegacyConditionFamily::Fnv, LegacyConditionFamily::Fo3] {
                for blank in [2, 3, 105, 371] {
                    assert_eq!(translate_condition_function(family, blank), None);
                }
                assert_eq!(translate_condition_function(family, 1), Some(1));
                assert_eq!(translate_condition_function(family, 818), None);
            }
        }
    }

    #[test]
    fn scope_remaps_known_function_reference_and_preserves_companions() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        mapper.add_mapping(
            FormKey {
                local: 0x400,
                plugin: interner.intern("FalloutNV.esm"),
            },
            FormKey {
                local: 0x1400,
                plugin: interner.intern("Converted.esm"),
            },
        );
        let mut condition = vec![0; LEGACY_CTDA_LEN];
        condition[8..10].copy_from_slice(&56_u16.to_le_bytes());
        condition[12..16].copy_from_slice(&0x400_u32.to_le_bytes());
        condition[20..24].copy_from_slice(&20_u32.to_le_bytes());
        let input = scope(condition, &[b"one\0", b"two\0"]);

        let (output, report) =
            normalize_legacy_condition_scope(&input, LegacyConditionFamily::Fnv, &mut mapper)
                .unwrap();
        let FieldValue::Bytes(bytes) = &output[0].value else {
            panic!("raw CTDA expected");
        };
        assert_eq!(bytes.len(), FO4_CTDA_LEN);
        assert_eq!(read_u16(bytes, 8), 56);
        assert_eq!(read_u32(bytes, 12), 0x0100_1400);
        assert_eq!(read_u32(bytes, 20), 0);
        assert_eq!(&output[1..], &input[1..]);
        assert!(report.converted);
        assert_eq!(report.references.len(), 1);
    }

    /// The FO3/FNV flag 0x02 is FO4 "Use Aliases" (GenericBrotherhood's GetFactionRankDifference read its actor as quest
    /// alias 0); it becomes run on Target, and the OR and comparison bits stay.
    #[test]
    fn legacy_run_on_target_flag_becomes_the_target_run_on() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        let mut condition = vec![0; LEGACY_CTDA_LEN];
        condition[0] = 0x80 | 0x02 | 0x01;
        condition[8..10].copy_from_slice(&77_u16.to_le_bytes());
        let (output, _) = normalize_legacy_condition_scope(&scope(condition.clone(), &[]), LegacyConditionFamily::Fo3, &mut mapper).unwrap();
        let FieldValue::Bytes(bytes) = &output[0].value else { panic!("raw CTDA expected") };
        assert_eq!(bytes[0], 0x81);
        assert_eq!(read_u32(bytes, 20), 1);

        // A row that already names its run-on keeps it.
        condition[20..24].copy_from_slice(&3_u32.to_le_bytes());
        let (output, _) = normalize_legacy_condition_scope(&scope(condition, &[]), LegacyConditionFamily::Fnv, &mut mapper).unwrap();
        let FieldValue::Bytes(bytes) = &output[0].value else { panic!("raw CTDA expected") };
        assert_eq!((bytes[0], read_u32(bytes, 20)), (0x81, 3));
    }

    #[test]
    fn disposition_compares_as_fo4_relationship_rank() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        let disposition = |value: f32, flags: u8| {
            let mut condition = vec![0; LEGACY_CTDA_LEN];
            condition[0] = flags;
            condition[4..8].copy_from_slice(&value.to_le_bytes());
            condition[8..10].copy_from_slice(&GET_DISPOSITION.to_le_bytes());
            scope(condition, &[])
        };
        for (value, rank) in [(75.0, 2.0), (50.0, 0.0), (0.0, -4.0), (100.0, 4.0)] {
            let (output, _) = normalize_legacy_condition_scope(&disposition(value, 0), LegacyConditionFamily::Fnv, &mut mapper).unwrap();
            let FieldValue::Bytes(bytes) = &output[0].value else { panic!("raw CTDA expected") };
            assert_eq!(read_u16(bytes, 8), FO4_GET_RELATIONSHIP_RANK);
            assert_eq!(f32::from_le_bytes(bytes[4..8].try_into().unwrap()), rank, "{value}");
        }
        assert_eq!(
            normalize_legacy_condition_scope(&disposition(0.0, 0x04), LegacyConditionFamily::Fo3, &mut mapper),
            Err(ConditionNormalizeError::UnsupportedFunction { source: GET_DISPOSITION })
        );
    }

    #[test]
    fn reputation_and_karma_rows_read_the_actor_values_bacup_writes() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        let source = interner.intern("FalloutNV.esm");
        let output = interner.intern("Converted.esm");
        mapper.add_mapping(FormKey { local: 0x457, plugin: source }, FormKey { local: 0x457, plugin: output });
        for slot in 0..REPUTATION_SLOTS.len() {
            let synthetic = FormKey { local: 0x0F43DE, plugin: interner.intern(&format!("slot{slot}")) };
            mapper.allocate_keyed(synthetic, &reputation_slot_key("FalloutNV.esm", 0x0F43DE, slot)).unwrap();
        }
        let slot_raw = |mapper: &FormKeyMapper<'_>, slot: usize| mapper.raw_formid_for_target(mapper.keyed(&reputation_slot_key("FalloutNV.esm", 0x0F43DE, slot)).unwrap()).unwrap();
        let lower = |mapper: &mut FormKeyMapper<'_>, function: u16, param1: u32, param2: u32, run_on: u32| {
            let mut condition = vec![0; LEGACY_CTDA_LEN];
            condition[8..10].copy_from_slice(&function.to_le_bytes());
            condition[12..16].copy_from_slice(&param1.to_le_bytes());
            condition[16..20].copy_from_slice(&param2.to_le_bytes());
            condition[20..24].copy_from_slice(&run_on.to_le_bytes());
            let (output, _) = normalize_legacy_condition_scope(&scope(condition, &[]), LegacyConditionFamily::Fnv, mapper)?;
            let FieldValue::Bytes(bytes) = &output[0].value else { panic!("raw CTDA expected") };
            Ok::<_, ConditionNormalizeError>((read_u16(bytes, 8), read_u32(bytes, 12), read_u32(bytes, 16), read_u32(bytes, 20), read_u32(bytes, 24)))
        };
        // GetReputation RepNVNCR 1 (fame) / 0 (infamy), run on the subject: GetValue on the player.
        let raw = |mapper: &FormKeyMapper<'_>, slot| slot_raw(mapper, slot);
        assert_eq!(lower(&mut mapper, 573, 0x0F43DE, 1, 0), Ok((14, raw(&mapper, REPUTATION_FAME), 0, 2, 0x14)));
        assert_eq!(lower(&mut mapper, 573, 0x0F43DE, 0, 0), Ok((14, raw(&mapper, REPUTATION_INFAMY), 0, 2, 0x14)));
        for axis in 0..4 {
            assert_eq!(lower(&mut mapper, 575, 0x0F43DE, axis, 0), Ok((14, raw(&mapper, REPUTATION_THRESHOLD_MIXED + (axis % 3) as usize), 0, 2, 0x14)));
        }
        assert_eq!(lower(&mut mapper, 575, 0x0F43DE, 4, 0), Err(ConditionNormalizeError::UnsupportedFunction { source: 575 }));
        // GetReputationPct reads the fame / infamy percentage values Legends keeps; GetReputation 2 reads fame.
        assert_eq!(lower(&mut mapper, 574, 0x0F43DE, 1, 0), Ok((14, raw(&mapper, REPUTATION_FAME_PCT), 0, 2, 0x14)));
        assert_eq!(lower(&mut mapper, 574, 0x0F43DE, 0, 0), Ok((14, raw(&mapper, REPUTATION_INFAMY_PCT), 0, 2, 0x14)));
        assert_eq!(lower(&mut mapper, 573, 0x0F43DE, 2, 0), Ok((14, raw(&mapper, REPUTATION_FAME), 0, 2, 0x14)));
        // GetActorValue / GetBaseActorValue Karma keep their subject.
        assert_eq!(lower(&mut mapper, 14, 23, 0, 0), Ok((14, 0x0100_0457, 0, 0, 0)));
        assert_eq!(lower(&mut mapper, 277, 23, 0, 1), Ok((277, 0x0100_0457, 0, 1, 0)));
        // Other indices: FO4's own actor value (Strength, Variable01), else the projected AVIF, else fail closed.
        assert_eq!(lower(&mut mapper, 14, 5, 0, 0), Ok((14, 0x2C2, 0, 0, 0)));
        assert_eq!(lower(&mut mapper, 277, 62, 0, 1), Ok((277, 0x301, 0, 1, 0)));
        let unmapped = |source_raw| Err(ConditionNormalizeError::UnmappedRequiredReference { field: "condition_parameter_1", source_raw });
        assert_eq!(lower(&mut mapper, 14, 32, 0, 0), unmapped(0x4B0));
        mapper.add_mapping(FormKey { local: 0x4B0, plugin: source }, FormKey { local: 0x4B0, plugin: output });
        assert_eq!(lower(&mut mapper, 14, 32, 0, 0), Ok((14, 0x0100_04B0, 0, 0, 0)));
        assert_eq!(lower(&mut mapper, 14, 77, 0, 0), unmapped(77));
        // GetPermanentActorValue (PERK requirements) and IsWeaponSkillType take an actor value index too.
        assert_eq!(lower(&mut mapper, 495, 9, 0, 0), Ok((494, 0x2C6, 0, 0, 0)));
        assert_eq!(lower(&mut mapper, 109, 32, 0, 0), Ok((109, 0x0100_04B0, 0, 0, 0)));
    }

    #[test]
    fn has_note_compares_as_a_held_count() {
        let row = |op: u8, value: f32| {
            let mut row = vec![0; LEGACY_CTDA_LEN];
            row[0] = op << 5 | 0x01;
            row[4..8].copy_from_slice(&value.to_le_bytes());
            row[20..24].copy_from_slice(&2_u32.to_le_bytes());
            row[24..28].copy_from_slice(&0x123_u32.to_le_bytes());
            has_note_as_item_count(&mut row);
            assert_eq!(&row[20..28], &[0; 8]);
            row[0]
        };
        assert_eq!(row(0, 1.0), 3 << 5 | 0x01);
        assert_eq!(row(1, 1.0), 4 << 5 | 0x01);
        assert_eq!(row(0, 0.0), 0x01);
        assert_eq!(row(3, 1.0), 3 << 5 | 0x01);
        assert_eq!(translate_condition_function(LegacyConditionFamily::Fnv, GET_HAS_NOTE), Some(47));
        assert_eq!(translate_condition_function(LegacyConditionFamily::Fnv, 612), Some(117));
        assert_eq!(translate_condition_function(LegacyConditionFamily::Fnv, 421), None);
    }

    #[test]
    fn get_perk_rank_against_zero_lowers_to_has_perk() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        let (source, output) = (interner.intern("FalloutNV.esm"), interner.intern("Converted.esm"));
        mapper.add_mapping(FormKey { local: 0x0ED568, plugin: source }, FormKey { local: 0x0ED568, plugin: output });
        mapper.add_mapping(FormKey { local: 0x1234, plugin: source }, FormKey { local: 0x1234, plugin: output });
        let lower = |mapper: &mut FormKeyMapper<'_>, flags: u8, value: f32, actor: u32| {
            let mut condition = vec![0; LEGACY_CTDA_LEN];
            condition[0] = flags;
            condition[4..8].copy_from_slice(&value.to_le_bytes());
            condition[8..10].copy_from_slice(&GET_PERK_RANK.to_le_bytes());
            condition[12..16].copy_from_slice(&0x0E_D568_u32.to_le_bytes());
            condition[16..20].copy_from_slice(&actor.to_le_bytes());
            let (output, _) = normalize_legacy_condition_scope(&scope(condition, &[]), LegacyConditionFamily::Fnv, mapper)?;
            let FieldValue::Bytes(bytes) = &output[0].value else { panic!("raw CTDA expected") };
            Ok::<_, ConditionNormalizeError>(bytes.to_vec())
        };
        let fields = |row: &[u8]| (row[0], f32::from_le_bytes(row[4..8].try_into().unwrap()), read_u16(row, 8), read_u32(row, 12), read_u32(row, 16), read_u32(row, 20), read_u32(row, 24));
        let has = lower(&mut mapper, 2 << 5, 0.0, FO4_PLAYER_REF).unwrap();
        assert_eq!(fields(&has), (0, 1.0, 448, 0x0100_0000 | 0x0ED568, 0, 2, FO4_PLAYER_REF), "HasPerk WildWasteland == 1 on PlayerRef");
        let lacks = lower(&mut mapper, 0x01, 0.0, 0).unwrap();
        assert_eq!(fields(&lacks), (0x01, 0.0, 448, 0x0100_0000 | 0x0ED568, 0, 0, 0), "== 0 on the subject, OR kept");
        let on_actor = lower(&mut mapper, 3 << 5, 1.0, 0x1234).unwrap();
        assert_eq!((read_u32(&on_actor, 20), read_u32(&on_actor, 24)), (2, 0x0100_1234), "the actor parameter becomes the run-on reference");
        assert_eq!(lower(&mut mapper, 4 << 5, 0.0, 0).unwrap(), constant_row(0, false), "rank < 0 never holds");
        assert_eq!(lower(&mut mapper, 3 << 5, 2.0, 0), Err(ConditionNormalizeError::UnsupportedFunction { source: GET_PERK_RANK }), "rank >= 2 needs the rank");
    }

    #[test]
    fn player_functions_constants_and_friend_disposition_lower() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        let source = interner.intern("FalloutNV.esm");
        mapper.add_mapping(FormKey { local: 0x1234, plugin: source }, FormKey { local: 0x1234, plugin: interner.intern("Converted.esm") });
        let lower = |mapper: &mut FormKeyMapper<'_>, flags: u8, value: f32, function: u16, param1: u32, run_on: u32| {
            let mut condition = vec![0; LEGACY_CTDA_LEN];
            condition[0] = flags;
            condition[4..8].copy_from_slice(&value.to_le_bytes());
            condition[8..10].copy_from_slice(&function.to_le_bytes());
            condition[12..16].copy_from_slice(&param1.to_le_bytes());
            condition[20..24].copy_from_slice(&run_on.to_le_bytes());
            condition[24..28].copy_from_slice(&0x0012_3456_u32.to_le_bytes());
            let (output, _) = normalize_legacy_condition_scope(&scope(condition, &[]), LegacyConditionFamily::Fnv, mapper)?;
            let FieldValue::Bytes(bytes) = &output[0].value else { panic!("raw CTDA expected") };
            Ok::<_, ConditionNormalizeError>(bytes.to_vec())
        };
        // GetPCIsSex Female, run on a reference the GECK ignores: GetIsSex on PlayerRef.
        let sex = lower(&mut mapper, 0, 1.0, 131, 1, 2).unwrap();
        assert_eq!((read_u16(&sex, 8), read_u32(&sex, 12), read_u32(&sex, 20), read_u32(&sex, 24)), (70, 1, 2, FO4_PLAYER_REF));
        // GetPCInFaction: the faction remaps; never FO4 132.
        let faction = lower(&mut mapper, 0, 1.0, 132, 0x1234, 0).unwrap();
        assert_eq!((read_u16(&faction, 8), read_u32(&faction, 12), read_u32(&faction, 20), read_u32(&faction, 24)), (71, 0x0100_1234, 2, FO4_PLAYER_REF));
        // IsHardcore == 1 (OR) never holds; IsHardcore == 0 and IsWin32 == 1 always do; the OR bit stays.
        assert_eq!(lower(&mut mapper, 0x01, 1.0, 586, 0, 0).unwrap(), constant_row(0x01, false));
        assert_eq!(lower(&mut mapper, 0, 0.0, 586, 0, 0).unwrap(), constant_row(0, true));
        assert_eq!(lower(&mut mapper, 0, 1.0, 524, 0, 0).unwrap(), constant_row(0, true));
        assert_eq!(constant_row(0x01, false)[0], 4 << 5 | 1);
        assert_eq!(lower(&mut mapper, 0x04, 0.0, 586, 0, 0), Err(ConditionNormalizeError::UnsupportedFunction { source: 586 }));
        // HasFriendDisposition == 1: the speaker's relationship rank with the player >= Friend; != 1: < Friend.
        let friend = lower(&mut mapper, 0, 1.0, 403, 0, 0).unwrap();
        assert_eq!((friend[0] >> 5, f32::from_le_bytes(friend[4..8].try_into().unwrap()), read_u16(&friend, 8), read_u32(&friend, 12), read_u32(&friend, 20)), (3, 1.0, 403, FO4_PLAYER_REF, 0));
        let not_friend = lower(&mut mapper, 1 << 5, 1.0, 403, 0, 0).unwrap();
        assert_eq!((not_friend[0] >> 5, f32::from_le_bytes(not_friend[4..8].try_into().unwrap())), (4, 1.0));
        assert_eq!(lower(&mut mapper, 3 << 5, 0.0, 403, 0, 0).unwrap(), constant_row(0, true));
        // GetActorFactionPlayerEnemy == 1: GetFactionRelation(PlayerRef) == 1; == 0 reads != 1, since FO4's
        // reaction also covers Ally and Friend.
        let enemy = lower(&mut mapper, 0, 1.0, 460, 0, 1).unwrap();
        assert_eq!((enemy[0] >> 5, f32::from_le_bytes(enemy[4..8].try_into().unwrap()), read_u16(&enemy, 8), read_u32(&enemy, 12), read_u32(&enemy, 20)), (0, 1.0, 449, FO4_PLAYER_REF, 1));
        let not_enemy = lower(&mut mapper, 0x01, 0.0, 460, 0, 0).unwrap();
        assert_eq!((not_enemy[0], f32::from_le_bytes(not_enemy[4..8].try_into().unwrap()), read_u16(&not_enemy, 8)), (1 << 5 | 0x01, 1.0, 449));
        assert_eq!(lower(&mut mapper, 3 << 5, 0.0, 460, 0, 0).unwrap(), constant_row(0, true));
        assert_eq!(lower(&mut mapper, 0x04, 0.0, 460, 0, 0), Err(ConditionNormalizeError::UnsupportedFunction { source: 460 }));
        // Still dropped: no FO4 function and no runtime stand-in at this level.
        for function in [116, 117, 420, 421, 503, 610] {
            assert_eq!(lower(&mut mapper, 0, 1.0, function, 0, 0), Err(ConditionNormalizeError::UnsupportedFunction { source: function }));
        }
    }

    #[test]
    fn player_ref_is_fallout4s_and_null_quest_rows_fold() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        // The source PlayerRef converted (or preserved) as an output record must still read Fallout4.esm's.
        mapper.add_mapping(FormKey { local: 0x14, plugin: interner.intern("FalloutNV.esm") }, FormKey { local: 0x14, plugin: interner.intern("Converted.esm") });
        let lower = |mapper: &mut FormKeyMapper<'_>, flags: u8, function: u16, param1: u32, run_on: u32, reference: u32| {
            let mut condition = vec![0; LEGACY_CTDA_LEN];
            condition[0] = flags;
            condition[4..8].copy_from_slice(&30.0_f32.to_le_bytes());
            condition[8..10].copy_from_slice(&function.to_le_bytes());
            condition[12..16].copy_from_slice(&param1.to_le_bytes());
            condition[20..24].copy_from_slice(&run_on.to_le_bytes());
            condition[24..28].copy_from_slice(&reference.to_le_bytes());
            let (output, _) = normalize_legacy_condition_scope(&scope(condition, &[]), LegacyConditionFamily::Fnv, mapper)?;
            let FieldValue::Bytes(bytes) = &output[0].value else { panic!("raw CTDA expected") };
            Ok::<_, ConditionNormalizeError>(bytes.to_vec())
        };
        let row = lower(&mut mapper, 0, 1, 0x14, 2, 0x14).unwrap();
        assert_eq!((read_u32(&row, 12), read_u32(&row, 20), read_u32(&row, 24)), (FO4_PLAYER_REF, 2, FO4_PLAYER_REF));
        // GetStage <null> >= 30 never holds, GetStage <null> < 30 always does; the OR bit stays.
        assert_eq!(lower(&mut mapper, 3 << 5 | 0x01, 58, 0, 0, 0).unwrap(), constant_row(0x01, false));
        assert_eq!(lower(&mut mapper, 4 << 5, 58, 0, 0, 0).unwrap(), constant_row(0, true));
        // GetDeadCount / GetIsVoiceType / GetQuestCompleted on a null form and IsLastIdlePlayed (no idle converts) read 0.
        for (function, param1) in [(84, 0), (427, 0), (546, 0), (451, 0x1059A8)] {
            assert_eq!(lower(&mut mapper, 3 << 5, function, param1, 0, 0).unwrap(), constant_row(0, false), "{function}");
        }
        // A weapon or armor equip type has no FO4 EQUP to name: unsupported, never a raw enum read as a FormID.
        assert_eq!(lower(&mut mapper, 0, 480, 3, 0, 0), Err(ConditionNormalizeError::UnsupportedFunction { source: 480 }));
        // Consumable equip types test the used item's ObjectType keyword on the subject; the comparison (here != 30,
        // and the OR bit) carries over unchanged.
        for (equip_type, keyword) in [(10, 0x0F4AE7_u32), (11, 0x0F4AEB), (12, 0x055ECC), (13, 0x10C416)] {
            let row = lower(&mut mapper, 1 << 5 | 0x01, 480, equip_type, 0, 0).unwrap();
            assert_eq!(row[0], 1 << 5 | 0x01);
            assert_eq!(f32::from_le_bytes(row[4..8].try_into().unwrap()), 30.0);
            assert_eq!((read_u16(&row, 8), read_u32(&row, 12), read_u32(&row, 20), read_u32(&row, 28)), (693, keyword, 0, u32::MAX));
        }
        assert_eq!(lower(&mut mapper, 0x04, 480, 10, 0, 0), Err(ConditionNormalizeError::UnsupportedFunction { source: 480 }));
        // A global comparison cannot fold: the row lowers as before (here its unmapped global fails it).
        assert!(matches!(lower(&mut mapper, 0x04, 71, 0, 0, 0), Err(ConditionNormalizeError::UnmappedRequiredReference { field: "condition_comparison_global", .. })));
    }

    fn legacy_row(flags: u8, value: f32, function: u16, param1: u32, run_on: u32) -> Vec<u8> {
        let mut row = vec![0; LEGACY_CTDA_LEN];
        row[0] = flags;
        row[4..8].copy_from_slice(&value.to_le_bytes());
        row[8..10].copy_from_slice(&function.to_le_bytes());
        row[12..16].copy_from_slice(&param1.to_le_bytes());
        row[20..24].copy_from_slice(&run_on.to_le_bytes());
        row
    }

    fn lowered(row: Vec<u8>, mapper: &mut FormKeyMapper<'_>) -> Result<Vec<u8>, ConditionNormalizeError> {
        let (output, _) = normalize_legacy_condition_scope(&scope(row, &[]), LegacyConditionFamily::Fo3, mapper)?;
        let FieldValue::Bytes(bytes) = &output[0].value else { panic!("raw CTDA expected") };
        Ok(bytes.to_vec())
    }

    /// FO4's GetIsCreatureType is a stub that reads 0, so super mutant lines (type 4) and robot enchantments (type 6) test
    /// the ActorType keyword instead.
    #[test]
    fn creature_type_rows_test_the_actor_type_keyword() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        for (creature_type, keyword) in [(0, 0x013798), (2, 0x02866C), (4, 0x06D7B6), (5, 0x06B4F2), (6, 0x02CB73)] {
            let row = lowered(legacy_row(0, 1.0, 438, creature_type, 0), &mut mapper).unwrap();
            assert_eq!((row[0], read_u16(&row, 8), read_u32(&row, 12), read_u32(&row, 20), read_u32(&row, 28)), (0, 560, keyword, 0, u32::MAX));
        }
        let robot = lowered(legacy_row(0x01, 0.0, 438, 6, 1), &mut mapper).unwrap();
        assert_eq!((robot[0], &robot[4..8], read_u16(&robot, 8), read_u32(&robot, 20)), (0x01, &0.0_f32.to_le_bytes()[..], 560, 1));
        // Mutated Animal, Abomination and Giant have no FO4 keyword: FO4's own function, as before.
        assert_eq!(read_u16(&lowered(legacy_row(0, 1.0, 438, 3, 0), &mut mapper).unwrap(), 8), 437);
    }

    /// Commando (rifles), Gunslinger (pistols), Super Slam (two-handed, or anything smaller) and Unstoppable Force.
    #[test]
    fn weapon_anim_rows_test_fo4_weapon_types() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        for (flags, value, function, fo4_value, keyword) in [
            (0x01, 5.0, 682, 1.0_f32, 0x04A0A1), (0x01, 6.0, 682, 1.0, 0x04A0A1), (0, 4.0, 682, 1.0, 0x04A0A0),
            (0, 3.0, 682, 1.0, 0x04A0A5), (0x80, 3.0, 108, 5.0, 0), (0xA0, 3.0, 108, 6.0, 0),
        ] {
            let row = lowered(legacy_row(flags, value, 108, 0, 0), &mut mapper).unwrap();
            assert_eq!((row[0], read_u16(&row, 8), &row[4..8], read_u32(&row, 12)), (flags, function, &fo4_value.to_le_bytes()[..], keyword));
        }
    }

    /// Cannibal's "not a creature" row, and the opposite one.
    #[test]
    fn creature_rows_ask_for_the_npc_keyword() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        for (flags, value, npc) in [(0x01, 0.0, 1.0_f32), (0, 1.0, 0.0), (0x20, 0.0, 0.0)] {
            let row = lowered(legacy_row(flags, value, 64, 0, 1), &mut mapper).unwrap();
            assert_eq!((row[0], &row[4..8], read_u16(&row, 8), read_u32(&row, 12), read_u32(&row, 20)), (flags & 0x01, &npc.to_le_bytes()[..], 560, 0x013794, 1));
        }
    }

    /// Tenpenny Tower's intercom (FO3.esm INFO 016ED4): FO4 judges the intercom itself, so the line asks whether it speaks
    /// as ChiefGustavoRef.
    #[test]
    fn talking_activator_lines_ask_the_activator_for_its_actor() {
        let (gustavo, gustavo_ref) = (0x01E379, 0x020680);
        let actor_ref = |base| (base == gustavo).then_some(gustavo_ref);
        let mut rows = vec![legacy_row(0, 1.0, 72, gustavo, 0), legacy_row(0, 1.0, 430, 0, 0)];
        assert!(speak_through_talking_activator(&mut rows, actor_ref));

        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        mapper.add_mapping(FormKey { local: gustavo_ref, plugin: interner.intern("FalloutNV.esm") }, FormKey { local: 0x800, plugin: interner.intern("Converted.esm") });
        let asks = lowered(rows[0].clone(), &mut mapper).unwrap();
        assert_eq!((asks[0], read_u16(&asks, 8), read_u32(&asks, 12), read_u32(&asks, 20)), (0, 370, 0x0100_0800, 0));
        assert_eq!(lowered(rows[1].clone(), &mut mapper).unwrap(), constant_row(0, true));

        // Unchanged: an actor with no single placed reference, an OR group, the face-to-face `== 0` line.
        let source = vec![legacy_row(0, 1.0, 72, 0x123, 0), legacy_row(0, 1.0, 430, 0, 0)];
        let mut unresolved = source.clone();
        assert!(!speak_through_talking_activator(&mut unresolved, actor_ref));
        assert_eq!(unresolved, source);
        assert_eq!(lowered(unresolved[1].clone(), &mut mapper).unwrap(), constant_row(0, false));
        for source in [
            vec![legacy_row(0x01, 1.0, 72, gustavo, 0), legacy_row(0, 1.0, 430, 0, 0)],
            vec![legacy_row(0, 1.0, 72, gustavo, 0), legacy_row(0, 0.0, 430, 0, 0)],
            vec![legacy_row(0, 1.0, 72, gustavo, 1), legacy_row(0, 1.0, 430, 0, 0)],
        ] {
            let mut rows = source.clone();
            assert!(!speak_through_talking_activator(&mut rows, actor_ref));
            assert_eq!(rows, source);
        }
    }

    /// The panel in Hoover Dam's control room (FalloutNV.esm INFO 1554D8 and 15E496).
    #[test]
    fn a_line_said_while_the_quest_runs_that_names_the_activators_actor_asks_the_activator() {
        let (battle, yes_man, mainframe, yes_man_ref) = (0x154233, 0x1164F9, 0x16A21D, 0x1164FA);
        let actor_of = |quest, base| (quest == battle && base == yes_man).then_some(yes_man_ref);
        let mut rows = vec![legacy_row(0x01, 1.0, 72, mainframe, 0), legacy_row(0, 1.0, 72, yes_man, 0), legacy_row(0, 1.0, 56, battle, 0)];
        assert!(speak_for_running_quest(&mut rows, actor_of));
        for row in &rows[..2] {
            assert_eq!((row[0], read_u16(row, 8), read_u32(row, 12)), (0, 370, yes_man_ref));
        }
        assert_eq!(rows[2], legacy_row(0, 1.0, 56, battle, 0));

        for source in [
            vec![legacy_row(0, 1.0, 72, yes_man, 0)],
            vec![legacy_row(0, 1.0, 72, yes_man, 0), legacy_row(0, 0.0, 56, battle, 0)],
            vec![legacy_row(0, 1.0, 72, yes_man, 0), legacy_row(0, 1.0, 56, 0x154234, 0)],
            vec![legacy_row(0, 1.0, 72, yes_man, 0), legacy_row(0, 1.0, 56, battle, 0), legacy_row(0, 0.0, 430, 0, 0)],
        ] {
            let mut rows = source.clone();
            assert!(!speak_for_running_quest(&mut rows, actor_of));
            assert_eq!(rows, source);
        }
    }

    #[test]
    fn invalid_semantics_fail_before_any_companion_can_escape() {
        let interner = StringInterner::new();
        let mut mapper = mapper(&interner);
        let mut unknown_function = vec![0; LEGACY_CTDA_LEN];
        unknown_function[8..10].copy_from_slice(&900_u16.to_le_bytes());
        let input = scope(unknown_function, &[b"must_drop\0"]);
        assert_eq!(
            normalize_legacy_condition_scope(&input, LegacyConditionFamily::Fnv, &mut mapper),
            Err(ConditionNormalizeError::UnsupportedFunction { source: 900 })
        );

        let mut unknown_run_on = vec![0; LEGACY_CTDA_LEN];
        unknown_run_on[8..10].copy_from_slice(&56_u16.to_le_bytes());
        unknown_run_on[12..16].copy_from_slice(&0x400_u32.to_le_bytes());
        unknown_run_on[20..24].copy_from_slice(&99_u32.to_le_bytes());
        let input = scope(unknown_run_on, &[b"must_drop\0"]);
        assert_eq!(
            normalize_legacy_condition_scope(&input, LegacyConditionFamily::Fnv, &mut mapper),
            Err(ConditionNormalizeError::UnsupportedRunOn { source: 99 })
        );
    }

    #[test]
    fn reference_slots_are_family_typed_and_preserve_exact_offsets() {
        let mut condition = vec![0; LEGACY_CTDA_LEN];
        condition[0] = 0x04;
        condition[4..8].copy_from_slice(&0x0000_0100_u32.to_le_bytes());
        condition[8..10].copy_from_slice(&420_u16.to_le_bytes());
        condition[12..16].copy_from_slice(&0x0000_0200_u32.to_le_bytes());
        condition[20..24].copy_from_slice(&2_u32.to_le_bytes());
        condition[24..28].copy_from_slice(&0x0000_0300_u32.to_le_bytes());
        let value = FieldValue::Bytes(condition.into());

        assert_eq!(
            legacy_condition_reference_slots(&value, LegacyConditionFamily::Fnv).unwrap(),
            [
                LegacyConditionReferenceSlot {
                    field: "condition_comparison_global",
                    offset: 4,
                    source_raw: 0x100,
                },
                LegacyConditionReferenceSlot {
                    field: "condition_parameter_1",
                    offset: 12,
                    source_raw: 0x200,
                },
                LegacyConditionReferenceSlot {
                    field: "condition_run_on_reference",
                    offset: 24,
                    source_raw: 0x300,
                },
            ]
        );
        assert_eq!(
            legacy_condition_reference_slots(&value, LegacyConditionFamily::Fo3).unwrap(),
            [
                LegacyConditionReferenceSlot {
                    field: "condition_comparison_global",
                    offset: 4,
                    source_raw: 0x100,
                },
                LegacyConditionReferenceSlot {
                    field: "condition_run_on_reference",
                    offset: 24,
                    source_raw: 0x300,
                },
            ]
        );

        {
            assert_eq!(
                legacy_condition_reference_slots(
                    &FieldValue::Bytes(vec![0; FO4_CTDA_LEN].into()),
                    LegacyConditionFamily::Fnv,
                ),
                Err(ConditionNormalizeError::MalformedRow)
            );
        }

        {
            let mut condition = vec![0; LEGACY_OLD_CTDA_LEN];
            condition[8..10].copy_from_slice(&60_u16.to_le_bytes());
            condition[12..16].copy_from_slice(&0x100_u32.to_le_bytes());
            condition[16..20].copy_from_slice(&0x200_u32.to_le_bytes());

            assert_eq!(
                legacy_condition_reference_slots(
                    &FieldValue::Bytes(condition.into()),
                    LegacyConditionFamily::Fnv,
                )
                .unwrap(),
                [
                    LegacyConditionReferenceSlot {
                        field: "condition_parameter_1",
                        offset: 12,
                        source_raw: 0x100,
                    },
                    LegacyConditionReferenceSlot {
                        field: "condition_parameter_2",
                        offset: 16,
                        source_raw: 0x200,
                    },
                ]
            );
        }
    }

}
