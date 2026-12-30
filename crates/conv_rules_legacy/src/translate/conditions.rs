//! One raw FNV/FO3 `CTDA` (28 bytes) → FO4 (32), its FormID slots through the run's mapper. Shared by the magic-item, PERK
//! and PACK lowerings.

use conv_fnv_scripting::fnv_conditions::{
    self as fnv_conditions, condition_formid_functions, disposition_as_relationship_rank, has_note_as_item_count, legacy_actor_value, prelower_row, LegacyActorValue,
    LegacyConditionFamily, Prelowered, GET_DISPOSITION, GET_HAS_NOTE,
};
use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::Cand;
use conv_translate::site::FormKey;

use super::fields::{edit, Entry};
use super::mgef::{u16_at, u32_at};
use super::serial::{Diag, Normalized};
use super::Family;

pub const LEGACY_CTDA_LEN: usize = 28;
pub const LEGACY_OLD_CTDA_LEN: usize = 20;
pub const FO4_CTDA_LEN: usize = 32;

/// TES4 condition indices whose FO3/FNV index and parameter layout are the same. Checked against the compiled `SCDA` opcodes
/// of Oblivion.esm and FalloutNV.esm and, for indices no script calls, the Skyrim/FO4 intersection.
pub const TES4_SHARED_FUNCTIONS: &[(u16, &str)] = &[
    (1, "GetDistance"), (5, "GetLocked"), (18, "GetCurrentTime"), (27, "GetLineOfSight"), (32, "GetInSameCell"), (35, "GetDisabled"),
    (39, "GetDisease"), (41, "GetClothingValue"), (42, "SameFaction"), (43, "SameRace"), (44, "SameSex"),
    (45, "GetDetected"), (46, "GetDead"), (47, "GetItemCount"), (48, "GetGold"), (49, "GetSleeping"),
    (50, "GetTalkedToPC"), (56, "GetQuestRunning"), (58, "GetStage"), (59, "GetStageDone"),
    (60, "GetFactionRankDifference"), (61, "GetAlarmed"), (62, "IsRaining"), (63, "GetAttacked"),
    (64, "GetIsCreature"), (66, "GetShouldAttack"), (67, "GetInCell"), (68, "GetIsClass"), (69, "GetIsRace"),
    (70, "GetIsSex"), (71, "GetInFaction"), (72, "GetIsID"), (73, "GetFactionRank"), (74, "GetGlobalValue"),
    (75, "IsSnowing"), (76, "GetDisposition"), (77, "GetRandomPercent"), (80, "GetLevel"), (84, "GetDeadCount"),
    (91, "GetIsAlerted"), (101, "IsWeaponOut"), (102, "IsTorchOut"), (122, "GetCrime"), (125, "IsGuard"),
    (127, "HasBeenEaten"), (134, "SameRaceAsPC"), (135, "SameSexAsPC"), (136, "GetIsReference"), (144, "GetTrespassWarningLevel"),
    (145, "IsTrespassing"), (146, "IsInMyOwnedCell"), (150, "IsContinuingPackagePCNear"), (159, "GetSitting"),
    (161, "GetIsCurrentPackage"), (170, "GetDayOfWeek"), (176, "IsPCAMurderer"), (182, "GetEquipped"), (190, "GetAmountSoldStolen"),
    (193, "GetPCExpelled"), (195, "GetPCFactionMurder"), (197, "GetPCFactionSteal"), (223, "IsSpellTarget"),
    (228, "GetIsClassDefault"), (229, "GetClassDefaultMatch"), (230, "GetInCellParam"), (237, "GetIsGhost"),
    (254, "GetIsPlayableRace"), (280, "IsCellOwner"), (286, "IsSneaking"), (288, "GetFriendHit"), (289, "IsInCombat"),
    (300, "IsInInterior"), (310, "GetInWorldspace"), (314, "IsActorAVictim"), (327, "IsRidingHorse"),
    (361, "GetTimeDead"),
];

pub const TES4_RUN_ON_TARGET: u8 = 0x02;

/// A TES4 row (`CTDA` 24 bytes, `CTDT` 20) as the FNV row of the same function, or `None` when FO3/FNV changed that index.
fn tes4_as_fnv_row(row: &mut [u8]) -> Option<()> {
    TES4_SHARED_FUNCTIONS.binary_search_by_key(&u16_at(row, 8), |(id, _)| *id).ok()?;
    // A package row run on the package's target names it here already (`packages::run_target_rows_on`).
    if u32_at(row, 24) == 0 {
        let run_on = u32::from(row[0] & TES4_RUN_ON_TARGET != 0);
        row[20..24].copy_from_slice(&run_on.to_le_bytes());
    }
    row[0] &= !TES4_RUN_ON_TARGET;
    Some(())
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
pub struct ConditionReport {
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
    UnsupportedFunction { source: u16 },
    UnsupportedRunOn { source: u32 },
    UnmappedRequiredReference { field: &'static str, source_raw: u32 },
}

pub fn normalize_condition(bytes: Option<&[u8]>, family: Family, mapper: &Mapper) -> Result<(Vec<u8>, ConditionReport), ConditionNormalizeError> {
    let Some(bytes) = bytes else { return Err(ConditionNormalizeError::MalformedRow) };
    if bytes.len() == FO4_CTDA_LEN {
        return Ok((bytes.to_vec(), ConditionReport { preserved_target: true, ..ConditionReport::default() }));
    }
    if bytes.len() != LEGACY_CTDA_LEN {
        return Err(ConditionNormalizeError::MalformedRow);
    }
    let mut standing_row = bytes.to_vec();
    // TES4 functions FO3 replaced, and the special lowerings `oblivion_scripting::conditions` owns, fail closed.
    let family = if family == Family::Oblivion {
        tes4_as_fnv_row(&mut standing_row).ok_or(ConditionNormalizeError::UnsupportedFunction { source: u16_at(bytes, 8) })?;
        Family::Fnv
    } else {
        family
    };
    let (run_on_player, param1_player) = match prelower_row(&mut standing_row) {
        Ok(Prelowered::Fo4(row)) => {
            return Ok((row.to_vec(), ConditionReport { converted: true, source_function: Some(u16_at(bytes, 8)), ..ConditionReport::default() }));
        }
        Ok(Prelowered::Fo4Keyword { mut row, keyword }) => {
            let options = &mapper.state.options;
            let raw = options.target_masters.first().and_then(|&plugin| options.target_raw(FormKey { plugin, local: keyword }));
            let raw = raw.ok_or(ConditionNormalizeError::UnmappedRequiredReference { field: "condition_parameter_1", source_raw: keyword })?;
            row[12..16].copy_from_slice(&raw.to_le_bytes());
            return Ok((row.to_vec(), ConditionReport { converted: true, source_function: Some(u16_at(bytes, 8)), ..ConditionReport::default() }));
        }
        Ok(Prelowered::Legacy { run_on_player, param1_player }) => (run_on_player, param1_player),
        Err(source) => return Err(ConditionNormalizeError::UnsupportedFunction { source }),
    };
    let standing = standing_value(&mut standing_row, family)?;
    let has_note = u16_at(&standing_row, 8) == GET_HAS_NOTE;
    if has_note {
        has_note_as_item_count(&mut standing_row);
    }
    let bytes = standing_row.as_slice();
    let source_function = u16_at(bytes, 8);
    let target_function = translate_condition_function(family, source_function).ok_or(ConditionNormalizeError::UnsupportedFunction { source: source_function })?;
    let source_run_on = u32_at(bytes, 20);
    let target_run_on = match source_run_on {
        0..=7 => source_run_on,
        20 => 0,
        _ => return Err(ConditionNormalizeError::UnsupportedRunOn { source: source_run_on }),
    };
    let mut target = bytes.to_vec();
    target[8..10].copy_from_slice(&target_function.to_le_bytes());
    target[20..24].copy_from_slice(&target_run_on.to_le_bytes());
    if source_function == GET_DISPOSITION {
        let rank = disposition_as_relationship_rank(&target).ok_or(ConditionNormalizeError::UnsupportedFunction { source: source_function })?;
        target[4..8].copy_from_slice(&rank.to_le_bytes());
    }
    let mut report = ConditionReport {
        converted: true,
        source_function: Some(source_function),
        target_function: Some(target_function),
        source_run_on: Some(source_run_on),
        target_run_on: Some(target_run_on),
        ..ConditionReport::default()
    };
    if target[0] & 0x04 != 0 {
        remap_required(&mut target, 4, "condition_comparison_global", mapper, &mut report)?;
    }
    let (param1, param2) = formid_functions(family);
    if param1.binary_search(&source_function).is_ok() {
        remap_required(&mut target, 12, "condition_parameter_1", mapper, &mut report)?;
    }
    if param2.binary_search(&source_function).is_ok() {
        remap_required(&mut target, 16, "condition_parameter_2", mapper, &mut report)?;
    }
    if source_run_on == 2 {
        remap_required(&mut target, 24, "condition_run_on_reference", mapper, &mut report)?;
    }
    if let Some(standing) = standing {
        match standing.fo4 {
            Some(local) => {
                let options = &mapper.state.options;
                let raw = options.target_masters.first().and_then(|&plugin| options.target_raw(FormKey { plugin, local }));
                let raw = raw.ok_or(ConditionNormalizeError::UnmappedRequiredReference { field: "condition_parameter_1", source_raw: local })?;
                target[12..16].copy_from_slice(&raw.to_le_bytes());
            }
            None => match standing.slot {
                Some(slot) => {
                    let source_raw = u32_at(&target, 12);
                    let unmapped = ConditionNormalizeError::UnmappedRequiredReference { field: "condition_parameter_1", source_raw };
                    let options = &mapper.state.options;
                    let repu = options.source_key(source_raw).ok_or_else(|| unmapped.clone())?;
                    let key = super::reputation::slot_key(options.plugin_name(repu.plugin), repu.local, slot);
                    let raw = mapper.state.keyed(&key).and_then(|slot_key| options.target_raw(slot_key)).ok_or(unmapped)?;
                    target[12..16].copy_from_slice(&raw.to_le_bytes());
                    report.references.push(ConditionReferenceDecision { field: "condition_parameter_1", outcome: ConditionReferenceOutcome::MappedRaw { source_raw, target_raw: raw } });
                }
                None => remap_required(&mut target, 12, "condition_parameter_1", mapper, &mut report)?,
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
    Ok((target, report))
}

/// FO4 GetRandomPercent < 0, keeping the source row's OR flag: a condition that does not lower fails closed without changing
/// the rows around it.
pub(crate) fn never_condition(flags: u8) -> [u8; FO4_CTDA_LEN] {
    let mut row = [0_u8; FO4_CTDA_LEN];
    row[0] = 4 << 5 | flags & 0x01;
    row[8..10].copy_from_slice(&77_u16.to_le_bytes());
    row[28..32].copy_from_slice(&(-1_i32).to_le_bytes());
    row
}

/// Records whose raw source `CTDA` rows nothing else lowers; lane A leaves their rows in place for
/// [`normalize_record_conditions`]. GetScriptVariable and GetQuestVariable fail closed here and the conversion upgrades them
/// after scripting. COBJ: FNV RCPE recipes, renamed before pass A.
pub const RECORD_CONDITION_SIGNATURES: &[&[u8; 4]] = &[b"PACK", b"MESG", b"TERM", b"CPTH", b"COBJ"];

pub fn normalize_record_conditions(mapper: &Mapper, c: &mut Cand, family: Family, prefix: &str) -> Normalized {
    let mut diagnostics = Vec::new();
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"CTDA")) {
            let mut raw = e.raw().map(<[u8]>::to_vec);
            if let Some(b) = raw.as_mut().filter(|b| b.len() < LEGACY_CTDA_LEN) {
                b.resize(LEGACY_CTDA_LEN, 0);
            }
            let target = match normalize_condition(raw.as_deref(), family, mapper) {
                Ok((target, _)) => target,
                Err(err) => {
                    diagnostics.push(Diag::new(true, format!("{prefix}:condition_unlowered_fails_closed:{err:?}")));
                    never_condition(raw.as_deref().map_or(0, |b| b[0])).to_vec()
                }
            };
            *e = Entry::bytes(b"CTDA", &target);
        }
    });
    Normalized { diagnostics, ..Normalized::default() }
}

const GET_ACTOR_VALUE: u16 = 14;
const GET_BASE_ACTOR_VALUE: u16 = 277;
const GET_PERMANENT_ACTOR_VALUE: u16 = 495;
const IS_WEAPON_SKILL_TYPE: u16 = 109;
const GET_REPUTATION: u16 = 573;
const GET_REPUTATION_PCT: u16 = 574;
const GET_REPUTATION_THRESHOLD: u16 = 575;
const FO4_PLAYER_REF: u32 = 0x14;

struct Standing {
    /// The REPU record parameter 1 names ([`super::reputation`] slot); `None` for an ordinary reference.
    slot: Option<usize>,
    player: bool,
    fo4: Option<u32>,
}

/// GetReputation / GetReputationThreshold read the REPU's actor-value block ([`super::reputation`]) on the player; `row`
/// becomes a GetActorValue row on the block's base form.
fn standing_value(row: &mut [u8], family: Family) -> Result<Option<Standing>, ConditionNormalizeError> {
    let function = u16_at(row, 8);
    let selector = u32_at(row, 16);
    let standing = match function {
        GET_REPUTATION => Standing { slot: Some(if selector != 0 { super::reputation::FAME } else { super::reputation::INFAMY }), player: true, fo4: None },
        GET_REPUTATION_PCT => Standing { slot: Some(if selector != 0 { super::reputation::FAME_PCT } else { super::reputation::INFAMY_PCT }), player: true, fo4: None },
        // Axis 3 is undocumented. Benny's two first greetings test 1, 2 and 3 together, one for "any", one for "none": 3 is the axis left.
        GET_REPUTATION_THRESHOLD if selector <= 3 => Standing { slot: Some(super::reputation::THRESHOLD_MIXED + (selector % 3) as usize), player: true, fo4: None },
        GET_REPUTATION_THRESHOLD => return Err(ConditionNormalizeError::UnsupportedFunction { source: function }),
        GET_ACTOR_VALUE | GET_BASE_ACTOR_VALUE | GET_PERMANENT_ACTOR_VALUE | IS_WEAPON_SKILL_TYPE => {
            let index = u32_at(row, 12);
            let Some(family) = condition_family(family) else {
                return Err(ConditionNormalizeError::UnsupportedFunction { source: function });
            };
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
    row[20..28].fill(0);
    Ok(Some(standing))
}

/// (field, offset, source raw) of each FormID slot.
pub fn reference_slots(bytes: &[u8], family: Family) -> Option<Vec<(&'static str, usize, u32)>> {
    // 24: TES4's CTDA, which has no run-on reference.
    if !matches!(bytes.len(), LEGACY_OLD_CTDA_LEN | 24 | LEGACY_CTDA_LEN) {
        return None;
    }
    let function = u16_at(bytes, 8);
    let (param1, param2) = formid_functions(family);
    let mut slots = Vec::with_capacity(4);
    if bytes[0] & 0x04 != 0 {
        slots.push(("condition_comparison_global", 4, u32_at(bytes, 4)));
    }
    if param1.binary_search(&function).is_ok() {
        slots.push(("condition_parameter_1", 12, u32_at(bytes, 12)));
    }
    if param2.binary_search(&function).is_ok() {
        slots.push(("condition_parameter_2", 16, u32_at(bytes, 16)));
    }
    if bytes.len() == LEGACY_CTDA_LEN && u32_at(bytes, 20) == 2 {
        slots.push(("condition_run_on_reference", 24, u32_at(bytes, 24)));
    }
    Some(slots)
}

fn remap_required(bytes: &mut [u8], off: usize, field: &'static str, mapper: &Mapper, report: &mut ConditionReport) -> Result<(), ConditionNormalizeError> {
    let source_raw = u32_at(bytes, off);
    if source_raw == 0 {
        report.references.push(ConditionReferenceDecision { field, outcome: ConditionReferenceOutcome::SourceNull });
        return Ok(());
    }
    // The base game's PlayerRef is engine-owned: FO4's is Fallout4.esm 000014, never a converted record.
    if source_raw & 0x00FF_FFFF == FO4_PLAYER_REF {
        let options = &mapper.state.options;
        let raw = options.target_masters.first().and_then(|&plugin| options.target_raw(FormKey { plugin, local: FO4_PLAYER_REF }));
        let raw = raw.ok_or(ConditionNormalizeError::UnmappedRequiredReference { field, source_raw })?;
        bytes[off..off + 4].copy_from_slice(&raw.to_le_bytes());
        report.references.push(ConditionReferenceDecision { field, outcome: ConditionReferenceOutcome::MappedRaw { source_raw, target_raw: raw } });
        return Ok(());
    }
    if mapper.rewrite_raw_formid_at(bytes, off).is_none() {
        return Err(ConditionNormalizeError::UnmappedRequiredReference { field, source_raw });
    }
    report.references.push(ConditionReferenceDecision { field, outcome: ConditionReferenceOutcome::MappedRaw { source_raw, target_raw: u32_at(bytes, off) } });
    Ok(())
}

fn condition_family(family: Family) -> Option<LegacyConditionFamily> {
    match family {
        Family::Fnv => Some(LegacyConditionFamily::Fnv),
        Family::Fo3 => Some(LegacyConditionFamily::Fo3),
        Family::Oblivion => None,
    }
}

fn formid_functions(family: Family) -> (&'static [u16], &'static [u16]) {
    condition_family(family).map_or((&[], &[]), condition_formid_functions)
}

pub fn translate_condition_function(family: Family, source: u16) -> Option<u16> {
    fnv_conditions::translate_condition_function(condition_family(family)?, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reputation_and_karma_rows_read_the_actor_values_bacup_writes() {
        use conv_translate::driver::mapper::{EidIndex, MapperOptions, MapperState};
        let plugin_names = ["FalloutNV.esm", "Fallout4.esm", "Out.esm"].map(String::from).to_vec();
        let options = MapperOptions { source: 0, output: 2, target_masters: vec![1], plugin_names: plugin_names.into(), ..MapperOptions::default() };
        let mut state = MapperState::new(options, std::sync::Arc::new(EidIndex::default()));
        let mut map = rustc_hash::FxHashMap::default();
        map.insert(FormKey { plugin: 0, local: 0x457 }, FormKey { plugin: 2, local: 0x457 });
        let mut mapper = Mapper { state: &mut state, map: &mut map };
        for slot in 0..9 {
            let synthetic = FormKey { plugin: 10 + slot as u16, local: 0x0F43DE };
            mapper.allocate_keyed(synthetic, &super::super::reputation::slot_key("FalloutNV.esm", 0x0F43DE, slot)).unwrap();
        }
        let slot_raw = |slot: usize| 0x0100_0000 | mapper.state.keyed(&super::super::reputation::slot_key("FalloutNV.esm", 0x0F43DE, slot)).unwrap().local;
        let lower = |function: u16, param1: u32, param2: u32| {
            let mut row = vec![0; LEGACY_CTDA_LEN];
            row[8..10].copy_from_slice(&function.to_le_bytes());
            row[12..16].copy_from_slice(&param1.to_le_bytes());
            row[16..20].copy_from_slice(&param2.to_le_bytes());
            normalize_condition(Some(&row), Family::Fnv, &mapper).map(|(t, _)| (u16_at(&t, 8), u32_at(&t, 12), u32_at(&t, 20), u32_at(&t, 24)))
        };
        use super::super::reputation::{FAME, FAME_PCT, INFAMY, THRESHOLD_MIXED};
        assert_eq!(lower(573, 0x0F43DE, 1), Ok((14, slot_raw(FAME), 2, 0x14)));
        assert_eq!(lower(573, 0x0F43DE, 0), Ok((14, slot_raw(INFAMY), 2, 0x14)));
        assert_eq!(lower(575, 0x0F43DE, 1), Ok((14, slot_raw(THRESHOLD_MIXED + 1), 2, 0x14)));
        assert_eq!(lower(574, 0x0F43DE, 1), Ok((14, slot_raw(FAME_PCT), 2, 0x14)));
        assert_ne!(slot_raw(FAME), slot_raw(INFAMY));
        assert_eq!(lower(575, 0x0F43DE, 3), Ok((14, slot_raw(THRESHOLD_MIXED), 2, 0x14)));
        assert_eq!(lower(575, 0x0F43DE, 4), Err(ConditionNormalizeError::UnsupportedFunction { source: 575 }));
        assert_eq!(lower(14, 23, 0), Ok((14, 0x0100_0457, 0, 0)));
        assert_eq!(lower(14, 5, 0), Ok((14, 0x2C2, 0, 0)));
        assert_eq!(lower(495, 9, 0), Ok((494, 0x2C6, 0, 0)));
        // Sneak is a skill: the projected legacy AVIF, not FO4's engine Sneak.
        assert_eq!(lower(14, 42, 0), Err(ConditionNormalizeError::UnmappedRequiredReference { field: "condition_parameter_1", source_raw: 0x4BA }));
        assert_eq!(lower(277, 32, 0), Err(ConditionNormalizeError::UnmappedRequiredReference { field: "condition_parameter_1", source_raw: 0x4B0 }));
        assert_eq!(lower(14, 77, 0), Err(ConditionNormalizeError::UnmappedRequiredReference { field: "condition_parameter_1", source_raw: 77 }));
    }

    #[test]
    fn player_functions_constants_and_disposition_lower_for_records() {
        use conv_translate::driver::mapper::{EidIndex, MapperOptions, MapperState};
        let options = MapperOptions { source: 0, output: 2, target_masters: vec![1], ..MapperOptions::default() };
        let mut state = MapperState::new(options, std::sync::Arc::new(EidIndex::default()));
        let mut map = rustc_hash::FxHashMap::default();
        map.insert(FormKey { plugin: 0, local: 0x3000 }, FormKey { plugin: 2, local: 0x3000 });
        let mapper = Mapper { state: &mut state, map: &mut map };
        let lower = |family: Family, flags: u8, value: f32, function: u16, param1: u32| {
            let mut row = vec![0; LEGACY_CTDA_LEN];
            row[0] = flags;
            row[4..8].copy_from_slice(&value.to_le_bytes());
            row[8..10].copy_from_slice(&function.to_le_bytes());
            row[12..16].copy_from_slice(&param1.to_le_bytes());
            normalize_condition(Some(&row), family, &mapper).map(|(t, _)| t)
        };
        // GetPCIsRace: GetIsRace on PlayerRef (FO4 130 is a different function).
        let race = lower(Family::Fo3, 0, 1.0, 130, 0x3000).unwrap();
        assert_eq!((u16_at(&race, 8), u32_at(&race, 12), u32_at(&race, 20), u32_at(&race, 24)), (69, 0x0100_3000, 2, FO4_PLAYER_REF));
        // IsHardcore in an ALCH/SPEL effect condition: the non-Hardcore value, as a constant row.
        assert_eq!(lower(Family::Fnv, 0, 1.0, 586, 0).unwrap(), conv_fnv_scripting::fnv_conditions::constant_row(0, false).to_vec());
        // GetIsUsedItemEquipType Chems == 1: EPMagic_SpellHasKeyword ObjectTypeChem on the subject.
        let chems = lower(Family::Fnv, 0, 1.0, 480, 10).unwrap();
        assert_eq!((chems[0], u16_at(&chems, 8), u32_at(&chems, 12), u32_at(&chems, 20), chems.len()), (0, 693, 0x0F4AE7, 0, 32));
        // GetDisposition compares as FO4 relationship rank, as the dialogue lowering does.
        let disposition = lower(Family::Fnv, 3 << 5, 75.0, 76, 0).unwrap();
        assert_eq!((u16_at(&disposition, 8), f32::from_le_bytes(disposition[4..8].try_into().unwrap())), (403, 2.0));
        assert_eq!(lower(Family::Oblivion, 0, 1.0, 131, 0), Err(ConditionNormalizeError::UnsupportedFunction { source: 131 }));
    }

    #[test]
    fn source_player_ref_lowers_to_fallout4s_even_when_the_source_maps_it() {
        use conv_translate::driver::mapper::{EidIndex, MapperOptions, MapperState};
        // FalloutNV.esm is both the source and the output name, as in the FNV_FO3 run.
        let options = MapperOptions { source: 0, output: 0, target_masters: vec![1], preserve_source_ids: true, ..MapperOptions::default() };
        let mut state = MapperState::new(options, std::sync::Arc::new(EidIndex::default()));
        let mut map = rustc_hash::FxHashMap::default();
        let mapper = Mapper { state: &mut state, map: &mut map };
        let mut row = vec![0; LEGACY_CTDA_LEN];
        row[8..10].copy_from_slice(&14_u16.to_le_bytes());
        row[12..16].copy_from_slice(&5_u32.to_le_bytes());
        row[20..24].copy_from_slice(&2_u32.to_le_bytes());
        row[24..28].copy_from_slice(&FO4_PLAYER_REF.to_le_bytes());
        let (target, _) = normalize_condition(Some(&row), Family::Fnv, &mapper).unwrap();
        assert_eq!((u32_at(&target, 20), u32_at(&target, 24)), (2, FO4_PLAYER_REF));
    }

    /// PACK SE04SheogorthSit kept its TES4 row raw, so GetQuestRunning SE04Shell (Oblivion.esm 04A755) read as Fallout4.esm
    /// 04A755, a REFR (wrong-type CTDA errors).
    #[test]
    fn tes4_package_rows_lower_through_the_shared_functions() {
        use conv_translate::driver::mapper::{EidIndex, MapperOptions, MapperState};
        // Plugin 0 AltarESPMain.esp (source), 1 Oblivion.esm (its master, and the output's name), 2 Fallout4.esm.
        let options = MapperOptions { source: 0, output: 1, source_masters: vec![1], target_masters: vec![2], preserve_source_ids: true, ..MapperOptions::default() };
        let mut state = MapperState::new(options, std::sync::Arc::new(EidIndex::default()));
        let mut map = rustc_hash::FxHashMap::default();
        let mapper = Mapper { state: &mut state, map: &mut map };
        let mut row = vec![0, 0, 0, 0, 0, 0, 0x80, 0x3F, 0x38, 0, 0, 0, 0x55, 0xA7, 0x04, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        row.resize(LEGACY_CTDA_LEN, 0);
        let (target, _) = normalize_condition(Some(&row), Family::Oblivion, &mapper).unwrap();
        assert_eq!((target.len(), u16_at(&target, 8), u32_at(&target, 12), u32_at(&target, 20)), (FO4_CTDA_LEN, 56, 0x0104_A755, 0));
        row[0] = TES4_RUN_ON_TARGET;
        let (target, _) = normalize_condition(Some(&row), Family::Oblivion, &mapper).unwrap();
        assert_eq!((target[0], u32_at(&target, 20)), (0, 1));
        assert!(TES4_SHARED_FUNCTIONS.windows(2).all(|pair| pair[0].0 < pair[1].0));
    }

    #[test]
    fn condition_actor_values_agree_with_the_mgef_table() {
        use super::super::mgef::{actor_value_target, Av};
        for (family, condition_family) in [(Family::Fnv, LegacyConditionFamily::Fnv), (Family::Fo3, LegacyConditionFamily::Fo3)] {
            for index in 0..=76_u32 {
                let expected = match actor_value_target(family, index as i32) {
                    Av::HardcodedRaw(raw) if index != 23 && !(32..=45).contains(&index) => Some(LegacyActorValue::Fo4(raw & 0x00FF_FFFF)),
                    Av::ExplicitNull | Av::Unsupported if family == Family::Fo3 && (index == 44 || index >= 72) => None,
                    _ => continue,
                };
                assert_eq!(legacy_actor_value(condition_family, index), expected, "{family:?} index {index}");
            }
        }
    }

    #[test]
    fn package_and_message_conditions_lower_row_by_row_or_fail_closed() {
        use conv_core::plugin::Sub;
        use conv_translate::default::Kind;
        use conv_translate::driver::mapper::{EidIndex, MapperOptions, MapperState};
        use conv_translate::rec::TRec;
        let options = MapperOptions { source: 0, output: 2, target_masters: vec![1], ..MapperOptions::default() };
        let mut state = MapperState::new(options, std::sync::Arc::new(EidIndex::default()));
        let mut map = rustc_hash::FxHashMap::default();
        let mapper = Mapper { state: &mut state, map: &mut map };
        let ctda = |flags: u8, function: u16, param1: u32| {
            let mut row = vec![0; LEGACY_CTDA_LEN];
            row[0] = flags;
            row[8..10].copy_from_slice(&function.to_le_bytes());
            row[12..16].copy_from_slice(&param1.to_le_bytes());
            row
        };
        let mut subs = vec![Sub { sig: *b"PSDT", data: vec![0; 12] }];
        subs.extend([ctda(0, 14, 5), ctda(1, 900, 0)].into_iter().map(|data| Sub { sig: *b"CTDA", data }));
        let kinds = vec![Kind::Bytes; subs.len()];
        let key = FormKey { plugin: 0, local: 0x1234 };
        let rec = TRec { sig: *b"PACK", key, flags: 0, version_control: 0, form_version: 15, version2: 0, subs, sites: Vec::new(), warnings: Vec::new() };
        let mut c = Cand::new(key, rec, kinds);
        let out = normalize_record_conditions(&mapper, &mut c, Family::Fnv, "p");
        assert_eq!(out.diagnostics.len(), 1);
        assert!(out.diagnostics[0].warning);
        let rows: Vec<Vec<u8>> = super::super::fields::view(&c).into_iter().filter(|e| e.is(b"CTDA")).map(|e| e.data).collect();
        assert_eq!((rows[0].len(), u32_at(&rows[0], 12)), (FO4_CTDA_LEN, 0x2C2));
        assert_eq!(rows[1], never_condition(1));
        assert_eq!((rows[1][0], u16_at(&rows[1], 8)), (0x81, 77));
    }
}
