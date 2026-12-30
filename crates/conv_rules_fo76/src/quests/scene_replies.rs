//! Lets an NPC answer what the player said earlier in a scene. Kept as a player choice, the answers fill a menu
//! without prompts, and the stages they set never come (W05_Daily_Photo's payment).
//!
//! The action becomes ordinary dialogue on one topic. `GetPlayerDialogueInput` still holds the player's last pick when
//! it runs: XDI stores the row of its menu plus 5 (`XDI.dll+11C4B`), and its rows are the player INFOs with a line,
//! counted over the four topics (`XDI.dll+4D60`).
//!
//! shortcut: a pick made in another menu between the two hides the earlier one (W05_MQA_206P_OperationsScene, action
//! 37); keep the pick in a quest variable when a second scene needs it.

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::world::World;
use regen_taps::read::GroupKey;
use rustc_hash::{FxHashMap, FxHashSet};

use super::common::info_condition_position;
use super::{OBJECT_ID, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "answer_earlier_fo76_choices", build };

const TOPIC_CHILDREN: i32 = 7;
const PLAYER_DIALOGUE: u16 = 3;
const PLAYER_SLOTS: [Sig; 4] = [*b"PTOP", *b"NTOP", *b"NETO", *b"QTOP"];
const NPC_SLOTS: [Sig; 4] = [*b"NPOT", *b"NNGT", *b"NNUT", *b"NQUT"];
const GET_PLAYER_DIALOGUE_INPUT: u16 = 231;
const XDI_FIRST_ROW: usize = 5;
const CONDITION_OR: u8 = 1;

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok((run.source_game == "fo76" && run.target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

/// A source player-choice action: its `INAM`, its player topics and the topics beside them.
struct Choice {
    index: u32,
    player: Vec<u32>,
    beside: Vec<u32>,
}

/// An action of a source scene that answers an earlier one: both `INAM`s, and each asked topic with its reply topic.
struct Answer {
    scene: u32,
    asked: u32,
    index: u32,
    pairs: Vec<(u32, u32)>,
}

fn answers(scene: &Rec) -> Vec<Answer> {
    let choices = choices(scene);
    let earlier = |at: usize| choices[..at].iter().rfind(|asked| choices[at].beside.iter().any(|t| asked.player.contains(t)));
    (0..choices.len())
        .filter_map(|at| {
            let Choice { index, player, beside } = &choices[at];
            Some(Answer { scene: scene.form_id, asked: earlier(at)?.index, index: *index, pairs: beside.iter().copied().zip(player.iter().copied()).collect() })
        })
        .collect()
}

fn choices(scene: &Rec) -> Vec<Choice> {
    action_rows(&scene.subs)
        .into_iter()
        .filter_map(|(start, end)| {
            let row = &scene.subs[start..end];
            let topics = |sig: &Sig| row.iter().filter(|s| s.sig == *sig && s.data.len() == 4).map(|s| u32_at(&s.data, 0) & OBJECT_ID).collect::<Vec<u32>>();
            let player = topics(b"ESCS");
            Some(Choice { index: action_index(row)?, beside: topics(b"ESCE"), player }).filter(|c| !c.player.is_empty())
        })
        .collect()
}

/// The span of each action, from its typed `ANAM` to the empty one that closes it.
fn action_rows(subs: &[Sub]) -> Vec<(usize, usize)> {
    let mut rows = Vec::new();
    for (at, sub) in subs.iter().enumerate().filter(|(_, s)| s.sig == *b"ANAM") {
        if sub.data.len() >= 2 {
            rows.push((at, subs.len()));
        } else if let Some(row) = rows.last_mut() {
            row.1 = at;
        }
    }
    rows
}

fn action_index(row: &[Sub]) -> Option<u32> {
    row.iter().find(|s| s.sig == *b"INAM" && s.data.len() == 4).map(|s| u32_at(&s.data, 0))
}

fn player_choice(scene: &Rec, index: u32) -> Option<(usize, usize)> {
    action_rows(&scene.subs).into_iter().find(|&(start, end)| scene.subs[start].data[..2] == PLAYER_DIALOGUE.to_le_bytes() && action_index(&scene.subs[start..end]) == Some(index))
}

fn parent_topic(world: &World, info: u32) -> Option<u32> {
    world.group_path(info).last().filter(|g| g.kind == TOPIC_CHILDREN).map(|g| u32::from_le_bytes(g.label))
}

/// Each topic's INFOs in load order: `PNAM` puts one after the INFO it names, the others go to the end.
fn topic_infos(world: &World) -> FxHashMap<u32, Vec<u32>> {
    let mut topics: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for info in world.target_form_ids(b"INFO") {
        let Some(topic) = parent_topic(world, info) else { continue };
        let after = world.target_record(info).and_then(|r| r.first(b"PNAM").filter(|d| d.len() == 4).map(|d| u32_at(d, 0)));
        let infos = topics.entry(topic).or_default();
        let at = after.and_then(|after| infos.iter().position(|other| *other == after)).map_or(infos.len(), |at| at + 1);
        infos.insert(at, info);
    }
    topics
}

/// The XDI menu row of each player INFO with a line. The others are more answers to a question that has one.
fn menu_rows(world: &World, action: &[Sub], topics: &FxHashMap<u32, Vec<u32>>) -> FxHashMap<u32, usize> {
    let mut rows = FxHashMap::default();
    for slot in PLAYER_SLOTS {
        let Some(topic) = action.iter().find(|s| s.sig == slot && s.data.len() == 4) else { continue };
        for &info in topics.get(&u32_at(&topic.data, 0)).into_iter().flatten() {
            if world.target_record(info).is_some_and(|r| r.first(b"NAM1").is_some() || r.first(b"DNAM").is_some()) {
                rows.insert(info, rows.len());
            }
        }
    }
    rows
}

fn picked(rows: &[usize]) -> Vec<Sub> {
    let condition = |(n, row): (usize, &usize)| {
        let mut data = vec![0; 32];
        data[0] = if n + 1 < rows.len() { CONDITION_OR } else { 0 };
        data[4..8].copy_from_slice(&((XDI_FIRST_ROW + row) as f32).to_le_bytes());
        data[8..10].copy_from_slice(&GET_PLAYER_DIALOGUE_INPUT.to_le_bytes());
        data[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
        Sub { sig: *b"CTDA", data }
    };
    rows.iter().enumerate().map(condition).collect()
}

fn as_dialogue(action: &[Sub], topic: u32) -> Vec<Sub> {
    let mut out: Vec<Sub> = action.iter().filter(|s| !PLAYER_SLOTS.contains(&s.sig) && !NPC_SLOTS.contains(&s.sig) && s.sig != *b"DTGT").cloned().collect();
    out[0].data = 0u16.to_le_bytes().to_vec();
    out.push(Sub { sig: *b"DATA", data: topic.to_le_bytes().to_vec() });
    out.push(Sub { sig: *b"DMAX", data: 10f32.to_le_bytes().to_vec() });
    out.push(Sub { sig: *b"DMIN", data: 1f32.to_le_bytes().to_vec() });
    out
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let Some(source) = world.source.clone() else { return report };
        let answers: Vec<Answer> = source.form_ids(b"SCEN").iter().filter_map(|&raw| source.read(raw)).flat_map(|scene| answers(&scene)).collect();
        if answers.is_empty() {
            return report;
        }
        let mut source_infos: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for &raw in source.form_ids(b"INFO") {
            if let Some(topic) = source.group_path(raw).last().filter(|g| g.kind == TOPIC_CHILDREN) {
                source_infos.entry(u32::from_le_bytes(topic.label) & OBJECT_ID).or_default().push(raw);
            }
        }
        recast(world, answers, &source_infos, &mut report);
        report
    }
}

/// `source_infos`: the INFOs of each source topic.
fn recast(world: &mut World, answers: Vec<Answer>, source_infos: &FxHashMap<u32, Vec<u32>>, report: &mut Report) {
    let topics = topic_infos(world);
    let own = world.target.own_index() << 24;
    let target = |world: &World, raw: u32| world.map_source(world.source_key(raw)).and_then(|key| world.target_raw(key));
    let mut moved: FxHashSet<u32> = FxHashSet::default();
    let mut changed = 0;
    for Answer { scene, asked, index, pairs } in answers {
        let Some(mut rec) = target(world, scene).and_then(|scene| world.target_record(scene)) else { continue };
        let (Some(asked), Some(answer)) = (player_choice(&rec, asked), player_choice(&rec, index)) else { continue };
        let rows = menu_rows(world, &rec.subs[asked.0..asked.1], &topics);
        let row_of = |info: u32| {
            let key = world.source_key(info);
            let split = world.converter_ids().get(&ConverterKey::new("INFO.xdi_player", form(world.name(key), key.local))).map(|entry| own | entry.object_id);
            rows.get(&split.or_else(|| target(world, info))?).copied()
        };
        let mut lines: Vec<(u32, Vec<usize>)> = Vec::new();
        for (question, reply) in &pairs {
            let mut picks: Vec<usize> = source_infos.get(question).into_iter().flatten().filter_map(|&info| row_of(info)).collect();
            picks.sort_unstable();
            picks.dedup();
            lines.extend(source_infos.get(reply).into_iter().flatten().filter_map(|&info| target(world, info)).map(|info| (info, picks.clone())));
        }
        // Some answers have no line at all; as a menu they would wait for a pick that cannot be made.
        let Some(topic) = lines.first().map_or_else(|| target(world, pairs.first()?.1), |(info, _)| parent_topic(world, *info)) else { continue };
        if lines.iter().any(|(info, picks)| picks.is_empty() || moved.contains(info)) {
            report.warn(FACTORY.name, format!("scene {:08X}: action {index} keeps its menu, an answer has no player line", rec.form_id));
            continue;
        }
        answer_in(world, topic, &lines);
        moved.extend(lines.iter().map(|(info, _)| *info));
        let row = as_dialogue(&rec.subs[answer.0..answer.1], topic);
        rec.subs.splice(answer.0..answer.1, row);
        world.commit(vec![rec]);
        changed += 1;
    }
    report.changed(FACTORY.name, changed);
}

/// Puts the lines in `topic`, each under the picks it answers.
fn answer_in(world: &mut World, topic: u32, lines: &[(u32, Vec<usize>)]) {
    let mut counts: FxHashMap<u32, i32> = FxHashMap::default();
    for (info, picks) in lines {
        let Some(mut rec) = world.target_record(*info) else { continue };
        let first = info_condition_position(&rec);
        rec.subs.splice(first..first, picked(picks));
        let Some(parent) = parent_topic(world, *info) else { continue };
        if parent == topic {
            world.commit(vec![rec]);
            continue;
        }
        *counts.entry(parent).or_default() -= 1;
        *counts.entry(topic).or_default() += 1;
        let mut path = world.group_path(*info).to_vec();
        *path.last_mut().unwrap() = GroupKey { label: topic.to_le_bytes(), kind: TOPIC_CHILDREN };
        world.place_in_group(rec, path);
    }
    let mut dials: Vec<Rec> = counts
        .into_iter()
        .filter_map(|(dial, change)| {
            let mut rec = world.target_record(dial)?;
            let count = rec.subs.iter_mut().find(|s| s.sig == *b"TIFC" && s.data.len() == 4)?;
            count.data = u32_at(&count.data, 0).saturating_add_signed(change).to_le_bytes().to_vec();
            Some(rec)
        })
        .collect();
    dials.sort_unstable_by_key(|rec| rec.form_id);
    world.commit(dials);
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::converter_ids::{ConverterIds, RegistryEntry};
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::Plugin;
    use std::sync::Arc;

    const OWN: u32 = 0x0100_0000;
    const SCENE: u32 = 0x55_00DF;

    fn sub(sig: &[u8; 4], data: impl AsRef<[u8]>) -> Sub {
        Sub { sig: *sig, data: data.as_ref().to_vec() }
    }

    fn id(sig: &[u8; 4], value: u32) -> Sub {
        sub(sig, value.to_le_bytes())
    }

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn action(index: u32, topics: Vec<Sub>) -> Vec<Sub> {
        let head = vec![sub(b"ANAM", [3, 0]), id(b"ALID", 1), id(b"INAM", index), id(b"DTGT", 1)];
        head.into_iter().chain(topics).chain([sub(b"ANAM", [])]).collect()
    }

    /// Questions 0x10 (two prompts) and 0x11, answered in the next action by 0x30 and 0x31.
    #[test]
    fn a_later_action_answers_the_pick_of_an_earlier_one() {
        let source_action = |index, pairs: [(u32, u32); 2]| action(index, pairs.iter().flat_map(|(beside, player)| [id(b"ESCE", *beside), id(b"ESCS", *player)]).collect());
        let source_scene = rec(b"SCEN", SCENE, [source_action(2, [(0x20, 0x10), (0x21, 0x11)]), source_action(3, [(0x10, 0x30), (0x11, 0x31)])].concat());
        let answers = answers(&source_scene);
        assert_eq!(answers.iter().map(|a| (a.asked, a.index, a.pairs.clone())).collect::<Vec<_>>(), [(2, 3, vec![(0x10, 0x30), (0x11, 0x31)])]);

        let locals = [SCENE, 0x30, 0x31, 0x801, 0x802, 0x803, 0x901, 0x902];
        let mut ids = ConverterIds::default();
        let entries = [(0x801, 0xF01), (0x802, 0xF02), (0x803, 0xF03)];
        ids.absorb(entries.map(|(local, object_id)| RegistryEntry { key: ConverterKey::new("INFO.xdi_player", form("SeventySix.esm", local)), plugin: "SeventySix.esm".into(), object_id })).unwrap();
        let source = Plugin::from_records("SeventySix.esm", &[], &[]).unwrap();
        let mut world = World::new(Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[]).unwrap(), vec![], Some(Arc::new(source)))
            .with_mapper_entries(&MapperTable::default(), locals.map(|local| (("SeventySix.esm", local), ("SeventySix.esm", local))))
            .with_converter_ids(ids);
        let slots = |player: [u32; 2], npc: [u32; 2]| {
            let sigs = [b"PTOP", b"NTOP", b"NPOT", b"NNGT"];
            sigs.into_iter().zip([player, npc].concat()).map(|(sig, topic)| id(sig, OWN | topic)).collect::<Vec<_>>()
        };
        world.add(rec(b"SCEN", OWN | SCENE, [action(2, slots([0x10, 0x11], [0x20, 0x21])), action(3, slots([0x30, 0x31], [0x10, 0x11]))].concat()));
        for topic in [0x30, 0x31] {
            world.add(rec(b"DIAL", OWN | topic, vec![id(b"TIFC", 1)]));
        }
        let mut info = |local: u32, topic: u32, subs: Vec<Sub>| {
            let group = vec![GroupKey { label: *b"DIAL", kind: 0 }, GroupKey { label: (OWN | topic).to_le_bytes(), kind: TOPIC_CHILDREN }];
            world.add_in_group(rec(b"INFO", OWN | local, subs), group);
        };
        info(0xF01, 0x10, vec![id(b"NAM1", 7)]);
        info(0xF02, 0x10, vec![id(b"NAM1", 7)]);
        info(0xF04, 0x11, vec![]);
        info(0xF03, 0x11, vec![id(b"NAM1", 7)]);
        info(0x901, 0x30, vec![id(b"DNAM", 9), sub(b"TIQS", [0; 4])]);
        info(0x902, 0x31, vec![id(b"NAM1", 8), sub(b"CTDA", [9; 32]), sub(b"TIQS", [0; 4])]);

        let infos = [(0x10, vec![0x801, 0x802]), (0x11, vec![0x803]), (0x30, vec![0x901]), (0x31, vec![0x902])].into_iter().collect();
        recast(&mut world, answers, &infos, &mut Report::default());

        let scene = world.target_record(OWN | SCENE).unwrap().subs;
        let (start, end) = action_rows(&scene)[1];
        assert_eq!(scene[start].data, [0, 0]);
        assert_eq!(scene[start..end].iter().filter(|s| s.sig == *b"DATA").map(|s| u32_at(&s.data, 0)).collect::<Vec<_>>(), [OWN | 0x30]);
        assert!(!scene[start..end].iter().any(|s| PLAYER_SLOTS.contains(&s.sig) || NPC_SLOTS.contains(&s.sig)));
        let conditions = |local: u32| -> Vec<(u8, f32)> {
            let rec = world.target_record(OWN | local).unwrap();
            rec.subs.iter().filter(|s| s.sig == *b"CTDA" && s.data[8..10] == GET_PLAYER_DIALOGUE_INPUT.to_le_bytes()).map(|s| (s.data[0], f32::from_le_bytes(s.data[4..8].try_into().unwrap()))).collect()
        };
        assert_eq!(conditions(0x901), [(CONDITION_OR, 5.0), (0, 6.0)]);
        assert_eq!(conditions(0x902), [(0, 7.0)]);
        assert_eq!(world.target_record(OWN | 0x902).unwrap().subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"NAM1", *b"CTDA", *b"CTDA", *b"TIQS"]);
        assert_eq!(world.group_path(OWN | 0x902).last().unwrap().label, (OWN | 0x30).to_le_bytes());
        assert_eq!([0x30, 0x31].map(|dial| u32_at(&world.target_record(OWN | dial).unwrap().subs[0].data, 0)), [2, 0]);
    }
}
