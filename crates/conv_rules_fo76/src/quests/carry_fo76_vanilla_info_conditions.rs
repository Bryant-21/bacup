//! Carries FO76's extra conditions on dialogue it inherited from Fallout 4 into Fallout4.esm overrides.
//! SeventySix.esm keeps many FO4 INFOs under their FO4 ids and ANDs rows onto them that silence a stock line
//! in Appalachia (Mr. Handy's "Hello there." `1CD029` is gated off in the Vault 76 chargen locations). The
//! translator maps those INFOs onto Fallout4.esm and drops them, so FO4's ungated line plays.

use conv_core::error::ConversionError;
use conv_codecs::ctda::{Ctda, condition_spans};
use conv_codecs::{Codec, Game};
use regen_taps::read::GroupKey;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::engine::{Report, RuleFactory, RuleReport, RuleSet};
use conv_core::plugin::{Plugin, Rec, Sub};
use conv_core::world::World;

use super::common::{INFO_OPTIONAL_FORMIDS, as_new, drop_null_formids, info_condition_position, sync_condition_counts};

const LSTRING_FIELDS: &[(&[u8; 4], &[u8; 4])] =
    &[(b"QUST", b"FULL"), (b"QUST", b"NNAM"), (b"QUST", b"CNAM"), (b"DIAL", b"FULL"), (b"INFO", b"NAM1"), (b"INFO", b"RNAM")];
use super::{OBJECT_ID, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "carry_fo76_vanilla_info_conditions", build };

const FO4_MASTER: &str = "Fallout4.esm";
const QUEST_CHILDREN: i32 = 10;
const TOPIC_CHILDREN: i32 = 7;
const OR_FLAG: u8 = 0x01;
const USE_GLOBAL: u8 = 0x04;
const USE_ALIASES: u8 = 0x02;
const RUN_ON_REFERENCE: u32 = 2;

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let (source_game, target_game) = (run.source_game, run.target_game);
    Ok((source_game == "fo76" && target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

struct Candidate {
    local: u32,
    topic: u32,
    rows: Vec<Ctda>,
    has_condition_strings: bool,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        // Rows are copied between files, so FO4 must be load index 0 in the target as in Fallout4.esm.
        let (Some(fo4), Some(source)) = (world.masters.first(), world.source.as_ref()) else { return report };
        if !world.target.masters.first().is_some_and(|m| m.eq_ignore_ascii_case(FO4_MASTER)) {
            return report;
        }
        let locals = |sig: &[u8; 4]| -> FxHashSet<u32> { fo4.form_ids(sig).iter().map(|id| id & OBJECT_ID).collect() };
        let (fo4_infos, fo4_topics) = (locals(b"INFO"), locals(b"DIAL"));
        let targets = encoded_targets(world, &source.name);
        let target_has = |raw: u32, sig: &[u8; 4]| world.target_record(raw).is_some_and(|r| r.sig == *sig);
        let own = world.target.own_index() << 24;

        let mut overrides_by_topic: FxHashMap<u32, Vec<Rec>> = FxHashMap::default();
        for candidate in source_candidates(source, &fo4_infos, &fo4_topics) {
            if target_has(own | candidate.local, b"INFO") || target_has(candidate.local, b"INFO") {
                continue;
            }
            let Some(mut info) = fo4.read(candidate.local) else { continue };
            let Some(rows) = added_rows(candidate.local, candidate.rows, candidate.has_condition_strings, &info) else { continue };
            let Some(rows) = rows.into_iter().map(|mut row| encode_row(&mut row, &targets, fo4).then_some(row)).collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let at = info_condition_position(&info);
            info.subs.splice(at..at, rows.into_iter().map(|row| Sub { sig: *b"CTDA", data: row.encode() }));
            sync_condition_counts(&mut info);
            drop_null_formids(&mut info, INFO_OPTIONAL_FORMIDS);
            overrides_by_topic.entry(candidate.topic).or_default().push(info);
        }

        let mut quests = Vec::new();
        let mut topics = Vec::new();
        let mut seen_quests = FxHashSet::default();
        for &topic_local in overrides_by_topic.keys() {
            let Some(topic) = fo4.read(topic_local) else { continue };
            let Some(quest) = topic.first(b"QNAM").filter(|d| d.len() >= 4).map(|d| u32_at(d, 0) & OBJECT_ID).filter(|q| *q != 0) else {
                continue;
            };
            if seen_quests.insert(quest) && !target_has(quest, b"QUST") {
                quests.extend(fo4.read(quest));
            }
            if !target_has(topic_local, b"DIAL") {
                topics.push((quest, topic));
            }
        }

        let (quest_count, topic_count) = (quests.len(), topics.len());
        let mut dial_paths: FxHashMap<u32, Vec<GroupKey>> = FxHashMap::default();
        for quest in quests {
            let quest = as_new(world, quest, LSTRING_FIELDS);
            world.add(quest);
        }
        for (quest, topic) in topics {
            let topic = as_new(world, topic, LSTRING_FIELDS);
            let path = vec![GroupKey { label: *b"QUST", kind: 0 }, GroupKey { label: quest.to_le_bytes(), kind: QUEST_CHILDREN }];
            dial_paths.insert(topic.form_id, path.clone());
            world.add_in_group(topic, path);
        }
        let mut emitted = 0;
        for (topic_local, infos) in overrides_by_topic {
            let Some((dial, mut path)) = dial_path(world, &dial_paths, topic_local) else { continue };
            path.push(GroupKey { label: dial.to_le_bytes(), kind: TOPIC_CHILDREN });
            for info in infos {
                let info = as_new(world, info, LSTRING_FIELDS);
                world.add_in_group(info, path.clone());
                emitted += 1;
            }
        }
        report.rules.push(RuleReport { rule: FACTORY.name, added: emitted + topic_count + quest_count, ..RuleReport::default() });
        report
    }
}

fn source_candidates(source: &Plugin, fo4_infos: &FxHashSet<u32>, fo4_topics: &FxHashSet<u32>) -> Vec<Candidate> {
    let mut out = Vec::new();
    for &info in source.form_ids(b"INFO") {
        let local = info & OBJECT_ID;
        let Some(group) = source.group_path(info).last().filter(|g| g.kind == TOPIC_CHILDREN) else { continue };
        let topic = u32::from_le_bytes(group.label) & OBJECT_ID;
        if !fo4_topics.contains(&topic) || !fo4_infos.contains(&local) {
            continue;
        }
        let Some(rec) = source.read(info) else { continue };
        let subs: Vec<([u8; 4], &[u8])> = rec.subs.iter().map(|s| (s.sig, s.data.as_slice())).collect();
        let spans = condition_spans(&subs, Game::Fo76);
        out.push(Candidate {
            local,
            topic,
            has_condition_strings: spans.iter().any(|s| !s.condition.companions.is_empty()),
            rows: spans.into_iter().filter_map(|s| s.condition.ctda.typed().copied()).collect(),
        });
    }
    out
}

fn row_key(c: &Ctda) -> (u8, u32, u16, u32, u32, u32, u32, i32) {
    (c.type_flags, c.comparison, c.function, c.param1, c.param2, c.run_on, c.reference, c.param3)
}

/// FO76's rows that FO4's INFO lacks, after the translator's function rewrites; `None` when the INFO must be
/// left alone.
fn added_rows(local: u32, mut rows: Vec<Ctda>, has_condition_strings: bool, master: &Rec) -> Option<Vec<Ctda>> {
    rows.iter_mut().for_each(|row| normalize_fo76_row(local, row));
    let master_keys: FxHashSet<_> = master
        .subs
        .iter()
        .filter(|s| s.sig == *b"CTDA")
        .filter_map(|s| Ctda::parse(&s.data, Game::Fo4))
        .map(|c| row_key(&c))
        .collect();
    rows.retain(|row| !master_keys.contains(&row_key(row)));
    let loosens = !rows.is_empty()
        && (has_condition_strings
            || rows.iter().any(|row| row.type_flags & OR_FLAG != 0 || is_fo4_incompatible_function(row.function)));
    (!rows.is_empty() && !loosens).then_some(rows)
}

fn is_fo4_incompatible_function(function: u16) -> bool {
    !conv_core::fo4::condition_function_exists(function)
}

const WAYWARD_PLAYER_GENDER_INFOS: [u32; 4] = [0x56_A169, 0x56_A16A, 0x56_A178, 0x56_A179];
const COMPLETION_COUNT_PROBES: [f32; 6] = [1.0, 2.0, 3.0, 5.0, 10.0, 1.0e9];

/// The translator's FO76 -> FO4 condition-function rewrites that apply to an INFO row
/// (`Fo76Fo4Hook::normalize_fo76_raw_condition_functions`, in its order).
fn normalize_fo76_row(info_local: u32, c: &mut Ctda) {
    // Isela's FO76 `GetIsSex(Target)` branches mean the player.
    if WAYWARD_PLAYER_GENDER_INFOS.contains(&info_local)
        && (c.type_flags, c.unused, c.comparison, c.function, c.unused2) == (0, [0; 3], 1.0f32.to_bits(), 70, [0; 2])
        && c.param1 <= 1
        && (c.param2, c.run_on, c.reference, c.param3) == (0, 1, 0, -1)
    {
        (c.run_on, c.reference) = (RUN_ON_REFERENCE, 0x14);
    }
    if c.function == 828 {
        (c.function, c.param1) = (72, 0x07); // GetIsPlayer -> GetIsID(Player)
    }
    if c.function == 579 {
        c.function = 562; // EditorLocationHasKeyword -> LocationHasKeyword
    }
    if c.function == 857 {
        lower_completion_count(c);
    }
    match c.function {
        10017 => (c.function, c.param1, c.unused2, c.param2) = (560, 0x0079_CCE5, [0; 2], 0),
        10016 => (c.function, c.unused2) = (682, [0; 2]),
        852 if c.param1 == 0x0F => c.function = 47,
        832 => c.function = 58,
        833 | 917 => c.function = 59,
        276 => c.function = 300,
        844 => c.function = 359,
        856 | 876 => c.function = 56,
        _ => {}
    }
}

fn lower_completion_count(c: &mut Ctda) {
    let story_manager_owned = matches!(c.type_flags, 0x00 | 0xA0)
        && c.param1 != 0
        && (c.param2, c.run_on, c.reference, c.param3) == (0, 7, 0, 0x3352)
        && c.comparison_f32() == 0.0
        && c.operator() == 5;
    if story_manager_owned || c.param1 == 0 || c.uses_global() {
        return;
    }
    let (op, comparison) = (c.operator(), c.comparison_f32());
    if op > 5 || !comparison.is_finite() {
        return;
    }
    let matches = |v: f32| match op {
        0 => v == comparison,
        1 => v != comparison,
        2 => v > comparison,
        3 => v >= comparison,
        4 => v < comparison,
        _ => v <= comparison,
    };
    let positive = COMPLETION_COUNT_PROBES.iter().filter(|&&v| matches(v)).count();
    let target = match (matches(0.0), positive) {
        (true, 0) => 0.0f32,
        (false, n) if n > 0 => 1.0,
        _ => return,
    };
    c.function = 543;
    c.type_flags &= 0x1F;
    c.comparison = target.to_bits();
    (c.param2, c.run_on, c.reference, c.param3) = (0, 0, 0, -1);
}

const PARAM1_FORMID_FUNCTIONS: &[u16] = &[
    1, 14, 27, 32, 42, 43, 44, 45, 47, 56, 59, 60, 62, 66, 67, 68, 69, 71, 72, 73, 74, 75, 79, 84, 99, 105, 109, 117, 122, 129, 131,
    132, 136, 142, 148, 149, 152, 161, 162, 163, 172, 180, 181, 182, 193, 195, 197, 199, 214, 223, 228, 230, 246, 248, 250, 258,
    259, 261, 262, 264, 266, 267, 277, 278, 280, 359, 360, 362, 366, 370, 372, 373, 375, 376, 378, 398, 403, 408, 409, 410, 414,
    426, 438, 439, 444, 445, 448, 449, 450, 459, 463, 465, 477, 479, 493, 494, 497, 501, 506, 507, 510, 511, 512, 513, 515, 516,
    517, 518, 522, 523, 524, 525, 533, 534, 535, 543, 550, 552, 560, 561, 562, 563, 565, 566, 567, 577, 579, 584, 591, 592, 595,
    596, 598, 600, 601, 603, 604, 605, 606, 608, 610, 617, 624, 625, 626, 629, 637, 639, 640, 650, 651, 652, 661, 664, 678, 682,
    691, 692, 693, 696, 697, 699, 705, 707, 713, 719, 720, 722, 736, 737, 741, 742, 749, 753, 754, 766, 772, 773, 783, 802, 804,
    806, 807, 808, 809, 810, 832, 833, 834, 835, 836, 840, 841, 844, 845, 849, 852, 853, 854, 856, 857, 858, 859, 863, 865, 869,
    870, 871, 875, 876, 881, 882, 884, 890, 891, 895, 904, 905, 906, 907, 911, 914, 917, 920, 921, 931, 936, 937, 5001, 5004, 8003,
    8005, 8007, 10005, 10007, 10009, 10010, 10011, 10013, 10016, 12002,
];
const PARAM2_FORMID_FUNCTIONS: &[u16] = &[149, 180, 181, 230, 280, 576, 577, 600, 601, 603, 604, 605, 608, 610, 650, 846];
const QUEST_ALIAS_PARAM1_FUNCTIONS: &[u16] = &[181, 360, 566, 567, 598, 600, 601, 604, 605, 608, 610, 626, 907];
const ALIAS_INDEX_PARAM1_FUNCTIONS: &[u16] = &[
    1, 27, 32, 42, 43, 44, 45, 66, 79, 99, 105, 122, 132, 136, 161, 162, 172, 180, 258, 259, 261, 370, 378, 403, 408, 414, 438,
    449, 463, 477, 512, 513, 515, 516, 517, 518, 522, 523, 524, 525, 577, 584, 603, 624, 639, 650, 652, 678, 705, 719, 720, 753,
    754, 772, 773, 802, 804, 806, 807, 808, 809, 810, 835, 836, 863, 920,
];

/// Re-encodes the row's FO76 FormIDs for the target; false when one names a form with no target.
fn encode_row(c: &mut Ctda, targets: &FxHashMap<u32, u32>, fo4: &Plugin) -> bool {
    let encode = |value: &mut u32| {
        if *value == 0 || *value >> 24 != 0 {
            return true;
        }
        if let Some(encoded) = targets.get(value) {
            *value = *encoded;
            return true;
        }
        fo4.owns(*value)
    };
    let function = c.function;
    let source_shaped_get_stage_done = function == 59 && c.param2 == 0;
    let alias_param1 = QUEST_ALIAS_PARAM1_FUNCTIONS.contains(&function)
        || (c.type_flags & USE_ALIASES != 0 && ALIAS_INDEX_PARAM1_FUNCTIONS.contains(&function) && !(function == 161 && c.run_on == 5));
    (c.type_flags & USE_GLOBAL == 0 || encode(&mut c.comparison))
        && (PARAM1_FORMID_FUNCTIONS.binary_search(&function).is_err() || source_shaped_get_stage_done || alias_param1 || encode(&mut c.param1))
        && (PARAM2_FORMID_FUNCTIONS.binary_search(&function).is_err() || encode(&mut c.param2))
        && (c.run_on != RUN_ON_REFERENCE || encode(&mut c.reference))
}

/// Source object id to target FormID for the source plugin's mappings. Only SeventySix.esm's mappings apply,
/// since the rows read here are its FormIDs; the run's synthetic source plugins
/// (`B21_FO76WorkshopSynthetic_*`) collide on 279 object ids.
fn encoded_targets(world: &World, source: &str) -> FxHashMap<u32, u32> {
    let masters = &world.target.masters;
    let mut out = FxHashMap::default();
    for (from, target) in world.mappings().filter(|(from, _)| world.name(*from).eq_ignore_ascii_case(source)) {
        if target.local == 0 {
            out.insert(from.local, 0);
            continue;
        }
        let index = masters.iter().position(|m| m.eq_ignore_ascii_case(world.name(target))).unwrap_or(masters.len());
        if index <= 0xFF && target.local <= OBJECT_ID {
            out.insert(from.local, ((index as u32) << 24) | target.local);
        }
    }
    out
}

/// FormID and group path of the first DIAL with object id `topic` that sits in a quest-children group: one
/// the target already has, else one this rule added (FO4's, so FormID = object id).
fn dial_path(world: &World, added: &FxHashMap<u32, Vec<GroupKey>>, topic: u32) -> Option<(u32, Vec<GroupKey>)> {
    world
        .target
        .form_ids(b"DIAL")
        .iter()
        .filter(|id| *id & OBJECT_ID == topic)
        .map(|id| (*id, world.target.group_path(*id)))
        .find(|(_, path)| path.last().is_some_and(|g| g.kind == QUEST_CHILDREN))
        .map(|(id, path)| (id, path.to_vec()))
        .or_else(|| Some((topic, added.get(&topic)?.clone())))
}
