//! Fallout 3 speech challenges on FO4. A FO3 challenge is the success response itself: its `DATA` has the Speech Challenge flag
//! (0x80) and its `DNAM` the difficulty (1 Very Easy .. 5 Very Hard). On a failed roll the engine takes the topic's next response
//! that passes, else the speaker's line in the shared `SpeechChallengeFailure` topic. FO4's own challenges roll on Charisma, so
//! these are emulated:
//!
//! - Five chance globals (`B21_LotW_SpeechChance<Difficulty>`, shown in the prompt as `[Speech <Global=...>%]`) and a `Success`
//!   global, kept by `B21_LotW_SpeechChallenges` on a quest this rule writes.
//! - The talk scenes (`conv_rules_skyrim::translate::talk_scenes`) list each response as a player line and a shared copy (`DNAM`)
//!   at the same index of the NPC topic; a copy of a quest that does not start with the game carries the response itself,
//!   naming the original by its voice files (`IOVR`). The player line gets the prompt tag (`RNAM`, `NAM1`) and `B21_LotW_SpeechChallengeInfo`,
//!   which rolls when the line starts.
//! - XDI picks the copy by index, not by its conditions, so the copy becomes a silent line that starts a one-action scene (`TSCE`
//!   + `ALFA` Speaker) where the engine takes the first passing response as FO3 does: the success copy (requiring
//!   `GetGlobalValue(Success) == 1`), copies of the later responses, then the speaker's `SpeechChallengeFailure` responses, which
//!   return to the talk scene's `TOP`. The originals stay shared data, unconditioned.
//!
//! FNV keeps its own skill-threshold conditions; its few flagged responses (`DoctorMedicalSpeech`) go the same way.

use conv_codecs::{Codec, Game};
use conv_codecs::vmad::{Fragments, Object, Property, QuestFragments, Script, Tail, Value, Vmad};
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec};
use conv_core::world::{GroupKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::Sig;
use crate::radio::{GET_IS_ID, INFO_AFTER_DNAM, INFO_RESPONSE, TOPIC_CHILDREN, editor_id_of, first_u32, sub, u32_at, zstring};

pub const WIRE_SPEECH_CHALLENGES: RuleFactory = RuleFactory { name: "wire_legacy_speech_challenges", build };

const SPEECH_CHALLENGE: u8 = 0x80;
pub const DIFFICULTIES: [&str; 5] = ["VeryEasy", "Easy", "Average", "Hard", "VeryHard"];
const QUEST_SCRIPT: &str = "B21_LotW_SpeechChallenges";
const INFO_SCRIPT: &str = "B21_LotW_SpeechChallengeInfo";
const FAILURE_TOPIC: &str = "SpeechChallengeFailure";
const SPEAKER_ALIAS: u32 = 0;
const GET_GLOBAL_VALUE: u16 = 74;
const UI_SPEECH_CHALLENGE_PASS: u32 = 0x17_A5F0;
const NEUTRAL_EMOTION: u32 = 0x0D_755D;
/// FO4 SCEN Player Dialogue action slots: player topics, then the NPC topics answering them.
const PLAYER_SLOTS: [Sig; 4] = [*b"PTOP", *b"NTOP", *b"NETO", *b"QTOP"];
const NPC_SLOTS: [Sig; 4] = [*b"NPOT", *b"NNGT", *b"NNUT", *b"NQUT"];
const END_RUNNING_SCENE: u8 = 0x40;
const START_GAME_ENABLED: u8 = 0x01;
/// INFO subrecords a silent router drops: it says nothing of the original and jumps nowhere in the scene.
const ROUTER_DROPS: &[Sig] = &[*b"VMAD", *b"DNAM", *b"IOVR", *b"TSCE", *b"INTV", *b"ALFA", *b"NAM0"];
const QUEST_AFTER_QTGL: &[Sig] = &[*b"FLTR", *b"CTDA", *b"NEXT", *b"INDX", *b"QOBJ", *b"ANAM", *b"ALST", *b"ALLS", *b"ALCS"];
const INFO_AFTER_CTDA: &[Sig] = &[*b"RNAM", *b"ANAM", *b"TSCE", *b"INTV", *b"ALFA", *b"ONAM", *b"GREE", *b"TIQS", *b"NAM0", *b"INCC", *b"MODQ", *b"INAM"];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let legacy = run.source_game.eq_ignore_ascii_case("fnv") || run.source_game.eq_ignore_ascii_case("fo3");
    Ok((legacy && run.target_game.eq_ignore_ascii_case("fo4")).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

pub(crate) fn fo4_form(world: &World<'_>, local: u32) -> Option<u32> {
    world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")).map(|i| ((i as u32) << 24) | local)
}

pub(crate) fn new_rec(sig: &Sig, form_id: u32, subs: Vec<(&Sig, Vec<u8>)>) -> Rec {
    Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.into_iter().map(|(sig, data)| sub(sig, data)).collect() }
}

pub(crate) fn add_global(world: &mut World<'_>, editor_id: &str) -> u32 {
    let raw = crate::keyed_id(world, "GLOB.singleton", editor_id);
    world.add(new_rec(b"GLOB", raw, vec![(b"EDID", zstring(editor_id)), (b"FNAM", vec![b's']), (b"FLTV", 0f32.to_le_bytes().to_vec())]));
    raw
}

pub(crate) fn object(form_id: u32) -> Value {
    Value::Object(Object { form_id, alias: -1, unused: 0 })
}

pub(crate) fn property(name: &str, value: Value) -> Property {
    Property { name: name.as_bytes().to_vec(), flags: 1, value }
}

pub(crate) fn script(name: &str, properties: Vec<Property>) -> Script {
    Script { name: name.as_bytes().to_vec(), flags: 0, properties }
}

pub(crate) fn vmad(scripts: Vec<Script>, tail: Tail) -> Vec<u8> {
    Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts, tail }.encode()
}

pub(crate) fn quest_record(raw: u32, editor_id: &str, script: Script, aliases: Vec<(&Sig, Vec<u8>)>, alias_count: u32) -> Rec {
    let tail = Tail::Fragments(Fragments::Quest(QuestFragments { version: 3, script: Script { name: Vec::new(), flags: 0, properties: Vec::new() }, fragments: Vec::new(), aliases: Vec::new() }));
    let dnam = [&0x0011u16.to_le_bytes()[..], &[0, 0], &0f32.to_le_bytes(), &[0; 4]].concat();
    let mut subs = vec![(b"EDID", zstring(editor_id)), (b"VMAD", vmad(vec![script], tail)), (b"DNAM", dnam), (b"NEXT", Vec::new()), (b"ANAM", alias_count.to_le_bytes().to_vec())];
    subs.extend(aliases);
    new_rec(b"QUST", raw, subs)
}

pub(crate) fn attach_script(rec: &mut Rec, script: Script) -> bool {
    let host = (Game::Fo4, rec.sig);
    let mut parsed = match rec.first(b"VMAD") {
        Some(data) => match Vmad::parse(data, host) {
            Some(parsed) => parsed,
            None => return false,
        },
        None => Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts: Vec::new(), tail: Tail::None },
    };
    parsed.scripts.retain(|s| s.name != script.name);
    parsed.scripts.push(script);
    let data = parsed.encode();
    match rec.first_mut(b"VMAD") {
        Some(existing) => *existing = data,
        None => {
            let at = usize::from(rec.subs.first().is_some_and(|s| s.sig == *b"EDID"));
            rec.subs.insert(at, sub(b"VMAD", data));
        }
    }
    true
}

fn global_is_true(global: u32) -> Vec<u8> {
    let mut ctda = vec![0u8; 32];
    ctda[4..8].copy_from_slice(&1f32.to_le_bytes());
    ctda[8..10].copy_from_slice(&GET_GLOBAL_VALUE.to_le_bytes());
    ctda[12..16].copy_from_slice(&global.to_le_bytes());
    ctda[28..32].copy_from_slice(&(-1i32).to_le_bytes());
    ctda
}

/// Inserts an AND-ed condition first, so an OR flag on the record's last row cannot reach it.
fn require_first(rec: &mut Rec, ctda: Vec<u8>) {
    let at = rec.subs.iter().position(|s| s.sig == *b"CTDA" || INFO_AFTER_CTDA.contains(&s.sig)).unwrap_or(rec.subs.len());
    rec.subs.insert(at, sub(b"CTDA", ctda));
}

fn speakers(rec: &Rec) -> FxHashSet<u32> {
    rec.subs
        .iter()
        .filter(|s| s.sig == *b"CTDA" && s.data.len() >= 24 && u16::from_le_bytes([s.data[8], s.data[9]]) == GET_IS_ID && u32_at(&s.data, 20) == 0)
        .map(|s| u32_at(&s.data, 12))
        .collect()
}

pub fn prompt_tag(difficulty: u8) -> String {
    format!("[Speech <Global=B21_LotW_SpeechChance{}>%] ", DIFFICULTIES[usize::from(difficulty - 1)])
}

fn source_challenges(source: &Plugin) -> Vec<(u32, u8)> {
    source
        .form_ids(b"INFO")
        .iter()
        .filter_map(|&raw| {
            let rec = source.read(raw)?;
            let flagged = rec.first(b"DATA").and_then(|d| d.get(2)).is_some_and(|f| f & SPEECH_CHALLENGE != 0);
            let difficulty = *rec.first(b"DNAM")?.first()?;
            (flagged && (1..=5).contains(&difficulty)).then_some((raw, difficulty))
        })
        .collect()
}

fn topic_of(world: &World<'_>, info: u32) -> Option<u32> {
    world.group_path(info).last().filter(|g| g.kind == TOPIC_CHILDREN).map(|g| u32::from_le_bytes(g.label))
}

fn scene_slots(world: &World<'_>) -> FxHashMap<u32, (u32, u32)> {
    let mut out = FxHashMap::default();
    for scene in world.target_form_ids(b"SCEN") {
        let Some(rec) = world.target_record(scene) else { continue };
        let mut players = [0u32; 4];
        for s in rec.subs.iter().filter(|s| s.data.len() >= 4) {
            if let Some(k) = PLAYER_SLOTS.iter().position(|sig| *sig == s.sig) {
                players[k] = u32_at(&s.data, 0);
            } else if let Some(k) = NPC_SLOTS.iter().position(|sig| *sig == s.sig) {
                out.entry(u32_at(&s.data, 0)).or_insert((players[k], scene));
            }
        }
    }
    out
}

/// The response a talk-scene line repeats, in the plugin at load index `own`.
fn copied_response(rec: &Rec, own: u32) -> Option<u32> {
    first_u32(rec, b"DNAM").or_else(|| u32::from_str_radix(&editor_id_of(rec.first(b"IOVR")?), 16).ok().map(|local| (own << 24) | local))
}

fn chain(rec: &mut Rec, previous: Option<u32>) {
    rec.remove_all(b"PNAM");
    if let Some(previous) = previous {
        let at = rec.subs.iter().position(|s| s.sig == *b"ENAM").map_or(0, |i| i + 1);
        rec.subs.insert(at, sub(b"PNAM", previous.to_le_bytes()));
    }
}

fn route(rec: &mut Rec, say: u32, emotion: u32) {
    rec.subs.retain(|s| !ROUTER_DROPS.contains(&s.sig) && !INFO_RESPONSE.contains(&s.sig));
    if let Some(flags) = rec.first_mut(b"ENAM").filter(|f| !f.is_empty()) {
        flags[0] &= !END_RUNNING_SCENE;
    }
    let mut trda = emotion.to_le_bytes().to_vec();
    trda.extend([1, 0, 0, 0, 0, 1, 0, 0]);
    trda.extend([0xFF; 8]);
    let response = [sub(b"TRDA", trda), sub(b"NAM1", zstring(" ")), sub(b"NAM2", zstring("")), sub(b"NAM3", zstring("")), sub(b"NAM4", zstring(""))];
    let at = rec.subs.iter().position(|s| s.sig == *b"CTDA" || INFO_AFTER_CTDA.contains(&s.sig)).unwrap_or(rec.subs.len());
    rec.subs.splice(at..at, response);
    rec.start_scene_on_end(say, Some(SPEAKER_ALIAS));
}

fn say_scene(raw: u32, editor_id: &str, quest: u32, topic: u32) -> Rec {
    let u = |v: u32| v.to_le_bytes().to_vec();
    new_rec(
        b"SCEN",
        raw,
        vec![
            (b"EDID", zstring(editor_id)),
            // Allows the dialogue camera on a scene without player dialogue.
            (b"FNAM", u(0x1804)),
            (b"HNAM", Vec::new()),
            (b"NAM0", zstring("")),
            (b"NEXT", Vec::new()),
            (b"NEXT", Vec::new()),
            (b"WNAM", u(350)),
            (b"HNAM", Vec::new()),
            (b"ALID", u(SPEAKER_ALIAS)),
            (b"LNAM", u(0)),
            (b"DNAM", u(0x0A)),
            (b"ANAM", 0u16.to_le_bytes().to_vec()),
            (b"NAM0", zstring("")),
            (b"ALID", u(SPEAKER_ALIAS)),
            (b"INAM", u(1)),
            (b"FNAM", u(0)),
            (b"SNAM", u(0)),
            (b"ENAM", u(0)),
            (b"DATA", u(topic)),
            (b"ANAM", Vec::new()),
            (b"PNAM", u(quest)),
            (b"INAM", u(1)),
            (b"VNAM", [3u32; 4].iter().flat_map(|v| v.to_le_bytes()).collect()),
            (b"XNAM", u(0)),
        ],
    )
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = WIRE_SPEECH_CHALLENGES.name;
        let mut report = Report::default();
        let Some(source) = world.source.clone() else {
            report.fail(name, "missing source".into());
            return report;
        };
        let own = world.target.own_index();
        let challenges: Vec<(u32, u8, String)> = source_challenges(&source)
            .into_iter()
            .filter_map(|(raw, difficulty)| {
                let target = world.map_source(world.source_key(raw)).filter(|fk| world.is_target_plugin(*fk)).map(|fk| (own << 24) | fk.local)?;
                world.contains(target).then(|| (target, difficulty, crate::source_form(world, raw)))
            })
            .collect();
        if challenges.is_empty() {
            return report;
        }
        if world.target.is_localized() {
            report.warn(name, "localized output: challenge prompts are string ids and cannot carry the chance".into());
            return report;
        }

        let mut infos_of: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for raw in world.target_form_ids(b"INFO") {
            if let Some(topic) = topic_of(world, raw) {
                infos_of.entry(topic).or_default().push(raw);
            }
        }
        infos_of.values_mut().for_each(|infos| infos.sort_unstable());
        let mut failure_topics = Vec::new();
        let mut dormant_failures = FxHashSet::default();
        for raw in world.target_form_ids(b"DIAL") {
            if world.target_record(raw).and_then(|r| r.first(b"EDID").map(editor_id_of)).is_some_and(|e| e.starts_with(FAILURE_TOPIC)) {
                failure_topics.push(raw);
                let quest = world.target_record(raw).and_then(|d| first_u32(&d, b"QNAM")).and_then(|q| world.target_record(q));
                if quest.is_some_and(|q| q.first(b"DNAM").and_then(|d| d.first()).is_some_and(|f| f & START_GAME_ENABLED == 0)) {
                    dormant_failures.extend(infos_of.get(&raw).into_iter().flatten().copied());
                }
            }
        }
        let failures: Vec<Rec> = failure_topics.iter().flat_map(|t| infos_of.get(t).into_iter().flatten()).filter_map(|raw| world.target_record(*raw)).collect();
        let slots = scene_slots(world);
        let mut npc_topics: Vec<u32> = slots.keys().copied().collect();
        npc_topics.sort_unstable();
        let mut copies_of: FxHashMap<u32, Vec<(u32, usize)>> = FxHashMap::default();
        for &topic in &npc_topics {
            for (at, raw) in infos_of.get(&topic).into_iter().flatten().enumerate() {
                if let Some(shared) = world.target_record(*raw).and_then(|r| copied_response(&r, own)) {
                    copies_of.entry(shared).or_default().push((topic, at));
                }
            }
        }

        let chances = DIFFICULTIES.map(|d| add_global(world, &format!("B21_LotW_SpeechChance{d}")));
        let success = add_global(world, "B21_LotW_SpeechSuccess");
        let quest = match crate::try_keyed_id(world, "QUST.singleton", QUEST_SCRIPT) {
            Ok(id) => id,
            Err(error) => return crate::failed(report, name, error),
        };
        let mut properties = vec![
            property("Chances", Value::ObjectArray(chances.iter().map(|&g| Object { form_id: g, alias: -1, unused: 0 }).collect())),
            property("Success", object(success)),
        ];
        if let Some(sound) = fo4_form(world, UI_SPEECH_CHALLENGE_PASS) {
            properties.push(property("PassSound", object(sound)));
        }
        let mut quest_rec = quest_record(quest, QUEST_SCRIPT, script(QUEST_SCRIPT, properties), Vec::new(), 0);
        set_text_globals(&mut quest_rec, &chances);
        world.add(quest_rec);
        let emotion = fo4_form(world, NEUTRAL_EMOTION).unwrap_or(0);

        let mut changed: FxHashMap<u32, Rec> = FxHashMap::default();
        let mut tagged_quests = FxHashSet::default();
        let mut added: Vec<(Vec<GroupKey>, Rec)> = Vec::new();
        let mut wired = 0;
        let mut used_sites = FxHashSet::default();
        for (info, difficulty, challenge_id) in challenges {
            let Some(topic) = topic_of(world, info) else { continue };
            let sites = copies_of.get(&info).cloned().unwrap_or_default();
            if sites.is_empty() {
                report.warn(name, format!("speech challenge {info:08X}: no talk-scene line says it"));
                continue;
            }
            let speakers_of = world.target_record(info).map(|r| speakers(&r)).unwrap_or_default();
            let fallbacks: Vec<&Rec> = failures.iter().filter(|f| speakers(f).is_empty() || !speakers(f).is_disjoint(&speakers_of)).collect();
            if fallbacks.is_empty() {
                report.warn(name, format!("speech challenge {info:08X}: no SpeechChallengeFailure line for its speakers"));
            }
            let later: Vec<u32> = infos_of[&topic].iter().copied().skip_while(|raw| *raw != info).skip(1).collect();
            for (npc_topic, at) in sites {
                let (player_topic, scene) = slots[&npc_topic];
                let npc_lines = &infos_of[&npc_topic];
                let player_lines = infos_of.get(&player_topic).map(Vec::as_slice).unwrap_or_default();
                let talk_quest = world.target_record(npc_topic).and_then(|d| first_u32(&d, b"QNAM"));
                let (Some(talk_quest), true) = (talk_quest, player_lines.len() == npc_lines.len()) else {
                    report.warn(name, format!("speech challenge {info:08X}: NPC topic {npc_topic:08X} is not index-paired with {player_topic:08X}"));
                    continue;
                };

                let editor_id_in = |world: &World<'_>, raw: u32| world.target_record(raw).and_then(|r| r.first(b"EDID").map(editor_id_of)).unwrap_or_default();
                let mut site_id = format!("{challenge_id}|{}|{}|{at}", editor_id_in(world, talk_quest), editor_id_in(world, npc_topic));
                while !used_sites.insert(site_id.clone()) {
                    site_id.push('#');
                }

                let line = player_lines[at];
                let mut player = changed.remove(&line).or_else(|| world.target_record(line)).unwrap();
                for sig in [b"RNAM", b"NAM1"] {
                    if let Some(text) = player.first_mut(sig) {
                        *text = [prompt_tag(difficulty).as_bytes(), text.as_slice()].concat();
                    }
                }
                attach_script(&mut player, script(INFO_SCRIPT, vec![property("Challenges", object(quest)), property("Difficulty", Value::Int(i32::from(difficulty)))]));
                changed.insert(line, player);
                if tagged_quests.insert(talk_quest) {
                    let mut quest = changed.remove(&talk_quest).or_else(|| world.target_record(talk_quest)).unwrap();
                    set_text_globals(&mut quest, &chances);
                    changed.insert(talk_quest, quest);
                }

                let copy = npc_lines[at];
                let mut success_line = world.target_record(copy).unwrap();
                require_first(&mut success_line, global_is_true(success));
                let mut answers = vec![success_line];
                let mut roles = vec!["success".to_string()];
                for (n, response) in later.iter().enumerate() {
                    let site = copies_of.get(response).and_then(|sites| sites.iter().find(|(t, _)| *t == npc_topic));
                    if let Some(rec) = site.and_then(|(_, j)| world.target_record(npc_lines[*j])) {
                        answers.push(rec);
                        roles.push(format!("later{n}"));
                    }
                }
                for (n, failure) in fallbacks.iter().enumerate() {
                    let mut fallback = (*failure).clone();
                    fallback.subs.retain(|s| ![*b"EDID", *b"TSCE", *b"INTV", *b"ALFA", *b"NAM0"].contains(&s.sig));
                    if dormant_failures.contains(&failure.form_id) && !failure.has(b"DNAM") {
                        // FO4 finds a shared response only in a quest that starts with the game.
                        if !failure.has(b"IOVR") {
                            fallback.set_or_insert_before(*b"IOVR", &zstring(&format!("{:08X}", failure.form_id & 0x00FF_FFFF)), &INFO_AFTER_DNAM[2..]);
                        }
                    } else {
                        let shares = first_u32(failure, b"DNAM").unwrap_or(failure.form_id);
                        fallback.subs.retain(|s| !INFO_RESPONSE.contains(&s.sig) && ![*b"DNAM", *b"IOVR", *b"VMAD"].contains(&s.sig));
                        fallback.set_or_insert_before(*b"DNAM", &shares.to_le_bytes(), INFO_AFTER_DNAM);
                    }
                    fallback.start_scene_on_end(scene, None);
                    fallback.set_or_insert_before(*b"INTV", &0u32.to_le_bytes(), &[*b"ALFA", *b"ONAM", *b"GREE", *b"TIQS", *b"NAM0", *b"INCC", *b"MODQ", *b"INAM"]);
                    fallback.set_or_insert_before(*b"NAM0", &zstring("TOP"), &[*b"INCC", *b"MODQ", *b"INAM"]);
                    answers.push(fallback);
                    roles.push(format!("failure{n}"));
                }
                let answer_topic = match crate::try_keyed_id(world, "DIAL.speech_answer", &site_id) {
                    Ok(id) => id,
                    Err(error) => return crate::failed(report, name, error),
                };
                let group = world.group_path(npc_topic).to_vec();
                let children = [group.clone(), vec![GroupKey { label: answer_topic.to_le_bytes(), kind: TOPIC_CHILDREN }]].concat();
                let mut dial = world.target_record(npc_topic).unwrap();
                dial.form_id = answer_topic;
                dial.remove_all(b"EDID");
                dial.set_or_insert_before(*b"TIFC", &(answers.len() as u32).to_le_bytes(), &[]);
                added.push((group.clone(), dial));
                let mut previous = None;
                for (mut answer, role) in answers.into_iter().zip(roles) {
                    answer.form_id = match crate::try_keyed_id(world, "INFO.speech_answer", format_args!("{site_id}|{role}")) {
                        Ok(id) => id,
                        Err(error) => return crate::failed(report, name, error),
                    };
                    chain(&mut answer, previous);
                    previous = Some(answer.form_id);
                    added.push((children.clone(), answer));
                }
                let say = match crate::try_keyed_id(world, "SCEN.speech_answer", &site_id) {
                    Ok(id) => id,
                    Err(error) => return crate::failed(report, name, error),
                };
                added.push((group, say_scene(say, &format!("B21_LotW_SpeechAnswer_{}", crate::stable_name(&site_id)), talk_quest, answer_topic)));

                let mut router = changed.remove(&copy).or_else(|| world.target_record(copy)).unwrap();
                route(&mut router, say, emotion);
                changed.insert(copy, router);
                wired += 1;
            }
        }
        report.changed(name, changed.len());
        world.commit(changed.into_values().collect());
        let count = added.len() + 7;
        for (group, rec) in added {
            world.add_in_group(rec, group);
        }
        if let Some(entry) = report.rules.iter_mut().find(|r| r.rule == name) {
            entry.added = count;
            entry.message = Some(format!("speech challenges wired: {wired}"));
        }
        report
    }
}

fn set_text_globals(quest: &mut Rec, globals: &[u32]) {
    let at = quest.subs.iter().position(|s| QUEST_AFTER_QTGL.contains(&s.sig)).unwrap_or(quest.subs.len());
    let known: FxHashSet<u32> = quest.subs.iter().filter(|s| s.sig == *b"QTGL" && s.data.len() == 4).map(|s| u32_at(&s.data, 0)).collect();
    let new: Vec<_> = globals.iter().filter(|g| !known.contains(g)).map(|g| sub(b"QTGL", g.to_le_bytes())).collect();
    quest.subs.splice(at..at, new);
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::mapper::MapperTable;
    use std::sync::Arc;

    fn rec(sig: &Sig, form_id: u32, subs: Vec<(&Sig, Vec<u8>)>) -> Rec {
        Rec { form_version: 0, ..new_rec(sig, form_id, subs) }
    }

    fn id(raw: u32) -> Vec<u8> {
        raw.to_le_bytes().to_vec()
    }

    fn get_is_id(form: u32) -> Vec<u8> {
        let mut ctda = vec![0u8; 32];
        ctda[8..10].copy_from_slice(&GET_IS_ID.to_le_bytes());
        ctda[12..16].copy_from_slice(&form.to_le_bytes());
        ctda
    }

    fn children(topic: u32) -> Vec<GroupKey> {
        vec![GroupKey { label: *b"DIAL", kind: 0 }, GroupKey { label: topic.to_le_bytes(), kind: TOPIC_CHILDREN }]
    }

    const PROMPTS: [&str; 2] = ["First prompt line.", "Second prompt line."];
    const FAILURE_QUEST: u32 = 0x0100_0931;

    /// FalloutNV.esm `DoctorMedicalSpeech` (`0377EB`): `0377F3` and `0377F4` are flagged challenges (difficulty 4 Hard) said by the
    /// doctor. `SpeechChallengeFailure` has a line for the doctor and one for someone else. A `dormant` quest does not start with
    /// the game, so the talk scene's copies carry the response.
    fn doctor_world(dormant: bool) -> World<'static> {
        let (doctor, quest, scene, player_topic, npc_topic, pad) = (0x0100_1000, 0x0100_0930, 0x0100_0950, 0x0100_0960, 0x0100_0961, 0x0100_0970);
        let flagged = || vec![(b"DATA", vec![0, 0, 0x84, 0]), (b"DNAM", id(4))];
        let source = Plugin::from_records("FalloutNV.esm", &[], &[rec(b"INFO", 0x0377F3, flagged()), rec(b"INFO", 0x0377F4, flagged())]).unwrap();
        let scene_topic = || vec![(b"QNAM", id(quest)), (b"DATA", vec![0, 2, 14, 0]), (b"SNAM", b"SCEN".to_vec()), (b"TIFC", id(2))];
        let mut slots: Vec<(&Sig, Vec<u8>)> = vec![(b"EDID", zstring("T_Talk_DocMitchell")), (b"ANAM", 3u16.to_le_bytes().to_vec())];
        for (sig, topic) in [(b"PTOP", player_topic), (b"NTOP", pad), (b"NETO", pad), (b"QTOP", pad), (b"NPOT", npc_topic), (b"NNGT", pad), (b"NNUT", pad), (b"NQUT", pad)] {
            slots.push((sig, id(topic)));
        }
        slots.extend([(b"ANAM", Vec::new()), (b"PNAM", id(quest))]);
        let target = Plugin::from_records(
            "Out.esm",
            &["Fallout4.esm"],
            &[
                rec(b"QUST", quest, vec![(b"EDID", zstring("T_Dlg_DocMitchell")), (b"DNAM", vec![0; 12]), (b"NEXT", vec![]), (b"ANAM", id(1))]),
                rec(b"QUST", FAILURE_QUEST, vec![(b"DNAM", [&[u8::from(!dormant)][..], &[0; 11]].concat())]),
                rec(b"DIAL", 0x0103_77EB, vec![(b"EDID", zstring("DoctorMedicalSpeech")), (b"FULL", zstring("Prompt shown for a speech check.")), (b"TIFC", id(2))]),
                rec(b"DIAL", 0x0100_0940, vec![(b"EDID", zstring("SpeechChallengeFailure")), (b"QNAM", id(FAILURE_QUEST)), (b"TIFC", id(2))]),
                rec(b"DIAL", player_topic, scene_topic()),
                rec(b"DIAL", npc_topic, scene_topic()),
                rec(b"SCEN", scene, slots),
            ],
        )
        .unwrap();
        let map = [0x0377F3, 0x0377F4].map(|local| (("FalloutNV.esm".to_string(), local), ("Out.esm".to_string(), local))).to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let prompts = PROMPTS;
        let said = ["First answer line.", "Second answer line."];
        for (i, original) in [0x0103_77F3, 0x0103_77F4].into_iter().enumerate() {
            let subs = vec![(b"TRDA", vec![0; 24]), (b"NAM1", zstring(said[i])), (b"CTDA", get_is_id(doctor)), (b"RNAM", zstring(prompts[i]))];
            world.add_in_group(rec(b"INFO", original, subs), children(0x0103_77EB));
            world.add_in_group(rec(b"INFO", 0x0100_0962 + i as u32, vec![(b"ENAM", id(0)), (b"NAM1", zstring(prompts[i])), (b"CTDA", get_is_id(doctor)), (b"RNAM", zstring(prompts[i]))]), children(player_topic));
            let mut copy = vec![(b"ENAM", id(1)), (b"DNAM", id(original)), (b"CTDA", get_is_id(doctor)), (b"TSCE", id(scene)), (b"INTV", id(0)), (b"NAM0", zstring("TOP")), (b"INAM", id(1))];
            if dormant {
                copy.splice(1..2, [(b"IOVR", zstring(&format!("{:08X}", original & 0x00FF_FFFF))), (b"TRDA", vec![0; 24]), (b"NAM1", zstring(said[i]))]);
                copy.insert(0, (b"VMAD", vec![6, 0, 2, 0, 0, 0]));
            }
            world.add_in_group(rec(b"INFO", 0x0100_0964 + i as u32, copy), children(npc_topic));
        }
        world.add_in_group(rec(b"INFO", 0x0100_0941, vec![(b"TRDA", vec![0; 24]), (b"NAM1", zstring("Nice try.")), (b"CTDA", get_is_id(doctor))]), children(0x0100_0940));
        world.add_in_group(rec(b"INFO", 0x0100_0942, vec![(b"TRDA", vec![0; 24]), (b"NAM1", zstring("Nope.")), (b"CTDA", get_is_id(0x0100_1001))]), children(0x0100_0940));

        world
    }

    fn wire(world: &mut World<'_>) {
        let run = RunContext { source_game: "fnv", target_game: "fo4", ..Default::default() };
        let report = (WIRE_SPEECH_CHALLENGES.build)(&run).unwrap().unwrap().run(world);
        assert!(report.rules.iter().all(|r| r.error.is_none() && r.warnings.is_empty()), "{report:?}");
    }

    fn answers_of(world: &World<'_>, router: &Rec) -> Vec<Rec> {
        let say = world.target_record(first_u32(router, b"TSCE").unwrap()).unwrap();
        let topic = say.subs.iter().find(|s| s.sig == *b"DATA").map(|s| u32_at(&s.data, 0));
        world.target_form_ids(b"INFO").into_iter().filter(|raw| topic_of(world, *raw) == topic).map(|raw| world.target_record(raw).unwrap()).collect()
    }

    /// FO3's Eden (`01EC5C`) and Autumn challenges: `MQ09` does not start with the game.
    #[test]
    fn a_dormant_quests_challenge_is_found_by_its_voice_name_and_fails_out_loud() {
        let mut world = doctor_world(true);
        wire(&mut world);
        let router = world.target_record(0x0100_0964).unwrap();
        assert!(!router.has(b"IOVR") && !router.has(b"VMAD"), "the router neither speaks nor runs the success fragment");
        let text = |rec: &Rec, sig: &Sig| rec.first(sig).map(editor_id_of);
        let answers = answers_of(&world, &router);
        let voices = answers.iter().map(|a| (text(a, b"IOVR").unwrap(), text(a, b"NAM1").unwrap(), a.has(b"DNAM"))).collect::<Vec<_>>();
        let line = |voice: &str, said: &str| (voice.to_string(), said.to_string(), false);
        assert_eq!(voices, [line("000377F3", "First answer line."), line("000377F4", "Second answer line."), line("00000941", "Nice try.")]);
        assert!(answers[0].has(b"VMAD"), "success runs the fragment");
        let order = answers[2].subs.iter().map(|s| s.sig).collect::<Vec<_>>();
        assert!(order.iter().position(|s| s == b"IOVR") < order.iter().position(|s| s == b"TRDA"), "{order:?}");
    }

    #[test]
    fn fnv_doctor_challenge_rolls_on_the_xdi_player_line_and_branches_in_a_say_scene() {
        let (quest, scene, npc_topic, prompts) = (0x0100_0930, 0x0100_0950, 0x0100_0961, PROMPTS);
        let mut world = doctor_world(false);
        wire(&mut world);

        for (i, line) in [0x0100_0962, 0x0100_0963].into_iter().enumerate() {
            let line = world.target_record(line).unwrap();
            let tagged = [prompt_tag(4).as_bytes(), &zstring(prompts[i])].concat();
            assert_eq!((line.first(b"RNAM").unwrap(), line.first(b"NAM1").unwrap()), (tagged.as_slice(), tagged.as_slice()));
            let vmad = Vmad::parse(line.first(b"VMAD").unwrap(), (Game::Fo4, *b"INFO")).unwrap();
            assert_eq!((vmad.scripts[0].name.as_slice(), &vmad.scripts[0].properties[1].value), (INFO_SCRIPT.as_bytes(), &Value::Int(4)));
        }
        let globals: FxHashMap<String, u32> = world.target_form_ids(b"GLOB").into_iter().map(|raw| (editor_id_of(world.target_record(raw).unwrap().first(b"EDID").unwrap()), raw)).collect();
        let talk_quest = world.target_record(quest).unwrap();
        assert_eq!(talk_quest.subs.iter().filter(|s| s.sig == *b"QTGL").map(|s| u32_at(&s.data, 0)).collect::<Vec<_>>(), DIFFICULTIES.map(|d| globals[&format!("B21_LotW_SpeechChance{d}")]));
        assert_eq!(talk_quest.subs.iter().position(|s| s.sig == *b"QTGL"), Some(2), "QTGL before NEXT");

        let router = world.target_record(0x0100_0964).unwrap();
        assert!(!router.has(b"DNAM") && !router.has(b"INTV") && !router.has(b"NAM0"));
        assert_eq!((router.first(b"NAM1").unwrap(), router.first(b"ENAM").unwrap()[0] & 1), (zstring(" ").as_slice(), 1));
        assert_eq!(first_u32(&router, b"ALFA"), Some(SPEAKER_ALIAS));
        let say = world.target_record(first_u32(&router, b"TSCE").unwrap()).unwrap();
        assert_eq!(say.first(b"EDID").unwrap(), zstring("B21_LotW_SpeechAnswer_falloutnv_esm_0377F3_T_Dlg_DocMitchell__0"));
        assert_eq!((first_u32(&say, b"PNAM"), world.group_path(say.form_id)), (Some(quest), world.group_path(npc_topic)));
        let answer_topic = say.subs.iter().find(|s| s.sig == *b"DATA").map(|s| u32_at(&s.data, 0)).unwrap();
        let answer_dial = world.target_record(answer_topic).unwrap();
        assert_eq!((first_u32(&answer_dial, b"QNAM"), first_u32(&answer_dial, b"TIFC")), (Some(quest), Some(3)));

        let answers = answers_of(&world, &router);
        assert_eq!(answers.iter().map(|a| first_u32(a, b"DNAM").unwrap()).collect::<Vec<_>>(), [0x0103_77F3, 0x0103_77F4, 0x0100_0941]);
        let success_global = globals["B21_LotW_SpeechSuccess"];
        assert_eq!(answers[0].subs.iter().find(|s| s.sig == *b"CTDA").unwrap().data, global_is_true(success_global));
        assert_eq!((first_u32(&answers[0], b"TSCE"), answers[0].first(b"NAM0")), (Some(scene), Some(&zstring("TOP")[..])), "success keeps the copy's jump");
        assert!(!answers[0].has(b"PNAM"));
        assert_eq!(first_u32(&answers[1], b"PNAM"), Some(answers[0].form_id));
        assert_eq!(answers[1].subs.iter().filter(|s| s.sig == *b"CTDA").count(), 1, "the fall-through is not rolled");
        assert_eq!((first_u32(&answers[2], b"TSCE"), first_u32(&answers[2], b"INTV"), answers[2].first(b"NAM0")), (Some(scene), Some(0), Some(&zstring("TOP")[..])));
        assert!(!answers[2].has(b"NAM1"), "the failure line shares the doctor's response");

        assert_eq!(world.target_record(0x0103_77F3).unwrap().subs.iter().filter(|s| s.sig == *b"CTDA").count(), 1);
        let challenges_quest = world.target_form_ids(b"QUST").into_iter().map(|raw| world.target_record(raw).unwrap()).find(|q| q.first(b"EDID") == Some(&zstring(QUEST_SCRIPT)[..])).unwrap();
        let quest_vmad = Vmad::parse(challenges_quest.first(b"VMAD").unwrap(), (Game::Fo4, *b"QUST")).unwrap();
        assert_eq!(quest_vmad.scripts[0].properties[2].value, object(UI_SPEECH_CHALLENGE_PASS));
    }
}
