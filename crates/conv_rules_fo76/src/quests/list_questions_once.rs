//! Lists each FO76 player question once. FO76 keeps a question's alternative answers in one topic; the translate tail
//! writes a player INFO at each answer's index, and XDI lists every player INFO that has a line. An answer whose own
//! index has a player INFO without a line belongs to the question before it (XDI 1.11.240 `XDI.dll+4D60`), so the
//! first INFO of each question keeps the line, its repeats lose theirs, and `PNAM` puts them after it in both topics.
//!
//! Questions are the same when their line and conditions are. XDI reads an INFO's own conditions only, so a question
//! takes those of the INFO groups it sits in too. A group's question belongs to all its lines without one of their own;
//! their conditions pick the answer.
//!
//! XDI says a Random answer only when a Random End or a plain answer follows under the same question
//! (`XDI.dll+51D0`), so a question's last answer ends its random run.

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::world::World;
use rustc_hash::FxHashMap;

use super::common::info_condition_position;
use super::u32_at;

pub const FACTORY: RuleFactory = RuleFactory { name: "list_fo76_questions_once", build };

const TOPIC_CHILDREN: i32 = 7;
const INFO_GROUP: u32 = 1 << 6;
const RANDOM: u8 = 1 << 1;
const SAY_ONCE: u8 = 1 << 2;
const RANDOM_END: u8 = 1 << 5;
const CONDITION_OR: u8 = 1;
const LINE: [Sig; 6] = [*b"TRDA", *b"NAM1", *b"NAM2", *b"NAM3", *b"NAM4", *b"RNAM"];
const CONDITIONS: [Sig; 4] = [*b"CTDA", *b"CTDT", *b"CIS1", *b"CIS2"];

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok((run.source_game == "fo76" && run.target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

/// The player INFO and the NPC INFO the tail wrote for one source INFO.
#[derive(Clone, PartialEq)]
struct Line {
    player: Rec,
    npc: Rec,
}

struct Question {
    line: Vec<Sub>,
    conditions: Vec<Sub>,
    answers: Vec<usize>,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let mut changed = Vec::new();
        let mut repeats = 0;
        for mut lines in topics(world) {
            let before = lines.clone();
            repeats += list_once(&mut lines);
            for (old, new) in before.into_iter().zip(lines) {
                changed.extend((old.player != new.player).then_some(new.player));
                changed.extend((old.npc != new.npc).then_some(new.npc));
            }
        }
        report.changed(FACTORY.name, changed.len());
        report.message(FACTORY.name, format!("{repeats} repeated player questions merged"));
        world.commit(changed);
        report
    }
}

/// The split lines of each player topic, in load order.
fn topics(world: &World) -> Vec<Vec<Line>> {
    let Some(source) = world.source.clone() else { return Vec::new() };
    let own = world.target.own_index() << 24;
    let mut topics: Vec<Vec<Line>> = Vec::new();
    let mut at: FxHashMap<Sig, usize> = FxHashMap::default();
    for &raw in source.form_ids(b"INFO") {
        let key = world.source_key(raw);
        let player_key = ConverterKey::new("INFO.xdi_player", form(world.name(key), key.local));
        let Some(player) = world.converter_ids().get(&player_key).and_then(|entry| world.target_record(own | entry.object_id)) else { continue };
        let Some(npc) = world.map_source(key).and_then(|npc| world.target_raw(npc)).and_then(|npc| world.target_record(npc)) else { continue };
        let Some(topic) = world.group_path(player.form_id).last().filter(|group| group.kind == TOPIC_CHILDREN) else { continue };
        let topic = *at.entry(topic.label).or_insert_with(|| {
            topics.push(Vec::new());
            topics.len() - 1
        });
        topics[topic].push(Line { player, npc });
    }
    topics
}

/// The number of player INFOs that lost a repeated question.
fn list_once(lines: &mut [Line]) -> usize {
    let mut questions: Vec<Question> = Vec::new();
    let mut latest = None;
    let mut order: Vec<usize> = Vec::new();
    let mut previous = Vec::with_capacity(lines.len());
    for info in 0..lines.len() {
        // Only another answer names the INFO before it. The rest load at the end as they did, in step with the INFOs
        // the tail moved into both topics.
        let mut after = None;
        if lines[info].player.flags & INFO_GROUP == 0 {
            // A line without any prompt is another answer to the question before it.
            if let Some(question) = question_of(lines, info, &mut questions).or(latest) {
                after = questions[question].answers.last().copied();
                questions[question].answers.push(info);
                latest = Some(question);
            }
        }
        let place = after.map_or(order.len(), |after| order.iter().position(|&placed| placed == after).unwrap() + 1);
        order.insert(place, info);
        previous.push(after);
    }
    let asked = lines.iter().filter(|line| line.player.first(b"RNAM").is_some()).count();
    let ids: Vec<(u32, u32)> = lines.iter().map(|line| (line.player.form_id, line.npc.form_id)).collect();
    for (line, after) in lines.iter_mut().zip(previous) {
        line.player.subs.retain(|sub| !LINE.contains(&sub.sig));
        set_previous(&mut line.player, after.map(|after| ids[after].0));
        set_previous(&mut line.npc, after.map(|after| ids[after].1));
    }
    for question in &questions {
        let player = &mut lines[question.answers[0]].player;
        player.subs.retain(|sub| !CONDITIONS.contains(&sub.sig));
        let at = info_condition_position(player);
        let (prompt, response): (Vec<Sub>, Vec<Sub>) = question.line.iter().cloned().partition(|sub| sub.sig == *b"RNAM");
        player.subs.splice(at..at, response.into_iter().chain(question.conditions.iter().cloned()).chain(prompt));
        if question.answers.len() > 1 {
            edit_flags(player, |flags| flags & !SAY_ONCE);
        }
        let last = &mut lines[*question.answers.last().unwrap()].npc;
        edit_flags(last, |flags| if flags & RANDOM != 0 { flags | RANDOM_END } else { flags });
    }
    asked.saturating_sub(questions.len())
}

/// The question `info` answers: its own line, else that of the nearest INFO group with one.
fn question_of(lines: &[Line], info: usize, questions: &mut Vec<Question>) -> Option<usize> {
    let mut scope = vec![info];
    while let Some(group) = lines[scope[scope.len() - 1]].player.first(b"GNAM").filter(|data| data.len() >= 4).map(|data| u32_at(data, 0))
        && let Some(group) = lines.iter().position(|line| line.player.form_id == group).filter(|group| !scope.contains(group))
    {
        scope.push(group);
    }
    let asker = scope.iter().position(|&info| lines[info].player.first(b"RNAM").is_some())?;
    let line: Vec<Sub> = lines[scope[asker]].player.subs.iter().filter(|sub| LINE.contains(&sub.sig)).cloned().collect();
    let conditions: Vec<Sub> = scope[asker..].iter().rev().flat_map(|&info| conditions(&lines[info].player)).collect();
    Some(questions.iter().position(|q| q.line == line && q.conditions == conditions).unwrap_or_else(|| {
        questions.push(Question { line, conditions, answers: Vec::new() });
        questions.len() - 1
    }))
}

/// An INFO's conditions, its last one without the OR flag that would join it to the conditions of the next list.
fn conditions(info: &Rec) -> Vec<Sub> {
    let mut subs: Vec<Sub> = info.subs.iter().filter(|sub| CONDITIONS.contains(&sub.sig)).cloned().collect();
    if let Some(flags) = subs.iter_mut().rfind(|sub| matches!(&sub.sig, b"CTDA" | b"CTDT")).and_then(|sub| sub.data.first_mut()) {
        *flags &= !CONDITION_OR;
    }
    subs
}

fn set_previous(info: &mut Rec, previous: Option<u32>) {
    info.subs.retain(|sub| sub.sig != *b"PNAM");
    if let Some(previous) = previous {
        let at = info.subs.iter().position(|sub| sub.sig == *b"ENAM").map_or(0, |enam| enam + 1);
        info.subs.insert(at, Sub { sig: *b"PNAM", data: previous.to_le_bytes().to_vec() });
    }
}

fn edit_flags(info: &mut Rec, edit: impl Fn(u8) -> u8) {
    if let Some(flags) = info.subs.iter_mut().find(|sub| sub.sig == *b"ENAM").and_then(|sub| sub.data.first_mut()) {
        *flags = edit(*flags);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::npc_creature::test_plugin::{plugin, rec, sub};
    use conv_core::converter_ids::{ConverterIds, RegistryEntry};
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::Plugin;
    use regen_taps::read::GroupKey;
    use std::sync::Arc;

    const PLAYER: u32 = 0x0100_0000;
    const NPC: u32 = 0x0200_0000;

    fn id(sig: &[u8; 4], value: u32) -> Sub {
        sub(sig, value.to_le_bytes().to_vec())
    }

    fn condition(value: u8) -> Sub {
        let mut data = vec![0; 32];
        data[12] = value;
        sub(b"CTDA", data)
    }

    /// A line as the tail writes it: the prompt's string id (0: none), the INFO group, own conditions, answer flags.
    fn line(local: u32, prompt: u32, group: u32, own: &[u8], flags: u8) -> Line {
        let mut player = vec![sub(b"ENAM", vec![flags & SAY_ONCE, 0, 0, 0])];
        let mut npc = vec![sub(b"ENAM", vec![flags, 0, 0, 0])];
        if group != 0 {
            player.push(id(b"GNAM", PLAYER | group));
        }
        if prompt != 0 {
            player.extend([sub(b"TRDA", vec![0; 20]), id(b"NAM1", prompt)]);
        }
        player.extend(own.iter().map(|&value| condition(value)));
        npc.extend(own.iter().map(|&value| condition(value)));
        if prompt != 0 {
            player.push(id(b"RNAM", prompt));
        }
        Line { player: rec(b"INFO", PLAYER | local, player), npc: rec(b"INFO", NPC | local, npc) }
    }

    fn group(local: u32, prompt: u32, own: &[u8]) -> Line {
        let mut line = line(local, prompt, 0, own, 0);
        line.player.flags = INFO_GROUP;
        line.npc.flags = INFO_GROUP;
        line
    }

    /// `TESTopic::InsertInfo`: without `PNAM` at the end, else after the INFO it names.
    fn loaded<'a>(infos: impl Iterator<Item = &'a Rec>) -> Vec<&'a Rec> {
        let mut topic: Vec<&Rec> = Vec::new();
        for info in infos {
            let at = info.first(b"PNAM").map_or(topic.len(), |id| topic.iter().position(|other| other.form_id == u32_at(id, 0)).expect("loads before") + 1);
            topic.insert(at, info);
        }
        topic
    }

    /// XDI's list: each question's prompt, its conditions and the answers it can lead to.
    fn menu(lines: &[Line]) -> Vec<(u32, Vec<u8>, Vec<u32>)> {
        let (players, npcs) = (loaded(lines.iter().map(|l| &l.player)), loaded(lines.iter().map(|l| &l.npc)));
        let mut menu: Vec<(u32, Vec<u8>, Vec<u32>)> = Vec::new();
        for (player, npc) in players.into_iter().zip(npcs) {
            if player.first(b"NAM1").is_some() {
                let conditions = player.subs.iter().filter(|s| s.sig == *b"CTDA").map(|s| s.data[12]).collect();
                menu.push((u32_at(player.first(b"RNAM").unwrap(), 0), conditions, Vec::new()));
            }
            if let Some((_, _, answers)) = menu.last_mut() {
                answers.push(npc.form_id & 0xFF_FFFF);
            }
        }
        menu
    }

    fn flags(lines: &[Line], local: u32) -> u8 {
        lines.iter().find(|l| l.npc.form_id == NPC | local).unwrap().npc.first(b"ENAM").unwrap()[0]
    }

    #[test]
    fn a_question_with_several_random_answers_is_listed_once_for_each_condition_set() {
        let mut lines = vec![
            line(1, 7, 0, &[], RANDOM),
            line(2, 7, 0, &[], RANDOM),
            line(3, 7, 0, &[5], RANDOM),
            line(4, 7, 0, &[], RANDOM | SAY_ONCE),
            line(5, 8, 0, &[], 0),
        ];
        assert_eq!(list_once(&mut lines), 2);
        assert_eq!(menu(&lines), [(7, vec![], vec![1, 2, 4]), (7, vec![5], vec![3]), (8, vec![], vec![5])]);
        assert_eq!([1, 2, 3, 4, 5].map(|local| flags(&lines, local) & RANDOM_END != 0), [false, false, true, true, false]);
    }

    #[test]
    fn a_repeated_question_stays_while_any_of_its_answers_can_be_said_again() {
        let mut lines = vec![line(1, 7, 0, &[], SAY_ONCE), line(2, 7, 0, &[], 0), line(3, 8, 0, &[], SAY_ONCE)];
        list_once(&mut lines);
        assert_eq!(lines.iter().map(|l| l.player.first(b"ENAM").unwrap()[0]).collect::<Vec<_>>(), [0, 0, SAY_ONCE]);
    }

    #[test]
    fn a_question_takes_the_conditions_of_its_info_groups() {
        let mut lines = vec![group(1, 0, &[5]), group(2, 0, &[6]), line(3, 7, 1, &[], RANDOM), line(4, 7, 1, &[], RANDOM), line(5, 7, 2, &[9], 0)];
        lines[0].player.subs.iter_mut().find(|s| s.sig == *b"CTDA").unwrap().data[0] = CONDITION_OR;
        list_once(&mut lines);
        assert_eq!(menu(&lines), [(7, vec![5], vec![3, 4]), (7, vec![6, 9], vec![5])]);
        assert_eq!(lines[2].player.subs.iter().find(|s| s.sig == *b"CTDA").unwrap().data[0], 0);
    }

    /// The INFO of another topic, moved into both topics, may load at a different index in each.
    #[test]
    fn a_moved_in_info_shifts_no_answer() {
        let mut lines = vec![line(1, 7, 0, &[], 0), line(2, 8, 0, &[], 0), line(3, 7, 0, &[], 0), line(4, 9, 0, &[], 0)];
        list_once(&mut lines);
        let order = |side: fn(&Line) -> &Rec, at: usize, moved: &Rec| -> Vec<u32> {
            let (before, after) = lines.split_at(at);
            loaded(before.iter().map(side).chain([moved]).chain(after.iter().map(side))).iter().map(|info| info.form_id & 0xFF_FFFF).collect()
        };
        assert_eq!(order(|l| &l.player, 1, &rec(b"INFO", PLAYER | 0x50, vec![])), [1, 3, 0x50, 2, 4]);
        assert_eq!(order(|l| &l.npc, 0, &rec(b"INFO", NPC | 0x50, vec![])), [0x50, 1, 3, 2, 4]);
    }

    #[test]
    fn the_rule_edits_the_infos_the_run_split() {
        let source = plugin("SeventySix.esm", &[], &[rec(b"INFO", 0x801, vec![]), rec(b"INFO", 0x802, vec![]), rec(b"INFO", 0x803, vec![])]);
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[]).unwrap();
        let own = 0x0100_0000;
        let mut ids = ConverterIds::default();
        let entry = |local: u32, object_id: u32| RegistryEntry { key: ConverterKey::new("INFO.xdi_player", form("SeventySix.esm", local)), plugin: "SeventySix.esm".into(), object_id };
        ids.absorb([entry(0x801, 0xFF_FFF1), entry(0x802, 0xFF_FFF0)]).unwrap();
        let mappings = [0x801, 0x802, 0x803].map(|local| (("SeventySix.esm", local), ("SeventySix.esm", local)));
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper_entries(&MapperTable::default(), mappings).with_converter_ids(ids);
        let children = |topic: u32| vec![GroupKey { label: *b"DIAL", kind: 0 }, GroupKey { label: topic.to_le_bytes(), kind: TOPIC_CHILDREN }];
        for (local, player) in [(0x801, 0xFF_FFF1), (0x802, 0xFF_FFF0)] {
            let line = line(local, 7, 0, &[], RANDOM);
            world.add_in_group(Rec { form_id: own | player, ..line.player }, children(own | 0x900));
            world.add_in_group(Rec { form_id: own | local, ..line.npc }, children(own | 0x901));
        }
        let unsplit = rec(b"INFO", own | 0x803, vec![id(b"RNAM", 7)]);
        world.add_in_group(unsplit.clone(), children(own | 0x900));

        Rules.run(&mut world);

        let info = |local: u32| world.target_record(own | local).unwrap();
        assert!(info(0xFF_FFF1).first(b"RNAM").is_some());
        assert_eq!(info(0xFF_FFF0).subs, [sub(b"ENAM", vec![0; 4]), id(b"PNAM", own | 0xFF_FFF1)]);
        assert_eq!(info(0x802).subs, [sub(b"ENAM", vec![RANDOM | RANDOM_END, 0, 0, 0]), id(b"PNAM", own | 0x801)]);
        assert_eq!(info(0x803), unsplit);
    }

    /// The lines of a group that asks the question are its answers, each with its own condition; the first may load
    /// before the group.
    #[test]
    fn a_group_with_the_question_lists_it_once_for_its_lines() {
        let mut lines = vec![line(1, 0, 2, &[1], RANDOM), group(2, 7, &[5]), line(3, 0, 2, &[2], RANDOM), line(4, 8, 0, &[], 0), line(5, 0, 2, &[3], RANDOM)];
        list_once(&mut lines);
        assert_eq!(menu(&lines), [(7, vec![5], vec![1, 3, 5, 2]), (8, vec![], vec![4])]);
        assert_eq!(lines[0].npc.subs.iter().filter(|s| s.sig == *b"CTDA").map(|s| s.data[12]).collect::<Vec<_>>(), [1]);
    }
}
