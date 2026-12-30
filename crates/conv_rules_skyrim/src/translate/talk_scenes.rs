//! FNV/FO3 conversations on FO4 as per-speaker talk scenes (one talk quest and one Player Dialogue scene per
//! speaker).
//!
//! Each NPC that a conversation names (an AND-ed `GetIsID`, or `GetIsCurrentPackage` of a package only it runs, on a
//! greeting with choices or a top-level answer) gets a start-game talk quest with a `Speaker` alias and one scene.
//! The scene's phases are the NPC's choice lists: `TOP` (its top-level topics), then one node per distinct GECK
//! choice list (`TCLT`, plus `TCLF` links). A node is one Player Dialogue action: the player slot lists every answer,
//! paired by index with a copy of that answer in the NPC slot (XDI's list; XDI.esm is a required master), and the
//! next slot holds one "Goodbye." row over all the speaker's closing lines. `<node>_none` says Goodbye (and goes back
//! to `TOP`) when the list ends without a jump.
//!
//! The NPC lines are shared-response copies (`DNAM`) of the converted INFOs: `TESTopicInfo::RunResult` sends the
//! topic-info event for the INFO said and then for its `pDataInfo`, so the original's fragment runs once and copies
//! carry none. An INFO finds its shared INFO once, at load, and FO4 loads a quest's INFOs only while it runs unless
//! `DNAM` Starts Enabled is set, so a response of a quest that does not start with the game is written into each copy
//! ([`Carried`]). A copy tests what the original's quest gave it: that the quest runs and its dialogue conditions.
//!
//! Greetings are copies in the talk quest's Greeting topic, in source order. An NPC with a force-greet package gets a
//! twin of each without the activation requirement, gated on those packages. Each package waits on a latch global
//! (`<prefix>_GreetSpent_<package>` == 0) that `Fusion:Geck` sets when the greeting starts and clears once the player
//! has left: FO3 runs a force greet once per package start, and FO4 restarts it whenever the scene hands the speaker
//! back.
//!
//! Say Once marks only the INFO said, never its `pDataInfo`, and a response has a copy per list and greeting, so a Say
//! Once response gets a stage of the scene's quest from 100 that every copy sets and every line offering the response
//! waits for. A list the source game gave no Goodbye gets a "Goodbye." of its own that remembers the list and its
//! quest's stage (`B21_LotW_TalkResumeInfo`); the speaker's greetings go back to it while that stage is unchanged.
//!
//! Dialogue no single NPC is named for goes to one generic scene on the support quest, started with the speaker
//! forced into its alias (`TSCE` + `ALFA`).

use super::dialogue_menu::{
    add_said_stages, clauses, conditions, dialogue_conditions, is_goodbye, not, not_said, response, said_once, tiqs, topic_data, with_previous, write_clauses, Clause, Condition, MenuNames, MenuOutput,
    MenuSource, Parent, B, END_RUNNING_SCENE, FIRST_SAID_STAGE, GET_GLOBAL_VALUE, GET_IS_ID, GET_QUEST_RUNNING, GET_STAGE_DONE, GREETING_TOPIC, REQUIRES_PLAYER_ACTIVATION,
    SCENE_TOPIC, SLOTS, SPEAKER_ALIAS, START_SCENE_ON_END, XDI_MASTER_NAME, RESPONSE_SUBS, player_side,
};
use conv_codecs::vmad::{Object, Property, Script, Tail, Value, Vmad};
use conv_codecs::{Codec, Game};
use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_rules_legacy::translate::packages::{FO4_FORCE_GREET_FROM_SITTING_TEMPLATE_LOCAL, GREET_FROM_LOCATION, GREET_IN_AREA};
use conv_translate::site::FormKey;
use rustc_hash::{FxHashMap, FxHashSet};

const GET_TALKED_TO_PC: u16 = 50;
const GET_IN_FACTION: u16 = 71;
const GET_IS_CURRENT_PACKAGE: u16 = 161;
const GET_IS_VOICE_TYPE: u16 = 426;
const IS_TALKING_ACTIVATOR_ACTOR: u16 = 370;
const GET_STAGE: u16 = 58;
const USE_GLOBAL: u8 = 0x04;
const RESUME_SCRIPT: &str = "B21_LotW_TalkResumeInfo";
const RUN_ON_SUBJECT: u32 = 0;
const RUN_ON_TARGET: u32 = 1;
const RUN_ON_REFERENCE: u32 = 2;
const PLAYER_REF: u32 = 0x14;
const FORCE_GREET_TEMPLATE: u32 = 0x0001_7BAB;
const TOPIC_SUBTYPE: u32 = 1;
/// Scene `ACTV`: `Actor::UpdateInDialogue` opens the player-dialogue menu only while the player is this close to the
/// speaker (else `fAIInDialogueModeWithPlayerDistance`, 250). Vanilla force-greet scenes use 1024.
const FORCE_GREET_DIALOGUE_DISTANCE: f32 = 1024.0;
const TALKED_STAGE: u16 = 10;
/// A script-opened conversation's gate: global `B21_Conv_<topic EditorID>`, which `Fusion:Geck.StartConversation`
/// sets while the talk is owed and clears once it opens.
const CONVERSATION_GATE: &str = "B21_Conv_";
/// Scene `FNAM` Show All Text, Has Player Dialogue, Disable Dialogue Camera, No Follower Idle Chatter. With 0x800
/// the camera never starts (`BGSScene::QAllowDialogueCamera`) and nothing can stop it mid-conversation.
const SCENE_FLAGS: u32 = 0x1824;
/// Scene `FNAM` Prevent Player Exit Dialogue: out of range the menu closes and the scene waits for the player to
/// come back, where `BGSScene::SetPlayerWalkAway` would end it.
const PREVENT_PLAYER_EXIT: u32 = 0x40;
/// Face Target, Headtrack Player, Camera Speaker Target (as vanilla player dialogue).
const ACTION_FLAGS: u32 = 0x0022_8000;
/// Scene action Ignore for Completion. Never on a player-dialogue action: the dialogue camera's speaker goes to the NPC
/// (`BGSScene::SetLastSpeakerID`) only while `BGSSceneAction::QActionCanEnd` (this flag) is clear.
const IGNORE_FOR_COMPLETION: u32 = 0x0008_0000;
const RUN_ONLY_SCENE_PACKAGES: u32 = 4;
const DIALOGUE_ACTION: u16 = 0;
const PACKAGE_ACTION: u16 = 1;
const PLAYER_DIALOGUE_ACTION: u16 = 3;
const GET_SITTING: u16 = 159;
const IS_IN_SCENE: u16 = 590;
const TRAVEL_TEMPLATE: u32 = 0x0000_2CB0;
/// Topic priority as vanilla override greetings write it. FO4 does not read it when picking a greeting: quests by
/// quest priority, then each quest's Greeting topics in load order, the first passing INFO winning.
const TALK_PRIORITY: f32 = 60.0;
const GENERIC_PRIORITY: f32 = 50.0;
/// INFO `ENAM` Random and Random End.
const RANDOM_GROUP: u16 = 0x22;
/// QUST `DNAM` Start Game Enabled; the quest lowering sets Starts Enabled (0x10) next to it.
const START_GAME_ENABLED: u8 = 0x01;

struct Answer {
    at: usize,
    local: u32,
    raw: u32,
    topic: u32,
    /// Offered by a topic that is not the response's own ([`MenuSource::shared`]).
    shared: bool,
    quest: u32,
    quest_priority: u8,
    conds: Vec<Condition>,
    quest_conds: Vec<Condition>,
    flags: u16,
    once: bool,
    prompt: Option<String>,
    goodbye: bool,
    links: Vec<u32>,
    carried: Option<Carried>,
    /// Said through a talking activator, so by the generic scene alone.
    through_activator: bool,
}

/// A response written into its copy: FO4 keeps the INFOs of a quest that is not start-game enabled only while
/// that quest runs (`TESDataHandler::FormGroupLoadsInGame`, `TESQuest::FreeAllChildData`), and an INFO looks up
/// its shared INFO once, when the plugin loads (`TESTopicInfo::InitItemImpl`): not found, it says nothing.
#[derive(Clone)]
struct Carried {
    voice: u32,
    subs: Vec<Sub>,
}

struct Npc {
    raw: u32,
    local: u32,
    edid: String,
    voice: Option<u32>,
    factions: FxHashSet<u32>,
    packages: Vec<u32>,
    force_greets: Vec<u32>,
    /// Traits from a template: only `GetIsID` is decided.
    templated: bool,
}

/// A condition list judged for one NPC: never passes; names the NPC by identity or a package only it runs;
/// has a test the NPC passes.
#[derive(Default)]
struct Verdict {
    never: bool,
    pinned: bool,
    positive: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Next {
    End,
    Node(usize),
    FollowUp(usize),
    Plain,
}

#[derive(Default)]
struct Line {
    id: String,
    flags: u16,
    shared: Option<u32>,
    carried: Option<Carried>,
    text: Option<String>,
    clauses: Vec<Clause>,
    prompt: Option<String>,
    jump: Option<(u32, u32, String)>,
    forced_alias: bool,
    stage: Option<u16>,
    end_stage: Option<u16>,
    script: Option<Script>,
}

struct Ctx<'s> {
    source: &'s MenuSource,
    answers: Vec<Answer>,
    by_local: FxHashMap<u32, usize>,
    by_topic: FxHashMap<u32, Vec<usize>>,
    npcs: Vec<Npc>,
    npc_by_raw: FxHashMap<u32, usize>,
    npcs_by_package: FxHashMap<u32, Vec<usize>>,
    voice_lists: FxHashMap<u32, Vec<u32>>,
    topic_priority: FxHashMap<u32, f32>,
    talkable: FxHashSet<usize>,
    own_lines: FxHashMap<u32, Vec<usize>>,
    keyword: u32,
    hold: u32,
}

fn cond(function: u16, param1: u32, param2: u32, op: u8, comparison: f32) -> Condition {
    let mut c = Condition::new(function, param1);
    let d = &mut c.subs[0].data;
    d[0] = op << 5;
    d[4..8].copy_from_slice(&comparison.to_le_bytes());
    d[16..20].copy_from_slice(&param2.to_le_bytes());
    c
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn first_u32(rec: &Rec, sig: &[u8; 4]) -> Option<u32> {
    rec.first(sig).and_then(|d| u32_at(d, 0))
}

fn all_u32(rec: &Rec, sig: &[u8; 4]) -> Vec<u32> {
    rec.subs.iter().filter(|s| s.sig == *sig).filter_map(|s| u32_at(&s.data, 0)).collect()
}

fn is_true(c: &Condition) -> bool {
    let d = c.ctda();
    d[0] >> 5 == 0 && d[0] & 4 == 0 && f32::from_le_bytes(d[4..8].try_into().unwrap()) == 1.0
}

fn names_speakers(clause: &[Condition]) -> bool {
    clause.iter().all(|c| c.run_on() == RUN_ON_SUBJECT && is_true(c) && matches!(c.function(), GET_IS_ID | GET_IS_CURRENT_PACKAGE))
}

impl Ctx<'_> {
    fn fact(&self, npc: &Npc, c: &Condition) -> Option<bool> {
        let d = c.ctda();
        if d[0] & 4 != 0 || c.run_on() != RUN_ON_SUBJECT {
            return None;
        }
        let p = c.param1();
        let value = match c.function() {
            GET_IS_ID => p == npc.raw,
            GET_IS_CURRENT_PACKAGE if !npc.templated => npc.packages.contains(&p),
            GET_IN_FACTION if !npc.templated => npc.factions.contains(&p),
            GET_IS_VOICE_TYPE if !npc.templated => {
                let voice = npc.voice?;
                voice == p || self.voice_lists.get(&p).is_some_and(|list| list.contains(&voice))
            }
            _ => return None,
        };
        let (x, comparison) = (f32::from(u8::from(value)), f32::from_le_bytes(d[4..8].try_into().unwrap()));
        Some(match d[0] >> 5 {
            0 => x == comparison,
            1 => x != comparison,
            2 => x > comparison,
            3 => x >= comparison,
            4 => x < comparison,
            5 => x <= comparison,
            _ => return None,
        })
    }

    fn verdict(&self, npc: usize, answer: &Answer) -> Verdict {
        let npc = &self.npcs[npc];
        let mut verdict = Verdict::default();
        let (mut by_faction, mut by_id) = (false, false);
        for clause in clauses(&answer.conds).into_iter().chain(clauses(&answer.quest_conds)) {
            let values: Vec<Option<bool>> = clause.iter().map(|c| self.fact(npc, c)).collect();
            if values.iter().all(|v| *v == Some(false)) {
                match clause.iter().any(|c| c.function() == GET_IN_FACTION) {
                    true => by_faction = true,
                    false => verdict.never = true,
                }
            }
            let names = names_speakers(&clause);
            for (c, v) in clause.iter().zip(&values) {
                if *v == Some(true) && is_true(c) {
                    verdict.positive = true;
                    verdict.pinned |= names;
                    by_id |= names && c.function() == GET_IS_ID;
                }
            }
        }
        // Scripts change factions, so the record's factions do not rule out a response that names the NPC by ID:
        // its copy tests the faction when it is said.
        verdict.never |= by_faction && !by_id;
        verdict
    }

    fn pinned(&self, answer: &Answer) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        for c in clauses(&answer.conds).into_iter().chain(clauses(&answer.quest_conds)).filter(|clause| names_speakers(clause)).flatten() {
            match c.function() {
                GET_IS_ID => out.extend(self.npc_by_raw.get(&c.param1())),
                _ => out.extend(self.npcs_by_package.get(&c.param1()).into_iter().flatten()),
            }
        }
        out.sort_unstable();
        out.dedup();
        out.retain(|&npc| !self.verdict(npc, answer).never);
        out
    }

    fn speaks(&self, npc: Option<usize>, answer: &Answer) -> bool {
        if answer.through_activator {
            return npc.is_none();
        }
        match npc {
            Some(npc) => !self.verdict(npc, answer).never,
            None => {
                let pinned = self.pinned(answer);
                pinned.is_empty() || !pinned.iter().all(|n| self.talkable.contains(n))
            }
        }
    }

    fn opens_choices(&self, answer: &Answer) -> bool {
        !answer.goodbye && (!answer.links.is_empty() || self.source.follow_ups.contains_key(&answer.local))
    }

    fn answers_of(&self, topic: u32) -> impl Iterator<Item = &Answer> {
        self.by_topic.get(&topic).into_iter().flatten().map(|&i| &self.answers[i])
    }

    /// Names a line that says `answer`: a list may offer one response under two topics.
    fn line_id(&self, answer: &Answer) -> Result<String, ConversionError> {
        let id = self.source.form(answer.local)?;
        Ok(if answer.shared { format!("{id}@{}", self.source.form(answer.topic)?) } else { id })
    }
}

struct Plan {
    npc: Option<usize>,
    shared: bool,
    nodes: Vec<Vec<u32>>,
    node_of: FxHashMap<Vec<u32>, usize>,
    rows: FxHashMap<u32, Vec<usize>>,
    follow_ups: Vec<Vec<usize>>,
}

impl Plan {
    fn rows(&mut self, cx: &Ctx, topic: u32) -> &[usize] {
        let (npc, shared) = (self.npc, self.shared);
        self.rows.entry(topic).or_insert_with(|| {
            cx.answers_of(topic).filter(|a| (shared || !a.shared) && a.prompt.is_some() && !cx.source.barks.contains(&a.local) && cx.speaks(npc, a)).map(|a| a.at).collect()
        })
    }

    fn node(&mut self, cx: &Ctx, links: &[u32]) -> Option<usize> {
        let mut key: Vec<u32> = Vec::new();
        for &topic in links {
            if !key.contains(&topic) && !self.rows(cx, topic).is_empty() {
                key.push(topic);
            }
        }
        if key.is_empty() {
            return None;
        }
        if let Some(&node) = self.node_of.get(&key) {
            return Some(node);
        }
        self.nodes.push(key.clone());
        self.node_of.insert(key, self.nodes.len() - 1);
        Some(self.nodes.len() - 1)
    }

    fn next(&mut self, cx: &Ctx, answer: &Answer) -> Next {
        if answer.goodbye {
            return Next::End;
        }
        let follow_ups: Vec<usize> = cx.source.follow_ups.get(&answer.local).into_iter().flatten().filter_map(|local| cx.by_local.get(local).copied()).filter(|&a| cx.speaks(self.npc, &cx.answers[a])).collect();
        if !follow_ups.is_empty() {
            let known = self.follow_ups.iter().position(|list| *list == follow_ups);
            return Next::FollowUp(known.unwrap_or_else(|| {
                self.follow_ups.push(follow_ups);
                self.follow_ups.len() - 1
            }));
        }
        self.node(cx, &answer.links).map_or(Next::Node(0), Next::Node)
    }
}

#[derive(Default)]
struct Counts {
    talk_quests: usize,
    scenes: usize,
    phases: usize,
    fallbacks: usize,
    force_greet_twins: usize,
    own_line_greetings: usize,
    copies: usize,
    talked_packages: usize,
    latched_greets: usize,
    resumable_lists: usize,
    conversation_greetings: usize,
}

fn topic(host: &mut impl MenuOutput, quest: FormKey, identity: &str, editor_id: Option<&str>, kind: (u8, u16, &[u8; 4]), priority: f32, lines: Vec<Line>) -> Result<u32, ConversionError> {
    let key = host.allocate_keyed(&ConverterKey::new("DIAL.talk", identity))?;
    let (category, subtype, name) = kind;
    let mut b = B::new(b"DIAL", key);
    if let Some(editor_id) = editor_id {
        b = b.zstring(b"EDID", editor_id);
    }
    let b = b
        .raw(b"PNAM", priority.to_le_bytes())
        .u32(b"QNAM", host.raw(quest))
        .raw(b"DATA", [&[0, category][..], &subtype.to_le_bytes()].concat())
        .raw(b"SNAM", name.to_vec())
        .u32(b"TIFC", lines.len() as u32);
    host.add(b, Parent::QuestOf(quest))?;
    let mut previous = 0;
    let mut ids = FxHashSet::default();
    for line in lines {
        if !ids.insert(line.id.clone()) {
            return Err(ConversionError::InvalidData(format!("talk scenes: two lines of {identity} are {}", line.id)));
        }
        let info = host.allocate_keyed(&ConverterKey::new("INFO.talk", format_args!("{identity}|{}", line.id)))?;
        host.add(info_record(info, &line, previous), Parent::Topic(key))?;
        previous = host.raw(info);
        if let Some(carried) = &line.carried {
            host.carried(previous, carried.voice);
        }
    }
    Ok(host.raw(key))
}

fn info_record(key: FormKey, line: &Line, previous: u32) -> B {
    let mut b = B::new(b"INFO", key);
    let carried = line.carried.iter().flat_map(|c| &c.subs);
    for vmad in carried.clone().filter(|s| s.sig == *b"VMAD") {
        b = b.raw(b"VMAD", vmad.data.clone());
    }
    if let Some(script) = &line.script {
        b = b.raw(b"VMAD", Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts: vec![script.clone()], tail: Tail::None }.encode());
    }
    b = with_previous(b.raw(b"ENAM", [line.flags.to_le_bytes(), [0, 0]].concat()), previous);
    if let Some(shared) = line.shared {
        b = b.u32(b"DNAM", shared);
    }
    if let Some(Carried { voice, .. }) = &line.carried {
        b = b.zstring(b"IOVR", &format!("{:08X}", voice & 0x00FF_FFFF));
    }
    for sub in carried.filter(|s| s.sig != *b"VMAD") {
        b = b.raw(&sub.sig, sub.data.clone());
    }
    if let Some(text) = &line.text {
        b = response(b, text);
    }
    b = write_clauses(b, &line.clauses);
    if let Some(prompt) = &line.prompt {
        b = b.lstring(b"RNAM", prompt);
    }
    if let Some((scene, phase, _)) = &line.jump {
        b = b.u32(b"TSCE", *scene).u32(b"INTV", *phase);
    }
    if line.forced_alias {
        b = b.u32(b"ALFA", SPEAKER_ALIAS as u32);
    }
    if line.stage.is_some() || line.end_stage.is_some() {
        b = b.raw(b"TIQS", tiqs(line.stage, line.end_stage));
    }
    if let Some((_, _, name)) = &line.jump {
        b = b.zstring(b"NAM0", name);
    }
    b.u32(b"INAM", 1)
}

fn talk_quest(key: FormKey, editor_id: &str) -> B {
    // Start Game Enabled + Starts Enabled (vanilla writes both), priority 60.
    let mut dnam = 0x0011u16.to_le_bytes().to_vec();
    dnam.extend([60, 0]);
    dnam.extend(0f32.to_le_bytes());
    dnam.extend([0; 4]);
    B::new(b"QUST", key)
        .zstring(b"EDID", editor_id)
        .raw(b"DNAM", dnam)
        .raw(b"NEXT", [])
        .raw(b"INDX", [TALKED_STAGE.to_le_bytes(), [0, 0]].concat())
        .raw(b"QSDT", [0])
        .u32(b"ANAM", 1)
        .u32(b"ALST", SPEAKER_ALIAS as u32)
        .zstring(b"ALID", "Speaker")
        // Optional, Allow Reuse in Quest, Allow Reserved: filled by the forced alias only.
        .u32(b"FNAM", 0x20A)
        .raw(b"ALED", [])
}

fn global(host: &mut impl MenuOutput, identity: &str, editor_id: &str) -> Result<u32, ConversionError> {
    let key = host.allocate_keyed(&ConverterKey::new("GLOB.talk", identity))?;
    host.add(B::new(b"GLOB", key).zstring(b"EDID", editor_id).raw(b"FNAM", [b'f']).raw(b"FLTV", 0f32.to_le_bytes()), Parent::TopLevel)?;
    Ok(host.raw(key))
}

/// `package` waiting on its latch (`GetGlobalValue(latch) == 0`), ahead of its own conditions, which an OR on their last
/// one would otherwise join it to. `Fusion:Geck` finds the latch as the package's first condition.
fn latched_on(mut package: Rec, latch: u32) -> Rec {
    let at = package.subs.iter().position(|s| s.sig == *b"CTDA").or_else(|| package.subs.iter().rposition(|s| matches!(&s.sig, b"PKDT" | b"PSDT")).map(|i| i + 1)).unwrap_or(0);
    package.subs.insert(at, cond(GET_GLOBAL_VALUE, latch, 0, 0, 0.0).subs.remove(0));
    package
}

fn resume_script(resume: u32, node: usize, stage: Option<(u32, u32)>) -> Script {
    let object = |form_id: u32| Value::Object(Object { form_id, alias: -1, unused: 0 });
    let property = |name: &str, value: Value| Property { name: name.as_bytes().to_vec(), flags: 1, value };
    let mut properties = vec![property("Resume", object(resume)), property("Node", Value::Int(node as i32))];
    if let Some((global, quest)) = stage {
        properties.extend([property("ResumeStage", object(global)), property("StageOf", object(quest))]);
    }
    Script { name: RESUME_SCRIPT.as_bytes().to_vec(), flags: 0, properties }
}

fn chain_setters(cx: &Ctx, plan: &Plan, answer_next: &FxHashMap<usize, Next>, node: usize) -> Vec<usize> {
    let (mut out, mut seen, mut todo) = (Vec::new(), FxHashSet::default(), vec![Next::Node(node)]);
    while let Some(next) = todo.pop() {
        let answers: Vec<usize> = match next {
            Next::Node(i) if i != 0 && seen.insert(next) => plan.nodes[i].iter().flat_map(|t| plan.rows[t].iter().copied()).collect(),
            Next::FollowUp(list) if seen.insert(next) => plan.follow_ups[list].clone(),
            _ => continue,
        };
        for a in answers {
            if cx.source.stage_setters.contains(&cx.answers[a].local) && !out.contains(&a) {
                out.push(a);
            }
            todo.push(answer_next[&a]);
        }
    }
    out
}

/// At `TOP`, a topic the player must learn first waits for its known flag. A choice list offers its topics
/// whether or not they are known, as the GECK does.
fn known_clause(cx: &Ctx, node: usize, topic: u32) -> Option<Clause> {
    cx.source.known.get(&topic).filter(|_| node == 0).map(|&global| vec![Condition::new(GET_GLOBAL_VALUE, global)])
}

/// The caller has written the support quest `support` (start-game, a `Speaker` alias). Returns warnings.
pub fn build(host: &mut impl MenuOutput, source: &MenuSource, names: &MenuNames, support: FormKey) -> Result<Vec<String>, ConversionError> {
    let MenuNames { prefix, tag } = *names;
    let keyword = host.xdi_keyword().ok_or_else(|| ConversionError::Missing(format!("{tag} talk scenes need {XDI_MASTER_NAME} as a master of the output")))?;
    let mut warnings = Vec::new();
    let mut counts = Counts::default();
    let hold = host.allocate_keyed(&ConverterKey::new("PACK.singleton", "TalkHold"))?;
    host.add(hold_package(hold, &format!("{prefix}_TalkHold")), Parent::TopLevel)?;
    let mut cx = load(&*host, source, keyword, host.raw(hold));

    for (&package, topics) in &source.force_greet_topics {
        let Some(package) = host.target(package) else { continue };
        let lines: Vec<usize> = topics.iter().flat_map(|topic| cx.answers_of(*topic)).filter(|a| !source.barks.contains(&a.local)).map(|a| a.at).collect();
        if lines.iter().any(|&a| cx.opens_choices(&cx.answers[a])) {
            cx.own_lines.insert(package, lines);
        }
    }
    // A script may give the package to whoever a variable holds (Vault 3's prisoners): its lines name them.
    let named_runners: Vec<(u32, usize)> = cx.own_lines.iter().flat_map(|(&package, lines)| lines.iter().flat_map(|&a| cx.pinned(&cx.answers[a])).map(move |npc| (package, npc)).collect::<Vec<_>>()).collect();
    for (package, npc) in named_runners {
        if !cx.npcs[npc].packages.contains(&package) {
            cx.npcs[npc].packages.push(package);
            cx.npcs[npc].force_greets.push(package);
            cx.npcs_by_package.entry(package).or_default().push(npc);
        }
    }

    let greetings = greeting_order(&cx);
    let mut talkable = FxHashSet::default();
    for &a in &greetings {
        let answer = &cx.answers[a];
        if cx.opens_choices(answer) {
            talkable.extend(cx.pinned(answer));
        }
    }
    for topic in &source.top_level {
        for answer in cx.answers_of(*topic) {
            talkable.extend(cx.pinned(answer));
        }
    }
    let mut greeting_packages: Vec<u32> = Vec::new();
    for (&package, lines) in &cx.own_lines {
        let speakers: Vec<usize> = cx.npcs_by_package.get(&package).into_iter().flatten().copied()
            .filter(|&npc| cx.npcs[npc].force_greets.contains(&package) && lines.iter().any(|&a| cx.speaks(Some(npc), &cx.answers[a])))
            .collect();
        if !speakers.is_empty() {
            greeting_packages.push(package);
            talkable.extend(speakers);
        }
    }
    talkable.extend((0..cx.npcs.len()).filter(|&n| source.script_conversations.contains_key(&cx.npcs[n].local)));
    cx.talkable = talkable;
    let mut speakers: Vec<usize> = cx.talkable.iter().copied().collect();
    speakers.sort_unstable_by_key(|&n| cx.npcs[n].raw);
    let mut latched: Vec<u32> = speakers.iter().flat_map(|&n| cx.npcs[n].force_greets.iter().copied()).collect();
    latched.sort_unstable();
    latched.dedup();

    let mut gate_names: Vec<&str> = source.script_conversations.values().flatten().map(|(edid, _)| edid.as_str()).collect();
    gate_names.sort_unstable();
    gate_names.dedup();
    let mut gates = FxHashMap::default();
    for name in gate_names {
        let key = host.allocate_keyed(&ConverterKey::new("GLOB.conversation", name))?;
        host.add(B::new(b"GLOB", key).zstring(b"EDID", &format!("{CONVERSATION_GATE}{name}")).raw(b"FNAM", [b'f']).raw(b"FLTV", 0f32.to_le_bytes()), Parent::TopLevel)?;
        gates.insert(name.to_string(), host.raw(key));
    }

    for npc in speakers {
        let quest = host.allocate_keyed(&ConverterKey::new("QUST.talk", source.form(cx.npcs[npc].local)?))?;
        let edid = format!("{prefix}_Talk_{}", cx.npcs[npc].edid);
        host.add(talk_quest(quest, &format!("{prefix}_Dlg_{}", cx.npcs[npc].edid)), Parent::TopLevel)?;
        counts.talk_quests += 1;
        let quest_raw = host.raw(quest);
        let picked: Vec<usize> = greetings
            .iter()
            .copied()
            .filter(|&a| !cx.source.barks.contains(&cx.answers[a].local))
            .filter(|&a| {
                let v = cx.verdict(npc, &cx.answers[a]);
                !v.never && (v.pinned || v.positive)
            })
            .collect();
        scene(host, &cx, &mut counts, Some(npc), quest, &edid, &picked, Some(quest_raw), &gates)?;
        let mut own_packages: Vec<u32> = cx.npcs[npc].packages.iter().copied().filter(|p| cx.npcs_by_package.get(p).is_some_and(|n| n.len() == 1)).collect();
        own_packages.sort_unstable();
        own_packages.dedup();
        let edits: Vec<Rec> = own_packages.into_iter().filter_map(|p| host.read(p)).filter_map(|pack| talked_reads_stage(pack, quest_raw)).collect();
        counts.talked_packages += edits.len();
        host.commit(edits);
    }
    let mut edits = Vec::new();
    for package in latched {
        let Some(pack) = host.read(package) else { continue };
        let name = pack.first(b"EDID").map_or_else(|| format!("{:06X}", package & 0x00FF_FFFF), |eid| String::from_utf8_lossy(eid.strip_suffix(b"\0").unwrap_or(eid)).into_owned());
        let latch = global(host, &format!("spent|{name}"), &format!("{prefix}_GreetSpent_{name}"))?;
        edits.push(latched_on(pack, latch));
    }
    counts.latched_greets = edits.len();
    host.commit(edits);

    let generic: Vec<usize> = greetings.iter().copied().filter(|&a| !cx.source.barks.contains(&cx.answers[a].local) && cx.speaks(None, &cx.answers[a])).collect();
    scene(host, &cx, &mut counts, None, support, &format!("{prefix}_TalkGeneric"), &generic, None, &gates)?;

    // Originals are shared data now: a Greeting or Goodbye topic left as one would be said directly.
    let mut edits = Vec::new();
    for topic in source.blocking.iter().chain(&source.goodbyes) {
        if let Some(mut dial) = host.target(*topic).and_then(|raw| host.read(raw)) {
            topic_data(&mut dial, SCENE_TOPIC);
            edits.push(dial);
        }
    }
    for package in greeting_packages {
        // The topic is the template's first input; the later PDTO are the package's event topics.
        if let Some(mut pack) = host.read(package)
            && let Some(topic) = pack.subs.iter_mut().find(|s| s.sig == *b"PDTO")
        {
            topic.data = [TOPIC_SUBTYPE.to_le_bytes(), *GREETING_TOPIC.2].concat();
            edits.push(pack);
        }
    }
    host.commit(edits);
    let Counts { talk_quests, scenes, phases, fallbacks, force_greet_twins, own_line_greetings, copies, talked_packages, latched_greets, resumable_lists, conversation_greetings } = counts;
    warnings.push(format!(
        "{tag}_talk_scenes:talk_quests={talk_quests} scenes={scenes} phases={phases} fallback_greetings={fallbacks} force_greet_twins={force_greet_twins} own_line_greetings={own_line_greetings} shared_copies={copies} talked_packages={talked_packages} latched_greets={latched_greets} resumable_lists={resumable_lists} conversation_greetings={conversation_greetings}"
    ));
    Ok(warnings)
}

fn load<'s>(host: &impl MenuOutput, source: &'s MenuSource, keyword: u32, hold: u32) -> Ctx<'s> {
    let goodbyes: FxHashSet<u32> = source.goodbyes.iter().copied().collect();
    let mut answers = Vec::new();
    let mut by_topic: FxHashMap<u32, Vec<usize>> = FxHashMap::default();
    // GOODBYE (split per quest) is the scene's own Goodbye, never a choice; offering only it ends.
    let choices = |local: u32, goodbye: bool, links: &[u32]| {
        let kept: Vec<u32> = links.iter().copied().filter(|t| !goodbyes.contains(t)).collect();
        let goodbye = goodbye || (!links.is_empty() && kept.is_empty() && !source.follow_ups.contains_key(&local));
        (goodbye, if goodbye { Vec::new() } else { kept })
    };
    let mut topic_priority = FxHashMap::default();
    let mut by_quest: FxHashMap<u32, (Vec<Condition>, bool, u8)> = FxHashMap::default();
    let mut topics: Vec<u32> = source.infos_by_topic.keys().copied().collect();
    topics.sort_unstable();
    for topic in topics {
        let Some(dial) = host.target(topic).and_then(|raw| host.read(raw)) else { continue };
        let quest = first_u32(&dial, b"QNAM").unwrap_or(0);
        let (quest_conds, starts_with_game, quest_priority) = &*by_quest.entry(quest).or_insert_with(|| {
            let quest = host.read(quest);
            let dnam = quest.as_ref().and_then(|q| q.first(b"DNAM"));
            let starts = dnam.map_or(true, |d| d.first().is_some_and(|f| f & START_GAME_ENABLED != 0));
            let priority = dnam.and_then(|d| d.get(2).copied()).unwrap_or(0);
            (quest.map(dialogue_conditions).unwrap_or_default(), starts, priority)
        });
        topic_priority.insert(topic, dial.first(b"PNAM").and_then(|d| d.get(..4)).map_or(50.0, |d| f32::from_le_bytes(d.try_into().unwrap())));
        let full = dial.first(b"FULL").and_then(|d| host.text(d));
        for &local in &source.infos_by_topic[&topic] {
            let Some(raw) = host.target(local) else { continue };
            let Some(rec) = host.read(raw) else { continue };
            let flags = rec.first(b"ENAM").and_then(|d| d.get(..2)).map_or(0, |d| u16::from_le_bytes([d[0], d[1]]));
            let prompt = rec.first(b"RNAM").and_then(|d| host.text(d)).or_else(|| full.clone()).filter(|p| !p.trim().is_empty());
            let (goodbye, links) = source.links.get(&local).cloned().unwrap_or_default();
            let (goodbye, links) = choices(local, goodbye, &links);
            let carried = (!starts_with_game).then(|| Carried { voice: raw, subs: rec.subs.iter().filter(|s| s.sig == *b"VMAD" || RESPONSE_SUBS.contains(&&s.sig)).cloned().collect() });
            by_topic.entry(topic).or_default().push(answers.len());
            answers.push(Answer { at: answers.len(), local, raw, topic, shared: false, quest, quest_priority: *quest_priority, conds: conditions(&rec), quest_conds: quest_conds.clone(), flags, once: said_once(&rec), prompt, goodbye, links, carried, through_activator: false });
        }
    }
    let by_local: FxHashMap<u32, usize> = answers.iter().map(|a| (a.local, a.at)).collect();
    for shared in &source.shared {
        let Some(own) = by_local.get(&shared.info).map(|&i| &answers[i]) else { continue };
        let Some(dial) = host.target(shared.topic).and_then(|raw| host.read(raw)) else { continue };
        let prompt = host.read(own.raw).and_then(|rec| host.text(rec.first(b"RNAM")?)).or_else(|| host.text(dial.first(b"FULL")?)).filter(|p| !p.trim().is_empty());
        let (goodbye, links) = choices(own.local, shared.goodbye, &shared.links);
        let listed = by_topic.entry(shared.topic).or_default();
        listed.insert(shared.position.min(listed.len()), answers.len());
        answers.push(Answer { at: answers.len(), topic: shared.topic, shared: true, prompt, goodbye, links, conds: own.conds.clone(), quest_conds: own.quest_conds.clone(), carried: own.carried.clone(), ..*own });
    }

    let mut npcs = Vec::new();
    for &local in &source.npcs {
        let Some(raw) = host.target(local) else { continue };
        let Some(rec) = host.read(raw) else { continue };
        let factions_of = |raw: u32, rec: &Rec| source.factions.get(&(raw & 0x00FF_FFFF)).cloned().unwrap_or_else(|| all_u32(rec, b"SNAM"));
        let (mut voice, mut factions, mut packages) = (first_u32(&rec, b"VTCK"), factions_of(raw, &rec), all_u32(&rec, b"PKID"));
        packages.extend(source.script_packages.get(&local).into_iter().flatten().filter_map(|&package| host.target(package)));
        // A template chain of NPCs adds its traits; a leveled template (or FO4's per-trait TPTA) leaves them open.
        let mut templated = rec.has(b"TPTA");
        let mut template = first_u32(&rec, b"TPLT").filter(|t| *t != 0);
        for _ in 0..4 {
            let Some(at) = template else { break };
            match host.read(at).filter(|t| t.has(b"ACBS") && !t.has(b"TPTA")) {
                Some(t) => {
                    voice = voice.or(first_u32(&t, b"VTCK"));
                    factions.extend(factions_of(at, &t));
                    packages.extend(all_u32(&t, b"PKID"));
                    template = first_u32(&t, b"TPLT").filter(|t| *t != 0);
                }
                None => {
                    templated = true;
                    break;
                }
            }
        }
        templated |= template.is_some();
        let greets = |template: u32| [FORCE_GREET_TEMPLATE, FO4_FORCE_GREET_FROM_SITTING_TEMPLATE_LOCAL].contains(&template) || host.read(template).is_some_and(|t| t.first(b"EDID").and_then(|d| d.strip_suffix(b"\0")).is_some_and(|eid| [GREET_FROM_LOCATION, GREET_IN_AREA].iter().any(|own| eid == own.as_bytes())));
        let force_greets = packages.iter().copied().filter(|&p| host.read(p).and_then(|pack| pack.first(b"PKCU").and_then(|d| u32_at(d, 4))).is_some_and(greets)).collect();
        // Without an EditorID, the source record's object id: `local` may be a converter id.
        let source_id = || source.form(local).ok().and_then(|form| form.rsplit(':').next().map(str::to_owned)).unwrap_or_default();
        npcs.push(Npc {
            raw,
            local,
            edid: rec.first(b"EDID").map(|d| String::from_utf8_lossy(d.split(|b| *b == 0).next().unwrap_or_default()).into_owned()).unwrap_or_else(source_id),
            voice,
            factions: factions.into_iter().collect(),
            packages,
            force_greets,
            templated,
        });
    }
    let npc_by_raw = npcs.iter().enumerate().map(|(i, n)| (n.raw, i)).collect();
    let mut npcs_by_package: FxHashMap<u32, Vec<usize>> = FxHashMap::default();
    for (i, npc) in npcs.iter().enumerate() {
        for &p in &npc.packages {
            npcs_by_package.entry(p).or_default().push(i);
        }
    }
    speak_answers_through_activators(host, source, &mut answers, &mut by_topic);
    let mut voice_lists = FxHashMap::default();
    for c in answers.iter().flat_map(|a| a.conds.iter().chain(&a.quest_conds)).filter(|c| c.function() == GET_IS_VOICE_TYPE) {
        if let Some(list) = host.read(c.param1()).map(|r| all_u32(&r, b"LNAM")).filter(|l| !l.is_empty()) {
            voice_lists.insert(c.param1(), list);
        }
    }
    Ctx { source, answers, by_local, by_topic, npcs, npc_by_raw, npcs_by_package, voice_lists, topic_priority, talkable: FxHashSet::default(), own_lines: FxHashMap::default(), keyword, hold }
}

/// An actor's greeting through a talking activator leads to answers that name the actor. The activator is their subject,
/// so it gets copies that ask who it speaks for: Benny's four answers at the Tops' suite intercom start his ambush.
fn speak_answers_through_activators(host: &impl MenuOutput, source: &MenuSource, answers: &mut Vec<Answer>, by_topic: &mut FxHashMap<u32, Vec<usize>>) {
    let speaks_for = |a: &Answer| a.conds.iter().find(|c| c.function() == IS_TALKING_ACTIVATOR_ACTOR && c.run_on() == RUN_ON_SUBJECT && is_true(c)).map(Condition::param1);
    let mut open: Vec<(usize, u32)> = source.blocking.iter().filter_map(|topic| by_topic.get(topic)).flatten().filter_map(|&a| Some((a, speaks_for(&answers[a])?))).collect();
    let mut copied: FxHashSet<(u32, u32, u32)> = FxHashSet::default();
    while let Some((from, reference)) = open.pop() {
        let Some(actor) = host.read(reference).and_then(|placed| first_u32(&placed, b"NAME")) else { continue };
        for topic in answers[from].links.clone() {
            for a in by_topic.get(&topic).cloned().unwrap_or_default() {
                let own = &answers[a];
                let names_actor = |c: &Condition| c.function() == GET_IS_ID && c.param1() == actor && c.run_on() == RUN_ON_SUBJECT && is_true(c);
                if own.through_activator || !own.conds.iter().any(names_actor) || !copied.insert((reference, topic, own.local)) {
                    continue;
                }
                let mut conds = own.conds.clone();
                for c in conds.iter_mut().filter(|c| names_actor(c)) {
                    let d = &mut c.subs[0].data;
                    d[8..10].copy_from_slice(&IS_TALKING_ACTIVATOR_ACTOR.to_le_bytes());
                    d[12..16].copy_from_slice(&reference.to_le_bytes());
                }
                let copy = Answer { at: answers.len(), shared: true, through_activator: true, conds, quest_conds: own.quest_conds.clone(), prompt: own.prompt.clone(), links: own.links.clone(), carried: own.carried.clone(), ..*own };
                by_topic.entry(topic).or_default().push(copy.at);
                open.push((copy.at, reference));
                answers.push(copy);
            }
        }
    }
}

/// Greeting responses in the order the source game tries them: topic priority, then quest priority (FNV splits
/// GREETING per quest at one topic priority: VES09BoulderCity's merchant greeting, quest priority 55, beats
/// vDialogueMojaveCivilian's at 15), then topic, then response.
fn greeting_order(cx: &Ctx) -> Vec<usize> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (rank, topic) in cx.source.blocking.iter().enumerate() {
        out.extend(cx.answers_of(*topic).map(|a| (rank, a.at)));
    }
    out.sort_by(|a, b| {
        let priority = |(_, i): &(usize, usize)| cx.topic_priority.get(&cx.answers[*i].topic).copied().unwrap_or(50.0);
        let quest_priority = |(_, i): &(usize, usize)| cx.answers[*i].quest_priority;
        priority(b).total_cmp(&priority(a)).then(quest_priority(b).cmp(&quest_priority(a))).then(a.0.cmp(&b.0))
    });
    out.into_iter().map(|(_, i)| i).collect()
}

/// What one speaker says and where each line leads.
struct Talk {
    plan: Plan,
    force_greets: Vec<u32>,
    greeting_next: Vec<(usize, Next)>,
    own_next: Vec<(u32, usize, Next)>,
    conversation_next: Vec<(usize, Next, u32)>,
    answer_next: FxHashMap<usize, Next>,
    goodbye_answers: Vec<usize>,
}

impl Talk {
    fn said(&self) -> impl Iterator<Item = usize> {
        let rows = self.plan.nodes.iter().flatten().flat_map(|t| self.plan.rows[t].iter().copied());
        self.greeting_next.iter().map(|&(g, _)| g).chain(rows).chain(self.plan.follow_ups.iter().flatten().copied()).chain(self.goodbye_answers.iter().copied()).chain(self.own_next.iter().map(|&(_, a, _)| a)).chain(self.conversation_next.iter().map(|&(a, ..)| a))
    }
}

/// `shared`: with the answers topics share ([`MenuSource::shared`]).
fn planned(cx: &Ctx, npc: Option<usize>, greetings: &[usize], gates: &FxHashMap<String, u32>, shared: bool) -> Talk {
    let mut plan = Plan { npc, shared, nodes: vec![Vec::new()], node_of: FxHashMap::default(), rows: FxHashMap::default(), follow_ups: Vec::new() };
    // TOP is node 0 even when empty: a greeting without choices and every finished answer return to it.
    let mut top = Vec::new();
    for &topic in &cx.source.top_level {
        if !top.contains(&topic) && !plan.rows(cx, topic).is_empty() {
            top.push(topic);
        }
    }
    plan.nodes[0] = top.clone();
    plan.node_of.insert(top, 0);
    let greet = |plan: &mut Plan, g: usize| match (plan.next(cx, &cx.answers[g]), npc) {
        // FO3/FNV opens the topic menu after any greeting not flagged Goodbye; with no generic top-level
        // answers there is no menu to open.
        (Next::Node(0), None) if plan.nodes[0].is_empty() => Next::Plain,
        (Next::End, _) => Next::Plain,
        (next, _) => next,
    };
    let greeting_next: Vec<(usize, Next)> = greetings.iter().filter(|&&g| shared || !cx.answers[g].shared).map(|&g| (g, greet(&mut plan, g))).collect();
    let mut force_greets = npc.map(|n| cx.npcs[n].force_greets.clone()).unwrap_or_default();
    force_greets.sort_unstable();
    force_greets.dedup();
    let mut own_next: Vec<(u32, usize, Next)> = Vec::new();
    for &package in &force_greets {
        for &a in cx.own_lines.get(&package).into_iter().flatten().filter(|&&a| cx.speaks(npc, &cx.answers[a])) {
            own_next.push((package, a, greet(&mut plan, a)));
        }
    }
    let mut conversation_next: Vec<(usize, Next, u32)> = Vec::new();
    for (name, topics) in npc.and_then(|n| cx.source.script_conversations.get(&cx.npcs[n].local)).into_iter().flatten() {
        let Some(&gate) = gates.get(name) else { continue };
        for a in topics.iter().flat_map(|&topic| cx.answers_of(topic)).filter(|a| cx.speaks(npc, a)).map(|a| a.at) {
            conversation_next.push((a, greet(&mut plan, a), gate));
        }
    }
    let mut answer_next: FxHashMap<usize, Next> = FxHashMap::default();
    let (mut at, mut follow_up_at) = (0, 0);
    while at < plan.nodes.len() || follow_up_at < plan.follow_ups.len() {
        let said: Vec<usize> = if at < plan.nodes.len() {
            at += 1;
            plan.nodes[at - 1].clone().into_iter().flat_map(|topic| plan.rows(cx, topic).to_vec()).collect()
        } else {
            follow_up_at += 1;
            plan.follow_ups[follow_up_at - 1].clone()
        };
        for a in said {
            let next = plan.next(cx, &cx.answers[a]);
            answer_next.insert(a, next);
        }
    }
    let goodbye_answers: Vec<usize> =
        cx.source.goodbyes.iter().flat_map(|t| cx.answers_of(*t)).filter(|a| cx.speaks(npc, a) && !cx.source.barks.contains(&a.local)).map(|a| a.at).collect();
    Talk { plan, force_greets, greeting_next, own_next, conversation_next, answer_next, goodbye_answers }
}

/// One speaker's scene and everything it says. `latch` is the talk quest's raw FormID (`None`: generic); `gates`
/// the script-opened conversations' globals by topic EditorID.
#[allow(clippy::too_many_arguments)]
fn scene(host: &mut impl MenuOutput, cx: &Ctx, counts: &mut Counts, npc: Option<usize>, quest: FormKey, edid: &str, greetings: &[usize], latch: Option<u32>, gates: &FxHashMap<String, u32>) -> Result<(), ConversionError> {
    let talk = planned(cx, npc, greetings, gates, true);
    let Talk { plan, force_greets, greeting_next, own_next, conversation_next, answer_next, goodbye_answers } = &talk;
    if npc.is_none() && greeting_next.is_empty() && plan.nodes[0].is_empty() {
        return Ok(());
    }
    // Saves hold these stages by number, so the lines a scene had before topics shared answers are counted first.
    let mut said: FxHashMap<u32, u16> = FxHashMap::default();
    for a in planned(cx, npc, greetings, gates, false).said().chain(talk.said()) {
        let answer = &cx.answers[a];
        if answer.once && !said.contains_key(&answer.local) {
            said.insert(answer.local, FIRST_SAID_STAGE + said.len() as u16);
        }
    }
    let quest_raw = host.raw(quest);
    let gate = |a: usize| said.get(&cx.answers[a].local).map(|&stage| (quest_raw, stage));
    let resumable: Vec<(usize, u32)> = match npc {
        Some(_) => (1..plan.nodes.len())
            .filter_map(|i| {
                let rows: Vec<usize> = plan.nodes[i].iter().flat_map(|t| plan.rows[t].iter().copied()).collect();
                let locked = !rows.iter().any(|&a| cx.answers[a].prompt.as_deref().is_some_and(is_goodbye));
                locked.then(|| rows.iter().map(|&a| cx.answers[a].quest).find(|&q| q != 0)).flatten().map(|quest| (i, quest))
            })
            .collect(),
        None => Vec::new(),
    };
    counts.resumable_lists += resumable.len();
    let mut said_by: FxHashMap<usize, u16> = FxHashMap::default();
    let mut said_later: FxHashSet<usize> = FxHashSet::default();
    for &(g, next) in greeting_next {
        let (Next::Node(node), Some(&stage)) = (next, said.get(&cx.answers[g].local)) else { continue };
        if !resumable.iter().any(|&(i, _)| i == node) {
            continue;
        }
        let setters = chain_setters(cx, plan, answer_next, node);
        // Heard after another greeting, an answer both lead to says nothing about this one: marking it then would lose
        // this greeting for good, so it is said by itself.
        let another_leads_there = greeting_next.iter().any(|&(other, next)| {
            cx.answers[other].local != cx.answers[g].local && matches!(next, Next::Node(node) if chain_setters(cx, plan, answer_next, node).iter().any(|a| setters.contains(a)))
        });
        if !setters.is_empty() && !another_leads_there {
            said_later.insert(g);
            for a in setters {
                said_by.entry(a).or_insert(stage);
            }
        }
    }

    let mut phases: Vec<String> = Vec::new();
    let mut layout: Vec<(u32, String)> = Vec::new();
    for (i, topics) in plan.nodes.iter().enumerate() {
        let name = if i == 0 { "TOP".to_string() } else { format!("N{i}_{:06X}", topics[0]) };
        layout.push((phases.len() as u32, name.clone()));
        phases.push(name.clone());
        phases.push(format!("{name}_none"));
    }
    let mut follow_up_layout: Vec<(u32, String)> = Vec::new();
    for (i, answers) in plan.follow_ups.iter().enumerate() {
        let name = format!("F{i}_{:06X}", cx.answers[answers[0]].local);
        follow_up_layout.push((phases.len() as u32, name.clone()));
        phases.push(name.clone());
        phases.push(format!("{name}_none"));
    }
    phases.push("END".to_string());
    counts.phases += phases.len();
    counts.scenes += 1;

    let speaker = match npc {
        Some(n) => cx.source.form(cx.npcs[n].local)?,
        None => "generic".to_string(),
    };
    let scene_key = host.allocate_keyed(&ConverterKey::new("SCEN.talk", &speaker))?;
    let scene_raw = host.raw(scene_key);
    let jump_to = |node: usize| -> Option<(u32, u32, String)> { Some((scene_raw, layout[node].0, layout[node].1.clone())) };
    let copy = |a: usize, next: Next, previous_flags: u16| -> Result<Line, ConversionError> {
        let answer = &cx.answers[a];
        let keep = answer.flags & !u16::from(START_SCENE_ON_END | REQUIRES_PLAYER_ACTIVATION | END_RUNNING_SCENE) | previous_flags;
        let (flags, jump) = match next {
            Next::End => (keep | u16::from(END_RUNNING_SCENE), None),
            Next::Plain => (keep, None),
            Next::Node(node) => (keep | u16::from(START_SCENE_ON_END), jump_to(node)),
            Next::FollowUp(list) => (keep | u16::from(START_SCENE_ON_END), Some((scene_raw, follow_up_layout[list].0, follow_up_layout[list].1.clone()))),
        };
        let mut clauses = line_clauses(answer, latch, gate(a));
        clauses.extend(quest_clauses(answer, latch));
        let id = cx.line_id(answer)?;
        let (stage, end_stage) = (said.get(&answer.local).copied(), said_by.get(&a).copied());
        Ok(Line { id, flags, shared: answer.carried.is_none().then_some(answer.raw), carried: answer.carried.clone(), clauses, jump, stage, end_stage, ..Line::default() })
    };
    let resume = match resumable.is_empty() {
        true => None,
        false => Some((global(host, &format!("{speaker}|resume_list"), &format!("{edid}_Resume"))?, global(host, &format!("{speaker}|resume_stage"), &format!("{edid}_ResumeStage"))?)),
    };
    let pad = topic(host, quest, &format!("{speaker}|pad"), None, SCENE_TOPIC, 50.0, Vec::new())?;
    // One "Goodbye." row over every closing line: XDI gives a slot's last player line the NPC lines
    // from its index on (`BuildDialogueMap`) and says the first that passes, or one of a Random group, which a Random
    // End or the next plain line closes (XDI 1.11.240 `GetNPCInfo`, `XDI.dll+51D0`); the silent line closes the last.
    let mut npc_goodbyes = goodbye_answers.iter().map(|&a| copy(a, Next::End, 0)).collect::<Result<Vec<Line>, _>>()?;
    counts.copies += npc_goodbyes.len();
    npc_goodbyes.push(Line { id: "closer".into(), flags: u16::from(END_RUNNING_SCENE), text: Some(" ".into()), ..Line::default() });
    let player_goodbye = vec![Line { id: "goodbye".into(), text: Some("Goodbye.".into()), prompt: Some("Goodbye.".into()), ..Line::default() }];
    let goodbye = (
        topic(host, quest, &format!("{speaker}|goodbye|player"), None, SCENE_TOPIC, 50.0, player_goodbye)?,
        topic(host, quest, &format!("{speaker}|goodbye|npc"), None, SCENE_TOPIC, 50.0, npc_goodbyes)?,
    );
    let back = if plan.nodes.len() > 1 {
        let text = "Let's talk about something else.";
        let line = Line { id: "back".into(), flags: u16::from(START_SCENE_ON_END), text: Some(text.into()), prompt: Some(text.into()), jump: jump_to(0), ..Line::default() };
        topic(host, quest, &format!("{speaker}|back"), None, SCENE_TOPIC, 50.0, vec![line])?
    } else {
        pad
    };

    let mut actions: Vec<(u32, [u32; 8])> = Vec::new();
    for (i, (phase, _)) in layout.iter().enumerate() {
        let topics = &plan.nodes[i];
        let node = if i == 0 { "top".to_string() } else { cx.source.forms_of(topics)? };
        let (mut list_player, mut list_npc) = (Vec::new(), Vec::new());
        let mut own_goodbyes: Vec<Vec<Clause>> = Vec::new();
        let resumes = resumable.iter().find(|&&(node, _)| node == i).zip(resume);
        for topic_id in topics {
            let mut earlier: Vec<Vec<Clause>> = Vec::new();
            for &a in &plan.rows[topic_id] {
                let own = player_side(&line_clauses(&cx.answers[a], latch, gate(a)));
                let mut exclusive = own.clone();
                // The topic's answers share its quest, so the earlier ones are excluded without its conditions.
                exclusive.extend(player_side(&quest_clauses(&cx.answers[a], latch)));
                for e in &earlier {
                    exclusive.extend(not(e).unwrap_or_default());
                }
                exclusive.extend(known_clause(cx, i, *topic_id));
                earlier.push(own);
                let prompt = cx.answers[a].prompt.clone();
                if prompt.as_deref().is_some_and(is_goodbye) {
                    own_goodbyes.push(exclusive.clone());
                }
                let script = resumes.map(|(_, (at, _))| resume_script(at, 0, None));
                list_player.push(Line { id: cx.line_id(&cx.answers[a])?, text: prompt.clone(), prompt, clauses: exclusive, script, ..Line::default() });
                // A listed answer is the one line under its row, and XDI never says a Random line that no Random End
                // or plain line follows under the same row.
                // shortcut: a Random group of answers says its first passing one; put the group under one row, as Goodbye's, for variety.
                let mut line = copy(a, answer_next[&a], 0)?;
                line.flags &= !RANDOM_GROUP;
                list_npc.push(line);
            }
        }
        counts.copies += list_npc.len();
        let list = (
            topic(host, quest, &format!("{speaker}|{node}|player"), None, SCENE_TOPIC, 50.0, list_player)?,
            topic(host, quest, &format!("{speaker}|{node}|npc"), None, SCENE_TOPIC, 50.0, list_npc)?,
        );
        let bye = if let Some((&(_, stage_of), (at, stage))) = resumes {
            let line = Line { id: "goodbye".into(), text: Some("Goodbye.".into()), prompt: Some("Goodbye.".into()), script: Some(resume_script(at, i, Some((stage, stage_of)))), ..Line::default() };
            (topic(host, quest, &format!("{speaker}|{node}|resume|player"), None, SCENE_TOPIC, 50.0, vec![line])?, goodbye.1)
        // A list with its own "Goodbye." would show two, so the scene's shows only when none of those passes: a quest's
        // Goodbye topic (Victor's VES01 one) passes only while its quest runs.
        } else if own_goodbyes.is_empty() {
            goodbye
        } else if own_goodbyes.iter().any(Vec::is_empty) {
            (pad, pad)
        } else {
            let clauses = own_goodbyes.iter().flat_map(|c| not(c).unwrap_or_default()).collect();
            let line = Line { id: "goodbye".into(), text: Some("Goodbye.".into()), prompt: Some("Goodbye.".into()), clauses, ..Line::default() };
            (topic(host, quest, &format!("{speaker}|{node}|goodbye|player"), None, SCENE_TOPIC, 50.0, vec![line])?, goodbye.1)
        };
        actions.push((*phase, [list.0, bye.0, pad, pad, list.1, bye.1, pad, pad]));
        actions.push((phase + 1, [pad, goodbye.0, if i == 0 { pad } else { back }, pad, pad, goodbye.1, pad, pad]));
    }

    let mut speeches: Vec<(u32, u32)> = Vec::new();
    for (answers, (phase, _)) in plan.follow_ups.iter().zip(&follow_up_layout) {
        let mut lines = answers.iter().map(|&a| copy(a, answer_next[&a], 0)).collect::<Result<Vec<Line>, _>>()?;
        lines.iter_mut().flat_map(|line| line.clauses.iter_mut().flatten()).for_each(target_is_player);
        counts.copies += lines.len();
        let locals: Vec<u32> = answers.iter().map(|&a| cx.answers[a].local).collect();
        let list = topic(host, quest, &format!("{speaker}|follow|{}", cx.source.forms_of(&locals)?), None, SCENE_TOPIC, 50.0, lines)?;
        speeches.push((*phase, list));
        actions.push((phase + 1, [pad, goodbye.0, back, pad, pad, goodbye.1, pad, pad]));
    }

    let mut lines = Vec::new();
    let mut sure = false;
    // FO4 tries every running quest's greetings on whoever the player talks to: a greeting that does not name
    // the speaker (a generic one its voice or faction passes) would start this scene for anyone it passes for.
    let named = |raw: u32, conds: &[Condition]| clauses(conds).iter().any(|clause| matches!(clause.as_slice(), [c] if c.function() == GET_IS_ID && c.param1() == raw && is_true(c) && c.run_on() == RUN_ON_SUBJECT));
    let own_id = |answer: &Answer| npc.map(|n| cx.npcs[n].raw).filter(|&raw| !named(raw, &answer.conds) && !named(raw, &answer.quest_conds)).map(|raw| vec![cond(GET_IS_ID, raw, 0, 0, 1.0)]);
    for &(a, next, gate) in conversation_next {
        let mut line = copy(a, next, 0)?;
        line.id = format!("conversation|{}", line.id);
        line.clauses.extend(own_id(&cx.answers[a]));
        line.clauses.push(vec![Condition::new(GET_GLOBAL_VALUE, gate)]);
        line.forced_alias = line.jump.is_some();
        (line.stage, line.end_stage) = (Some(TALKED_STAGE), line.stage);
        line.flags |= u16::from(REQUIRES_PLAYER_ACTIVATION);
        lines.push(line);
        counts.conversation_greetings += 1;
    }
    for &(package, a, next) in own_next {
        let mut line = copy(a, next, 0)?;
        line.id = format!("package|{}|{}", cx.source.form(package & 0x00FF_FFFF)?, line.id);
        line.clauses.extend(own_id(&cx.answers[a]));
        line.clauses.push(vec![cond(GET_IS_CURRENT_PACKAGE, package, 0, 0, 1.0)]);
        line.forced_alias = line.jump.is_some();
        (line.stage, line.end_stage) = (Some(TALKED_STAGE), line.stage);
        lines.push(line);
        counts.own_line_greetings += 1;
    }
    if let (Some(n), Some((at, stage))) = (npc, resume) {
        for &(node, stage_of) in &resumable {
            let mut same_stage = cond(GET_STAGE, stage_of, 0, 0, 0.0);
            same_stage.subs[0].data[0] |= USE_GLOBAL;
            same_stage.subs[0].data[4..8].copy_from_slice(&stage.to_le_bytes());
            lines.push(Line {
                id: format!("resume|{}", cx.source.forms_of(&plan.nodes[node])?),
                flags: u16::from(START_SCENE_ON_END | REQUIRES_PLAYER_ACTIVATION),
                text: Some(" ".into()),
                clauses: vec![vec![cond(GET_IS_ID, cx.npcs[n].raw, 0, 0, 1.0)], vec![cond(GET_GLOBAL_VALUE, at, 0, 0, node as f32)], vec![Condition::new(GET_QUEST_RUNNING, stage_of)], vec![same_stage]],
                jump: jump_to(node),
                forced_alias: true,
                stage: Some(TALKED_STAGE),
                ..Line::default()
            });
        }
    }
    for &(g, next) in greeting_next {
        let answer = &cx.answers[g];
        if let Some(n) = npc {
            let rest: Vec<&Condition> = answer.conds.iter().chain(&answer.quest_conds).filter(|c| !(c.function() == GET_IS_ID && c.param1() == cx.npcs[n].raw && is_true(c))).collect();
            sure |= rest.is_empty();
        }
        let own = own_id(answer);
        let mut line = copy(g, next, 0)?;
        line.clauses.extend(own.clone());
        line.forced_alias = line.jump.is_some();
        if latch.is_some() {
            (line.stage, line.end_stage) = (Some(TALKED_STAGE), line.stage.filter(|_| !said_later.contains(&g)));
        }
        if !force_greets.is_empty() {
            let mut twin = copy(g, next, 0)?;
            twin.id = format!("twin|{}", twin.id);
            twin.clauses.extend(own);
            twin.clauses.push(force_greets.iter().map(|&p| cond(GET_IS_CURRENT_PACKAGE, p, 0, 0, 1.0)).collect());
            twin.forced_alias = line.forced_alias;
            (twin.stage, twin.end_stage) = (line.stage, line.end_stage);
            lines.push(twin);
            counts.force_greet_twins += 1;
        }
        line.flags |= u16::from(REQUIRES_PLAYER_ACTIVATION);
        lines.push(line);
    }
    counts.copies += lines.len();
    match npc {
        Some(n) => {
            if !sure {
                lines.push(Line {
                    id: "fallback".into(),
                    flags: u16::from(START_SCENE_ON_END | REQUIRES_PLAYER_ACTIVATION),
                    text: Some(" ".into()),
                    clauses: vec![vec![cond(GET_IS_ID, cx.npcs[n].raw, 0, 0, 1.0)]],
                    jump: jump_to(0),
                    forced_alias: true,
                    stage: Some(TALKED_STAGE),
                    ..Line::default()
                });
                counts.fallbacks += 1;
            }
            topic(host, quest, &format!("{speaker}|greeting"), Some(&format!("{edid}_Greeting")), GREETING_TOPIC, TALK_PRIORITY, lines)?;
        }
        None => {
            // FO4 says the first passing INFO of a quest's Greeting topics, in topic then INFO order (topic
            // priority is not read), so the openers go last in the greeting topic, after every greeting.
            let greeting_lines = lines.len();
            for topic_id in plan.nodes[0].clone() {
                for &a in &plan.rows[&topic_id] {
                    let mut clauses = line_clauses(&cx.answers[a], None, gate(a));
                    clauses.extend(quest_clauses(&cx.answers[a], None));
                    clauses.extend(known_clause(cx, 0, topic_id));
                    lines.push(Line {
                        id: format!("opener|{}", cx.line_id(&cx.answers[a])?),
                        flags: u16::from(START_SCENE_ON_END | REQUIRES_PLAYER_ACTIVATION),
                        text: Some(" ".into()),
                        clauses,
                        jump: jump_to(0),
                        forced_alias: true,
                        ..Line::default()
                    });
                }
            }
            counts.fallbacks += lines.len() - greeting_lines;
            topic(host, quest, &format!("{speaker}|greeting"), Some(&format!("{edid}_Greeting")), GREETING_TOPIC, GENERIC_PRIORITY, lines)?;
        }
    }

    add_said_stages(host, quest, said.len());
    let dialogue_distance = (!force_greets.is_empty()).then_some(FORCE_GREET_DIALOGUE_DISTANCE);
    let speaker_starts = !force_greets.is_empty() || !conversation_next.is_empty();
    let flags = if speaker_starts { SCENE_FLAGS | PREVENT_PLAYER_EXIT } else { SCENE_FLAGS };
    host.add(scene_record(scene_key, edid, flags, &phases, &actions, &speeches, host.raw(quest), cx.keyword, cx.hold, dialogue_distance), Parent::QuestOf(quest))
}

/// A scene's dialogue action has no player slot to make the player the target.
fn target_is_player(c: &mut Condition) {
    let d = &mut c.subs[0].data;
    if u32_at(d, 20) == Some(RUN_ON_TARGET) {
        d[20..24].copy_from_slice(&RUN_ON_REFERENCE.to_le_bytes());
        d[24..28].copy_from_slice(&PLAYER_REF.to_le_bytes());
    }
}

/// A response's conditions as its copy runs them: the topic's quest must run (the copy sits in another
/// quest), in a talk scene `GetTalkedToPC` on the speaker reads the talk quest's stage, and a Say Once
/// response waits for its said stage (`said`: quest, stage).
fn line_clauses(answer: &Answer, latch: Option<u32>, said: Option<(u32, u16)>) -> Vec<Clause> {
    let mut out = talk_clauses(&answer.conds, latch);
    if answer.quest != 0 {
        out.push(vec![Condition::new(GET_QUEST_RUNNING, answer.quest)]);
    }
    out.extend(said.map(|(quest, stage)| vec![not_said(quest, stage)]));
    out
}

fn quest_clauses(answer: &Answer, latch: Option<u32>) -> Vec<Clause> {
    talk_clauses(&answer.quest_conds, latch)
}

fn talk_clauses(conds: &[Condition], latch: Option<u32>) -> Vec<Clause> {
    let conds: Vec<Condition> = conds
        .iter()
        .map(|c| match latch {
            Some(quest) => {
                let mut c = c.clone();
                talked_to_stage(&mut c.subs[0].data, quest);
                c
            }
            None => c.clone(),
        })
        .collect();
    clauses(&conds)
}

fn talked_to_stage(ctda: &mut [u8], quest: u32) -> bool {
    let talked = ctda.len() >= 24 && u16::from_le_bytes([ctda[8], ctda[9]]) == GET_TALKED_TO_PC && u32::from_le_bytes(ctda[20..24].try_into().unwrap()) == RUN_ON_SUBJECT;
    if talked {
        ctda[8..10].copy_from_slice(&GET_STAGE_DONE.to_le_bytes());
        ctda[12..16].copy_from_slice(&quest.to_le_bytes());
        ctda[16..20].copy_from_slice(&u32::from(TALKED_STAGE).to_le_bytes());
    }
    talked
}

/// `package` with its `GetTalkedToPC` conditions read from the talk quest's talked stage, as the speaker's copies
/// read it, so a force greet gated on it stops once the greeting played. None when the package has none.
fn talked_reads_stage(mut package: Rec, quest: u32) -> Option<Rec> {
    let mut changed = false;
    for sub in package.subs.iter_mut().filter(|s| s.sig == *b"CTDA") {
        changed |= talked_to_stage(&mut sub.data, quest);
    }
    changed.then_some(package)
}

#[allow(clippy::too_many_arguments)]
fn scene_record(key: FormKey, edid: &str, flags: u32, phases: &[String], actions: &[(u32, [u32; 8])], speeches: &[(u32, u32)], quest_raw: u32, keyword: u32, hold: u32, dialogue_distance: Option<f32>) -> B {
    let mut b = B::new(b"SCEN", key).zstring(b"EDID", edid).u32(b"FNAM", flags);
    for name in phases {
        b = b.raw(b"HNAM", []).zstring(b"NAM0", name).raw(b"NEXT", []).raw(b"NEXT", []).u32(b"WNAM", 350).raw(b"HNAM", []);
    }
    // Death End, Combat End.
    b = b.u32(b"ALID", SPEAKER_ALIAS as u32).u32(b"LNAM", RUN_ONLY_SCENE_PACKAGES).u32(b"DNAM", 0x0A);
    for (index, (phase, slots)) in actions.iter().enumerate() {
        b = b.u16(b"ANAM", PLAYER_DIALOGUE_ACTION).zstring(b"NAM0", "").u32(b"ALID", SPEAKER_ALIAS as u32).u32(b"INAM", index as u32 + 1).u32(b"FNAM", ACTION_FLAGS).u32(b"SNAM", *phase).u32(b"ENAM", *phase);
        for (slot, value) in SLOTS.iter().map(|(player, _)| *player).chain(SLOTS.iter().map(|(_, npc)| *npc)).zip(slots) {
            b = b.u32(slot, *value);
        }
        b = b.u32(b"DTGT", SPEAKER_ALIAS as u32).raw(b"ANAM", []);
    }
    for (index, (phase, topic)) in speeches.iter().enumerate() {
        b = b.u16(b"ANAM", DIALOGUE_ACTION).zstring(b"NAM0", "").u32(b"ALID", SPEAKER_ALIAS as u32).u32(b"INAM", (actions.len() + index) as u32 + 1).u32(b"FNAM", ACTION_FLAGS).u32(b"SNAM", *phase).u32(b"ENAM", *phase);
        // Looping max and min as vanilla writes them, no headtrack alias.
        b = b.u32(b"DATA", *topic).raw(b"DMAX", 10f32.to_le_bytes()).raw(b"DMIN", 1f32.to_le_bytes()).u32(b"HTID", u32::MAX).raw(b"ANAM", []);
    }
    let last_phase = phases.len() as u32 - 1;
    let spoken = (actions.len() + speeches.len()) as u32;
    b = b.u16(b"ANAM", PACKAGE_ACTION).zstring(b"NAM0", "").u32(b"ALID", SPEAKER_ALIAS as u32).u32(b"INAM", spoken + 1);
    b = b.u32(b"FNAM", IGNORE_FOR_COMPLETION).u32(b"SNAM", 0).u32(b"ENAM", last_phase).u32(b"PNAM", hold).raw(b"ANAM", []);
    b = b.u32(b"PNAM", quest_raw).u32(b"INAM", spoken + 2).raw(b"VNAM", [3u32; 4].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
    if let Some(distance) = dialogue_distance {
        b = b.raw(b"ACTV", distance.to_le_bytes());
    }
    b.u32(b"KSIZ", 1)
        .u32(b"KWDA", keyword)
        .u32(b"XNAM", 0)
}

/// The scene's hold package: Travel (`Fallout4.esm:002CB0`) to near self, radius 0, while in a scene and not
/// sitting, so a seated speaker stays seated.
fn hold_package(key: FormKey, editor_id: &str) -> B {
    let b = B::new(b"PACK", key)
        .zstring(b"EDID", editor_id)
        // Package type, Run; interrupts Observe Combat Behavior, Friendly Fire Comments, Aggro Radius Behavior.
        .raw(b"PKDT", [0, 0, 0, 0, 0x12, 0, 2, 0, 0x64, 0, 0, 0])
        .raw(b"PSDT", [0, 0xFF, 0, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0]);
    let mut b = write_clauses(b, &[vec![cond(IS_IN_SCENE, 0, 0, 0, 1.0)], vec![cond(GET_SITTING, 0, 0, 0, 0.0)]])
        .raw(b"PKCU", [4, TRAVEL_TEMPLATE, 1].iter().flat_map(|v: &u32| v.to_le_bytes()).collect::<Vec<u8>>())
        .zstring(b"ANAM", "Location")
        .raw(b"PLDT", [12u32, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
    for value in [0u8, 1, 0] {
        b = b.zstring(b"ANAM", "Bool").raw(b"CNAM", [value]);
    }
    for input in [1u8, 3, 5, 7] {
        b = b.raw(b"UNAM", [input]);
    }
    b = b.raw(b"XNAM", [4]);
    for event in [b"POBA", b"POEA", b"POCA"] {
        b = b.raw(event, []).u32(b"INAM", 0).raw(b"PDTO", [0; 8]);
    }
    b
}

#[cfg(test)]
mod tests {
    use super::super::dialogue_menu::{SharedAnswer, SAY_ONCE};
    use super::*;
    use conv_core::plugin::{Sig, Sub};

    const PLUGIN: u32 = 0x0800_0000;
    const MS11: u32 = 0x1A2924;
    const LUCAS: u32 = 0x18EAAF;
    const LUCAS_FORCE_GREET: u32 = 0x01E95E;
    const LUCAS_GREETING: u32 = 0x03DA1D;
    const GREETING_MS11: u32 = 0x51DE79;
    const GOODBYE: u32 = 0x0000C9;
    const OWNER: FormKey = FormKey { plugin: 0, local: 0x7000 };
    const NAMES: MenuNames<'static> = MenuNames { prefix: "T", tag: "test" };

    type Added = (Sig, u32, Option<u32>, Vec<Sub>);

    #[derive(Default)]
    struct Host {
        records: FxHashMap<u32, Rec>,
        next: u32,
        ids: conv_core::converter_ids::ConverterIds,
        added: Vec<Added>,
        carried: Vec<(u32, u32)>,
    }

    fn rec(sig: &Sig, local: u32, subs: Vec<(&Sig, Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id: PLUGIN | local, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() }
    }

    fn z(text: &str) -> Vec<u8> {
        [text.as_bytes(), &[0]].concat()
    }

    fn raw(local: u32) -> u32 {
        PLUGIN | local
    }

    impl Host {
        fn dial(&mut self, local: u32, quest: u32, full: &str) {
            let mut subs = vec![(b"PNAM", 50f32.to_le_bytes().to_vec()), (b"QNAM", raw(quest).to_le_bytes().to_vec()), (b"DATA", vec![0, 2, 14, 0])];
            if !full.is_empty() {
                subs.insert(0, (b"FULL", z(full)));
            }
            self.records.insert(raw(local), rec(b"DIAL", local, subs));
        }

        fn info(&mut self, local: u32, flags: u16, conds: &[Condition]) {
            let mut subs = vec![(b"ENAM", [flags.to_le_bytes(), [0, 0]].concat()), (b"NAM1", z("line"))];
            subs.extend(conds.iter().map(|c| (b"CTDA", c.ctda().to_vec())));
            self.records.insert(raw(local), rec(b"INFO", local, subs));
        }

        fn npc(&mut self, local: u32, edid: &str, packages: &[u32]) {
            let mut subs = vec![(b"EDID", z(edid))];
            subs.extend(packages.iter().map(|p| (b"PKID", raw(*p).to_le_bytes().to_vec())));
            self.records.insert(raw(local), rec(b"NPC_", local, subs));
        }

        fn force_greet(&mut self, local: u32) {
            self.force_greet_on(local, FORCE_GREET_TEMPLATE);
        }

        fn force_greet_on(&mut self, local: u32, template: u32) {
            self.records.insert(raw(local), rec(b"PACK", local, vec![(b"PKCU", [24u32, template, 11].iter().flat_map(|v| v.to_le_bytes()).collect())]));
        }

        fn by_edid(&self, edid: &str) -> &Added {
            self.added.iter().find(|r| r.3.iter().any(|s| s.sig == *b"EDID" && s.data == z(edid))).unwrap_or_else(|| panic!("{edid}"))
        }

        fn children(&self, parent_raw: u32) -> Vec<&[Sub]> {
            self.added.iter().filter(|r| r.2.map(|p| PLUGIN | p) == Some(parent_raw)).map(|r| r.3.as_slice()).collect()
        }

        fn scenes(&self) -> Vec<&[Sub]> {
            self.added.iter().filter(|r| r.0 == *b"SCEN").map(|r| r.3.as_slice()).collect()
        }
    }

    impl MenuOutput for Host {
        fn allocate_keyed(&mut self, key: &ConverterKey) -> Result<FormKey, ConversionError> {
            let next = &mut self.next;
            let local = self.ids.resolve(key, "T.esp", |_| false, || {
                *next += 1;
                Some(0x90_0000 + *next)
            });
            Ok(FormKey { plugin: 0, local: local.map_err(ConversionError::InvalidData)? })
        }

        fn raw(&self, key: FormKey) -> u32 {
            PLUGIN | key.local
        }

        fn target(&self, local: u32) -> Option<u32> {
            self.records.contains_key(&raw(local)).then_some(raw(local))
        }

        fn read(&self, raw: u32) -> Option<Rec> {
            self.records.get(&raw).cloned().or_else(|| self.added.iter().find(|r| PLUGIN | r.1 == raw).map(|r| rec(&r.0, r.1, r.3.iter().map(|s| (&s.sig, s.data.clone())).collect())))
        }

        fn add(&mut self, b: B, parent: Parent) -> Result<(), ConversionError> {
            let parent = match parent {
                Parent::TopLevel => None,
                Parent::Quest => Some(OWNER.local),
                Parent::QuestOf(key) | Parent::Topic(key) => Some(key.local),
            };
            self.added.push((b.signature(), b.key().local, parent, b.plain_subs()));
            Ok(())
        }

        fn commit(&mut self, recs: Vec<Rec>) {
            for rec in recs {
                match self.added.iter_mut().find(|r| PLUGIN | r.1 == rec.form_id) {
                    Some(added) => added.3 = rec.subs,
                    None => {
                        self.records.insert(rec.form_id, rec);
                    }
                }
            }
        }

        fn xdi_keyword(&self) -> Option<u32> {
            Some(0x0700_0800)
        }

        fn carried(&mut self, copy: u32, original: u32) {
            self.carried.push((copy, original));
        }
    }

    fn get(subs: &[Sub], sig: &Sig) -> Option<u32> {
        subs.iter().find(|s| s.sig == *sig).and_then(|s| u32_at(&s.data, 0))
    }

    fn text(subs: &[Sub], sig: &Sig) -> Option<String> {
        subs.iter().find(|s| s.sig == *sig).map(|s| String::from_utf8_lossy(&s.data).trim_end_matches('\0').to_string())
    }

    fn ctdas(subs: &[Sub]) -> Vec<(u16, u32, f32)> {
        subs.iter().filter(|s| s.sig == *b"CTDA").map(|s| (u16::from_le_bytes([s.data[8], s.data[9]]), u32_at(&s.data, 12).unwrap(), f32::from_le_bytes(s.data[4..8].try_into().unwrap()))).collect()
    }

    fn flags(subs: &[Sub]) -> u16 {
        let d = &subs.iter().find(|s| s.sig == *b"ENAM").unwrap().data;
        u16::from_le_bytes([d[0], d[1]])
    }

    fn layout(scene: &[Sub]) -> (Vec<String>, Vec<(u32, Vec<u32>)>) {
        let mut phases = Vec::new();
        let mut actions = Vec::new();
        let mut in_phase = false;
        let mut action: Option<(u32, Vec<u32>)> = None;
        for s in scene {
            match &s.sig {
                b"HNAM" => in_phase = !in_phase,
                b"NAM0" if in_phase => phases.push(String::from_utf8_lossy(&s.data).trim_end_matches('\0').to_string()),
                b"ANAM" if s.data.len() == 2 => action = Some((0, Vec::new())),
                b"SNAM" if action.is_some() => action.as_mut().unwrap().0 = u32_at(&s.data, 0).unwrap(),
                b"PTOP" | b"NTOP" | b"NETO" | b"QTOP" | b"NPOT" | b"NNGT" | b"NNUT" | b"NQUT" => action.as_mut().unwrap().1.push(u32_at(&s.data, 0).unwrap()),
                b"ANAM" if s.data.is_empty() => actions.push(action.take().unwrap()),
                _ => {}
            }
        }
        (phases, actions)
    }

    fn is_resume(line: &[Sub]) -> bool {
        line.iter().any(|s| s.sig == *b"CTDA" && s.data[8..10] == GET_STAGE.to_le_bytes() && s.data[0] & USE_GLOBAL != 0)
    }

    fn greeting_lines<'h>(host: &'h Host, edid: &str) -> Vec<&'h [Sub]> {
        host.children(PLUGIN | host.by_edid(edid).1).into_iter().filter(|line| !is_resume(line)).collect()
    }

    fn slots_at(actions: &[(u32, Vec<u32>)], phase: u32) -> &[u32] {
        &actions.iter().find(|(p, _)| *p == phase).unwrap().1
    }

    fn is_id(npc: u32) -> Condition {
        cond(GET_IS_ID, raw(npc), 0, 0, 1.0)
    }

    fn stages(quest: &[Sub]) -> Vec<u16> {
        quest.iter().filter(|s| s.sig == *b"INDX").map(|s| u16::from_le_bytes([s.data[0], s.data[1]])).collect()
    }

    fn stage_tests(subs: &[Sub]) -> Vec<(u32, u32, u8, f32)> {
        let tests = subs.iter().filter(|s| s.sig == *b"CTDA" && s.data[8..10] == GET_STAGE_DONE.to_le_bytes());
        tests.map(|s| (u32_at(&s.data, 12).unwrap(), u32_at(&s.data, 16).unwrap(), s.data[0] >> 5, f32::from_le_bytes(s.data[4..8].try_into().unwrap()))).collect()
    }

    fn tiqs_of(subs: &[Sub]) -> Option<Vec<u8>> {
        subs.iter().find(|s| s.sig == *b"TIQS").map(|s| s.data.clone())
    }

    fn passes(subs: &[Sub], value: impl Fn(u16, u32, u32) -> f32) -> bool {
        let conds: Vec<Condition> = subs.iter().filter(|s| s.sig == *b"CTDA").map(|s| Condition { subs: vec![s.clone()] }).collect();
        clauses(&conds).iter().all(|clause| {
            clause.iter().any(|c| {
                let d = c.ctda();
                let (x, y) = (value(c.function(), c.param1(), u32_at(d, 16).unwrap()), f32::from_le_bytes(d[4..8].try_into().unwrap()));
                [x == y, x != y, x > y, x >= y, x < y, x <= y][usize::from(d[0] >> 5)]
            })
        })
    }

    /// Sunny Smiles (`104E84`): her Say Once greeting offers a top-level topic whose only answer is Say Once.
    fn sunny() -> (Host, MenuSource) {
        let mut host = Host::default();
        let (sunny, freeform, greeting) = (0x104E84, 0x104C66, 0x51DDDA);
        host.npc(sunny, "GSSunnySmiles", &[]);
        host.dial(greeting, freeform, "GREETING");
        host.info(0x104E7E, u16::from(SAY_ONCE), &[is_id(sunny)]);
        let mut source = MenuSource { blocking: vec![greeting], top_level: vec![0x10A1E1], npcs: vec![sunny], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(greeting, vec![0x104E7E]);
        source.links.insert(0x104E7E, (false, vec![0x10A1E1, 0x104E61]));
        for (topic, answer, flags, prompt) in [(0x10A1E1, 0x10A1E4, u16::from(SAY_ONCE), "Doc Mitchell said you could teach me to survive in the desert."), (0x104E61, 0x104E7B, 0, "Goodbye.")] {
            host.dial(topic, freeform, prompt);
            host.info(answer, flags, &[is_id(sunny)]);
            source.infos_by_topic.insert(topic, vec![answer]);
        }
        source.links.insert(0x104E7B, (true, vec![]));
        (host, source)
    }

    /// Lucas Simms (`18EAAF`): MS11's first-meeting greeting offering three choices, and his force-greet package.
    fn lucas() -> (Host, MenuSource) {
        let mut host = Host::default();
        host.npc(LUCAS, "LucasSimms", &[LUCAS_FORCE_GREET]);
        host.records.insert(raw(0x3000), rec(b"PACK", 0x3000, vec![(b"EDID", z(GREET_FROM_LOCATION))]));
        host.force_greet_on(LUCAS_FORCE_GREET, raw(0x3000));
        host.npc(0x2000, "MegatonSettler", &[]);
        host.dial(GREETING_MS11, MS11, "GREETING");
        host.dial(GOODBYE, MS11, "GOODBYE");
        host.info(LUCAS_GREETING, u16::from(SAY_ONCE), &[is_id(LUCAS), cond(GET_TALKED_TO_PC, 0, 0, 0, 0.0)]);
        host.info(0x0204, 0, &[is_id(LUCAS)]);
        let mut source = MenuSource { blocking: vec![GREETING_MS11], goodbyes: vec![GOODBYE], npcs: vec![LUCAS, 0x2000], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(GREETING_MS11, vec![LUCAS_GREETING]);
        source.infos_by_topic.insert(GOODBYE, vec![0x0204]);
        source.links.insert(LUCAS_GREETING, (false, vec![0x3B80, 0x3B7F, 0x3B7E]));
        let choices = [(0x3B80, 0x1A27DD, "Nice town you got here, sheriff. It's a pleasure to meet you."), (0x3B7F, 0x3B83, "Pffft. Nice hat, Calamity Jane."), (0x3B7E, 0x3B84, "<Say nothing.>")];
        for (topic, answer, prompt) in choices {
            host.dial(topic, MS11, prompt);
            host.info(answer, 0, &[is_id(LUCAS)]);
            source.infos_by_topic.insert(topic, vec![answer]);
        }
        source.links.insert(0x1A27DD, (false, vec![0x3D9E8, 0x3D9E7, 0x3D9E6]));
        for (topic, answer) in [(0x3D9E8, 0x3D9F8), (0x3D9E7, 0x3D9F7), (0x3D9E6, 0x3D9F6)] {
            host.dial(topic, MS11, "next");
            host.info(answer, 0, &[is_id(LUCAS)]);
            source.infos_by_topic.insert(topic, vec![answer]);
        }
        source.links.insert(0x3D9F6, (true, vec![]));
        (host, source)
    }

    #[test]
    fn lucas_first_meeting_is_one_talk_scene_greeted_through_copies() {
        let (mut host, source) = lucas();
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let quest = host.by_edid("T_Dlg_LucasSimms");
        let dnam = &quest.3.iter().find(|s| s.sig == *b"DNAM").unwrap().data;
        assert_eq!(u16::from_le_bytes([dnam[0], dnam[1]]), 0x0011, "start-game enabled like vanilla dialogue quests");
        assert_eq!(text(&quest.3, b"ALID").as_deref(), Some("Speaker"));
        assert!(quest.3.iter().any(|s| s.sig == *b"INDX" && s.data[..2] == TALKED_STAGE.to_le_bytes()));
        let scenes = host.scenes();
        assert_eq!(scenes.len(), 1, "one scene per talkable NPC; no answer or hub scenes, no generic scene without generic dialogue");
        let (phases, actions) = layout(scenes[0]);
        assert_eq!(phases, ["TOP", "TOP_none", "N1_003B80", "N1_003B80_none", "N2_03D9E8", "N2_03D9E8_none", "END"], "no wheel pages: XDI lists every node");
        assert!(actions.iter().all(|(_, slots)| slots.iter().all(|&s| s != 0)), "every slot names a topic");
        // XDI lists the three choices in one player topic, Goodbye in the next slot.
        let list = slots_at(&actions, 2);
        let prompts: Vec<String> = host.children(list[0]).iter().map(|l| text(l, b"RNAM").unwrap()).collect();
        assert_eq!(prompts, ["Nice town you got here, sheriff. It's a pleasure to meet you.", "Pffft. Nice hat, Calamity Jane.", "<Say nothing.>"]);
        assert_eq!(text(host.children(list[1])[0], b"RNAM").as_deref(), Some("Goodbye."));
        let answers = host.children(list[4]);
        assert_eq!(answers.iter().map(|s| get(s, b"DNAM").unwrap()).collect::<Vec<_>>(), [raw(0x1A27DD), raw(0x3B83), raw(0x3B84)]);
        let answer = answers[0];
        assert!(!answer.iter().any(|s| s.sig == *b"NAM1"), "the copy says the original's response");
        assert_eq!((get(answer, b"TSCE").is_some(), get(answer, b"INTV"), text(answer, b"NAM0").as_deref()), (true, Some(4), Some("N2_03D9E8")), "1a continues to its own choices");
        assert_eq!(flags(answer) & u16::from(START_SCENE_ON_END), 1);
        let to_top = answers[1];
        assert_eq!((get(to_top, b"INTV"), text(to_top, b"NAM0").as_deref()), (Some(0), Some("TOP")), "an answer without choices returns to TOP");
        let ends = host.children(slots_at(&actions, 4)[4])[2];
        assert_eq!((get(ends, b"DNAM"), flags(ends) & u16::from(END_RUNNING_SCENE) != 0, get(ends, b"TSCE")), (Some(raw(0x3D9F6)), true, None));
        let goodbyes = host.children(list[5]);
        assert_eq!(get(goodbyes[0], b"DNAM"), Some(raw(0x0204)));
        assert!(goodbyes.iter().all(|g| flags(g) & u16::from(END_RUNNING_SCENE) != 0));
        {
            let (mut host, source) = lucas();
            build(&mut host, &source, &NAMES, OWNER).unwrap();
            let quest_raw = PLUGIN | host.by_edid("T_Dlg_LucasSimms").1;
            let greeting = host.by_edid("T_Talk_LucasSimms_Greeting");
            assert_eq!(text(&greeting.3, b"SNAM").as_deref(), Some("GREE"));
            let lines = greeting_lines(&host, "T_Talk_LucasSimms_Greeting");
            assert_eq!(lines.len(), 3, "force-greet twin, the greeting, the silent opener");
            let (twin, normal, fallback) = (lines[0], lines[1], lines[2]);
            for line in [twin, normal] {
                assert_eq!(get(line, b"DNAM"), Some(raw(LUCAS_GREETING)));
                assert_eq!((text(line, b"NAM0").as_deref(), get(line, b"INTV"), get(line, b"ALFA")), (Some("N1_003B80"), Some(2), Some(0)));
                assert_eq!(line.iter().find(|s| s.sig == *b"TIQS").unwrap().data, [10, 0, 100, 0], "says the first meeting happened, then that the Say Once greeting was said");
                let conds = ctdas(line);
                assert!(conds.contains(&(GET_STAGE_DONE, quest_raw, 0.0)), "GetTalkedToPC == 0 reads the talk quest's stage");
                assert!(!conds.iter().any(|c| c.0 == GET_TALKED_TO_PC));
                assert!(conds.contains(&(GET_QUEST_RUNNING, raw(MS11), 1.0)), "the copy needs the original's quest running");
            }
            assert_eq!(flags(twin) & u16::from(REQUIRES_PLAYER_ACTIVATION), 0, "a force greet needs no activation");
            assert_eq!(flags(twin) & u16::from(SAY_ONCE), u16::from(SAY_ONCE), "Say Once only as the greeting itself is");
            assert!(ctdas(twin).contains(&(GET_IS_CURRENT_PACKAGE, raw(LUCAS_FORCE_GREET), 1.0)));
            let latch = host.by_edid(&format!("T_GreetSpent_{LUCAS_FORCE_GREET:06X}"));
            assert_eq!(ctdas(&host.records[&raw(LUCAS_FORCE_GREET)].subs)[0], (GET_GLOBAL_VALUE, PLUGIN | latch.1, 0.0), "the package's first condition");
            assert_ne!(flags(normal) & u16::from(REQUIRES_PLAYER_ACTIVATION), 0);
            assert!(!ctdas(normal).iter().any(|c| c.0 == GET_IS_CURRENT_PACKAGE));
            assert_eq!((text(fallback, b"NAM0").as_deref(), ctdas(fallback)), (Some("TOP"), vec![(GET_IS_ID, raw(LUCAS), 1.0)]), "a greeting that can fail gets a silent opener last");
            assert!(!host.records[&raw(LUCAS_GREETING)].has(b"TSCE"));
            assert_eq!(host.records[&raw(GREETING_MS11)].first(b"SNAM"), Some(&b"SCEN"[..]));
            assert_eq!(host.records[&raw(GOODBYE)].first(b"SNAM"), Some(&b"SCEN"[..]));
        }
    }

    /// The King takes "Sure." and "I'm listening." with the answer that "What do I have to do?" (his first talk) holds.
    #[test]
    fn a_topic_offers_the_answer_another_topic_holds() {
        let (king, greeting) = (0x10C762, 0x51DDE0);
        let scene = |shared: bool| {
            let mut host = Host::default();
            host.npc(king, "VFSTheKing", &[]);
            host.dial(greeting, MS11, "GREETING");
            host.info(0x10EA75, 0, &[is_id(king)]);
            let mut source = MenuSource { blocking: vec![greeting], npcs: vec![king], plugin: "T.esm".into(), ..MenuSource::default() };
            source.infos_by_topic.insert(greeting, vec![0x10EA75]);
            source.links.insert(0x10EA75, (false, vec![0x11A285, 0x11A286, 0x11A284]));
            host.dial(0x113612, MS11, "What do I have to do?");
            host.dial(0x11A285, MS11, "Sure.");
            host.dial(0x11A286, MS11, "I'm listening.");
            host.dial(0x11A284, MS11, "I'm a little busy right now.");
            host.info(0x113624, u16::from(SAY_ONCE), &[is_id(king)]);
            host.info(0x11A28E, u16::from(SAY_ONCE), &[is_id(king)]);
            source.infos_by_topic.extend([(0x113612, vec![0x113624]), (0x11A284, vec![0x11A28E])]);
            source.links.extend([(0x113624, (false, vec![])), (0x11A28E, (true, vec![]))]);
            if shared {
                source.shared = [0x11A285, 0x11A286].map(|topic| SharedAnswer { topic, position: 0, info: 0x113624, goodbye: false, links: vec![] }).into();
            }
            build(&mut host, &source, &NAMES, OWNER).unwrap();
            host
        };
        let rows = |host: &Host| {
            let actions = layout(host.scenes()[0]).1;
            let list = slots_at(&actions, 2);
            let (questions, answers) = (host.children(list[0]), host.children(list[4]));
            questions.iter().zip(answers).map(|(q, a)| {
                let stage = a.iter().find(|s| s.sig == *b"TIQS").map(|s| u16::from_le_bytes([s.data[0], s.data[1]]));
                (text(q, b"RNAM").unwrap(), get(a, b"DNAM").unwrap(), stage)
            }).collect::<Vec<_>>()
        };
        let busy = ("I'm a little busy right now.".to_string(), raw(0x11A28E), Some(FIRST_SAID_STAGE));
        assert_eq!(rows(&scene(false)), [busy.clone()]);
        let said = Some(FIRST_SAID_STAGE + 1);
        assert_eq!(rows(&scene(true)), [("Sure.".into(), raw(0x113624), said), ("I'm listening.".into(), raw(0x113624), said), busy], "one said stage for the answer, and the old line keeps its own");
    }

    /// Doc Mitchell's farewell greeting goes on (`TCFU`) through the Pip-Boy line and a line chosen by the player's sex
    /// to a choice whose answer is Goodbye.
    #[test]
    fn follow_ups_are_said_with_no_list_between() {
        let (doc, greeting, outro, thanks) = (0x104C0C, 0x51DDDB, 0x1057DD, 0x15E138);
        let mut host = Host::default();
        host.npc(doc, "DocMitchell", &[]);
        host.dial(greeting, MS11, "GREETING");
        host.dial(outro, MS11, "<Doc Outro>");
        host.dial(thanks, MS11, "Thanks for patching me up, Doc.");
        let sex = |sex: u32| {
            let mut c = cond(70, sex, 0, 0, 1.0);
            c.subs[0].data[20..24].copy_from_slice(&RUN_ON_TARGET.to_le_bytes());
            c
        };
        for info in [0x1057E8, 0x1057E4, 0x1057E7, 0x15E139] {
            host.info(info, 0, &[is_id(doc)]);
        }
        host.info(0x1057E5, 0, &[sex(1), is_id(doc)]);
        host.info(0x1057E6, 0, &[sex(0), is_id(doc)]);
        let mut source = MenuSource { blocking: vec![greeting], npcs: vec![doc], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(greeting, vec![0x1057E8]);
        source.infos_by_topic.insert(outro, vec![0x1057E4, 0x1057E5, 0x1057E6, 0x1057E7]);
        source.infos_by_topic.insert(thanks, vec![0x15E139]);
        source.links.insert(0x1057E5, (false, vec![thanks]));
        source.links.insert(0x1057E6, (false, vec![thanks]));
        source.links.insert(0x1057E7, (true, vec![]));
        source.follow_ups.extend([(0x1057E8, vec![0x1057E4]), (0x1057E4, vec![0x1057E5, 0x1057E6]), (0x15E139, vec![0x1057E7])]);
        build(&mut host, &source, &NAMES, OWNER).unwrap();

        let scenes = host.scenes();
        let phases = layout(scenes[0]).0;
        assert_eq!(phases, ["TOP", "TOP_none", "N1_15E138", "N1_15E138_none", "F0_1057E4", "F0_1057E4_none", "F1_1057E5", "F1_1057E5_none", "F2_1057E7", "F2_1057E7_none", "END"]);
        let topics: Vec<u32> = scenes[0].iter().filter(|s| s.sig == *b"DATA").map(|s| u32_at(&s.data, 0).unwrap()).collect();
        let lines: Vec<Vec<(Option<u32>, Option<String>)>> = topics.iter().map(|&t| host.children(t).iter().map(|l| (get(l, b"DNAM"), text(l, b"NAM0"))).collect()).collect();
        let to = |local: u32, phase: &str| (Some(raw(local)), Some(phase.to_string()));
        assert_eq!(lines, [vec![to(0x1057E4, "F1_1057E5")], vec![to(0x1057E5, "N1_15E138"), to(0x1057E6, "N1_15E138")], vec![(Some(raw(0x1057E7)), None)]]);
        assert!(flags(host.children(topics[2])[0]) & u16::from(END_RUNNING_SCENE) != 0, "the goodbye ends the scene");
        let sex_test = host.children(topics[1])[0].iter().find(|s| s.sig == *b"CTDA" && s.data[8..10] == 70u16.to_le_bytes()).unwrap().data.clone();
        assert_eq!((u32_at(&sex_test, 20), u32_at(&sex_test, 24)), (Some(RUN_ON_REFERENCE), Some(PLAYER_REF)));
    }

    /// Fallout3.esm GOODBYE: Lucas's closing lines `01D48C`, `014F0F`, `014F10` are one Random group (the last Random
    /// End). Each sat alone under a "Goodbye." row of its own, where XDI never says a Random line: the scene ran on.
    #[test]
    fn a_random_group_of_closing_lines_stays_whole_under_goodbye_and_a_listed_answer_is_never_random() {
        let (mut host, mut source) = lucas();
        host.info(0x0204, 0x02, &[is_id(LUCAS)]);
        host.info(0x0205, 0x22, &[is_id(LUCAS)]);
        source.infos_by_topic.insert(GOODBYE, vec![0x0204, 0x0205]);
        host.info(0x3B83, 0x02, &[is_id(LUCAS)]);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let (_, actions) = layout(host.scenes()[0]);
        let list = slots_at(&actions, 2);
        assert_eq!(host.children(list[1]).len(), 1, "one Goodbye row takes every closing line");
        let goodbyes = host.children(list[5]);
        assert_eq!(goodbyes.iter().map(|g| (get(g, b"DNAM"), flags(g) & RANDOM_GROUP)).collect::<Vec<_>>(), [(Some(raw(0x0204)), 0x02), (Some(raw(0x0205)), 0x22), (None, 0)], "the group, then the plain silent line");
        assert!(goodbyes.iter().all(|g| flags(g) & u16::from(END_RUNNING_SCENE) != 0));
        assert!(host.children(list[4]).iter().all(|answer| flags(answer) & RANDOM_GROUP == 0), "one answer per row");
    }

    /// FNV's VFSTheKingFacesOffNCROfferPackage says a topic of its own, whose line offers the player's answers. Only a
    /// greeting opens them, so the package asks for one, and the King's greetings start with that line.
    #[test]
    fn a_force_greet_whose_own_topic_leads_to_choices_greets_with_it() {
        let (mut host, mut source) = lucas();
        const OFFER: u32 = 0x1563ED;
        const OFFER_LINE: u32 = 0x1563FA;
        const OTHER_PACKAGE: u32 = 0x1558D3;
        let names_topic = |topic: u32| Sub { sig: *b"PDTO", data: [0, raw(topic)].iter().flat_map(|v| v.to_le_bytes()).collect() };
        let event_topic = Sub { sig: *b"PDTO", data: vec![0; 8] };
        host.force_greet(OTHER_PACKAGE);
        for (package, topic) in [(LUCAS_FORCE_GREET, OFFER), (OTHER_PACKAGE, 0x3D9E6)] {
            host.records.get_mut(&raw(package)).unwrap().subs.extend([names_topic(topic), event_topic.clone()]);
        }
        host.npc(LUCAS, "LucasSimms", &[LUCAS_FORCE_GREET, OTHER_PACKAGE, LUCAS_FORCE_GREET]);
        host.dial(OFFER, MS11, "");
        host.info(OFFER_LINE, 0, &[]);
        source.infos_by_topic.insert(OFFER, vec![OFFER_LINE]);
        source.links.insert(OFFER_LINE, (false, vec![0x3B80, 0x3B7F]));
        source.force_greet_topics.extend([(LUCAS_FORCE_GREET, vec![OFFER]), (OTHER_PACKAGE, vec![0x3D9E6])]);
        // The settler runs it too, through a script variable: only his line says so.
        host.info(0x1563FB, 0, &[is_id(0x2000)]);
        source.infos_by_topic.get_mut(&OFFER).unwrap().push(0x1563FB);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let lines = greeting_lines(&host, "T_Talk_LucasSimms_Greeting");
        assert_eq!(lines.len(), 4, "the package's line, then the twin, the greeting and the silent opener");
        assert_eq!((get(lines[0], b"DNAM"), text(lines[0], b"NAM0").as_deref()), (Some(raw(OFFER_LINE)), Some("N2_003B80")));
        assert_eq!(flags(lines[0]) & u16::from(REQUIRES_PLAYER_ACTIVATION), 0);
        let conds = ctdas(lines[0]);
        assert!(conds.contains(&(GET_IS_CURRENT_PACKAGE, raw(LUCAS_FORCE_GREET), 1.0)) && conds.contains(&(GET_IS_ID, raw(LUCAS), 1.0)), "{conds:?}");
        let settler = host.children(PLUGIN | host.by_edid("T_Talk_MegatonSettler_Greeting").1);
        assert!(settler.iter().any(|line| get(line, b"DNAM") == Some(raw(0x1563FB)) && ctdas(line).contains(&(GET_IS_CURRENT_PACKAGE, raw(LUCAS_FORCE_GREET), 1.0))), "his line is said under the package");
        let topics = |package: u32| host.records[&raw(package)].subs.iter().filter(|s| s.sig == *b"PDTO").map(|s| s.data.clone()).collect::<Vec<_>>();
        assert_eq!(topics(LUCAS_FORCE_GREET), [[&[1, 0, 0, 0][..], b"GREE"].concat(), vec![0; 8]], "only the topic it says");
        assert_eq!(topics(OTHER_PACKAGE), [names_topic(0x3D9E6).data, vec![0; 8]], "a line with no choices is said as it is");
    }

    fn resume_of(line: &[Sub]) -> Option<(u32, i32, Option<(u32, u32)>)> {
        let vmad = Vmad::parse(&line.iter().find(|s| s.sig == *b"VMAD")?.data, (Game::Fo4, *b"INFO"))?;
        let script = vmad.scripts.iter().find(|s| s.name == RESUME_SCRIPT.as_bytes())?;
        let value = |name: &str| script.properties.iter().find(|p| p.name == name.as_bytes()).map(|p| p.value.clone());
        let object = |name: &str| match value(name) {
            Some(Value::Object(o)) => Some(o.form_id),
            _ => None,
        };
        let Some(Value::Int(node)) = value("Node") else { return None };
        Some((object("Resume")?, node, object("ResumeStage").zip(object("StageOf"))))
    }

    const DAD: u32 = 0x019CEF;
    const CG02: u32 = 0x014E84;
    const DAD_TIME_TO_GO: u32 = 0x0319BF;
    const DAD_BUTCH_FIGHT: u32 = 0x03162F;

    /// Dad (`MQDad`, `019CEF`) in CG02: a force greet gated on stage 36, a greeting that is not Say Once, and the Say Once
    /// `03162F` whose list has no Goodbye; no answer sets a stage except `031631` (`CG02.BlameButch`).
    fn dad() -> (Host, MenuSource) {
        let mut host = Host::default();
        let greeting = 0x0000C8;
        host.npc(DAD, "MQDad", &[DAD_TIME_TO_GO]);
        let pkcu = [24u32, FORCE_GREET_TEMPLATE, 11].iter().flat_map(|v| v.to_le_bytes()).collect();
        let at_36 = cond(GET_STAGE, raw(CG02), 0, 3, 36.0).ctda().to_vec();
        let package = vec![(b"EDID", z("CG02DadTellPlayerTimeToGo")), (b"PKDT", vec![0; 12]), (b"PSDT", vec![0; 12]), (b"CTDA", at_36), (b"PKCU", pkcu)];
        host.records.insert(raw(DAD_TIME_TO_GO), rec(b"PACK", DAD_TIME_TO_GO, package));
        host.dial(greeting, CG02, "GREETING");
        host.info(0x0306CA, 0, &[is_id(DAD), cond(GET_STAGE, raw(CG02), 0, 3, 36.0)]);
        host.info(DAD_BUTCH_FIGHT, u16::from(SAY_ONCE), &[is_id(DAD)]);
        let mut source = MenuSource { blocking: vec![greeting], npcs: vec![DAD], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(greeting, vec![0x0306CA, DAD_BUTCH_FIGHT]);
        source.links.insert(DAD_BUTCH_FIGHT, (false, vec![0x031624, 0x031623, 0x031622]));
        let answers = [(0x031624, 0x03162C, "First answer."), (0x031623, 0x031631, "Second answer."), (0x031622, 0x03162E, "Third answer.")];
        for (topic, answer, prompt) in answers {
            host.dial(topic, CG02, prompt);
            host.info(answer, 0, &[is_id(DAD)]);
            source.infos_by_topic.insert(topic, vec![answer]);
            source.links.insert(answer, (true, vec![]));
        }
        (host, source)
    }

    /// FO3 runs a force greet once per package start; FO4 restarts it whenever the talk scene hands Dad back. The package
    /// waits on a latch `Fusion:Geck` sets at the greeting and clears once the player has left (or the next day).
    #[test]
    fn dads_force_greet_waits_on_a_latch_and_his_butch_fight_list_is_resumed() {
        let (mut host, source) = dad();
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let latch = PLUGIN | host.by_edid("T_GreetSpent_CG02DadTellPlayerTimeToGo").1;
        let package = &host.records[&raw(DAD_TIME_TO_GO)].subs;
        let order: Vec<&[u8]> = package.iter().map(|s| &s.sig[..]).collect();
        assert_eq!(order, [&b"EDID"[..], b"PKDT", b"PSDT", b"CTDA", b"CTDA", b"PKCU"], "the latch is the first condition, in FO4's order");
        assert_eq!(ctdas(package), [(GET_GLOBAL_VALUE, latch, 0.0), (GET_STAGE, raw(CG02), 36.0)]);
        assert_eq!(package[3].data[0] & 1, 0, "ANDed with the package's own conditions");
        let lines = greeting_lines(&host, "T_Talk_MQDad_Greeting");
        let twin = lines.iter().find(|l| get(l, b"DNAM") == Some(raw(0x0306CA)) && ctdas(l).iter().any(|c| c.0 == GET_IS_CURRENT_PACKAGE)).unwrap();
        assert_eq!(flags(twin) & u16::from(SAY_ONCE | REQUIRES_PLAYER_ACTIVATION), 0, "a force greet says it each time the package runs");
        assert!(!stage_tests(twin).iter().any(|&(_, stage, _, _)| stage >= u32::from(FIRST_SAID_STAGE)), "and waits on no said stage");
        {
            let (mut host, source) = dad();
            build(&mut host, &source, &NAMES, OWNER).unwrap();
            let (resume, stage) = (PLUGIN | host.by_edid("T_Talk_MQDad_Resume").1, PLUGIN | host.by_edid("T_Talk_MQDad_ResumeStage").1);
            let (phases, actions) = layout(host.scenes()[0]);
            let node = phases.iter().position(|p| p == "N1_031624").unwrap() as u32;
            let list = slots_at(&actions, node);
            assert_eq!(host.children(list[1]).iter().map(|l| (text(l, b"RNAM"), resume_of(l))).collect::<Vec<_>>(), [(Some("Goodbye.".into()), Some((resume, 1, Some((stage, raw(CG02))))))]);
            assert!(host.children(list[0]).iter().all(|row| resume_of(row) == Some((resume, 0, None))), "an answer forgets it");
            assert_eq!(resume_of(host.children(slots_at(&actions, node + 1)[1])[0]), None, "the scene's Goodbye keeps it");

            let lines = host.children(PLUGIN | host.by_edid("T_Talk_MQDad_Greeting").1);
            let opener = lines[0];
            assert!(is_resume(opener) && flags(opener) & u16::from(REQUIRES_PLAYER_ACTIVATION) != 0);
            assert_eq!((text(opener, b"NAM0").as_deref(), get(opener, b"ALFA"), text(opener, b"NAM1").as_deref()), (Some("N1_031624"), Some(0), Some(" ")));
            assert_eq!(ctdas(opener), [(GET_IS_ID, raw(DAD), 1.0), (GET_GLOBAL_VALUE, resume, 1.0), (GET_QUEST_RUNNING, raw(CG02), 1.0), (GET_STAGE, raw(CG02), f32::from_bits(stage))], "CG02's stage == ResumeStage");
            let butch = lines.iter().find(|l| get(l, b"DNAM") == Some(raw(DAD_BUTCH_FIGHT)) && flags(l) & u16::from(REQUIRES_PLAYER_ACTIVATION) != 0).unwrap();
            assert_eq!(tiqs_of(butch), Some(vec![10, 0, 100, 0]), "no answer down the list sets a stage: the greeting is said by itself");
        }
    }

    /// Tobar (`006634`): his Say Once greeting offers a list with no Goodbye whose answers both set DLC04MQ01 to 120.
    /// Left before an answer, the spent greeting stranded the quest at 100.
    #[test]
    fn tobars_welcome_is_said_once_an_answer_down_its_list_sets_the_stage() {
        let (tobar, quest, greeting) = (0x006634, 0x005846, 0x0000C8);
        let mut host = Host::default();
        host.npc(tobar, "DLC04Tobar", &[]);
        host.dial(greeting, quest, "GREETING");
        host.info(0x0072F3, u16::from(SAY_ONCE), &[cond(GET_STAGE, raw(quest), 0, 0, 100.0), is_id(tobar)]);
        let mut source = MenuSource { blocking: vec![greeting], npcs: vec![tobar], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(greeting, vec![0x0072F3]);
        source.links.insert(0x0072F3, (false, vec![0x0080F5, 0x0080F4]));
        for (topic, answer, prompt) in [(0x0080F5, 0x0080F6, "Should I be worried? What's over there?"), (0x0080F4, 0x0080F8, "So? It's smoke.")] {
            host.dial(topic, quest, prompt);
            host.info(answer, 0, &[is_id(tobar)]);
            source.infos_by_topic.insert(topic, vec![answer]);
            source.stage_setters.insert(answer);
        }
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let quest_raw = PLUGIN | host.by_edid("T_Dlg_DLC04Tobar").1;
        let welcome = greeting_lines(&host, "T_Talk_DLC04Tobar_Greeting")[0];
        assert_eq!(get(welcome, b"DNAM"), Some(raw(0x0072F3)));
        assert_eq!(tiqs_of(welcome), Some(tiqs(Some(TALKED_STAGE), None)), "not said by itself");
        assert!(stage_tests(welcome).contains(&(quest_raw, 100, 0, 0.0)), "it still waits on its said stage");
        let (phases, actions) = layout(host.scenes()[0]);
        let list = slots_at(&actions, phases.iter().position(|p| p == "N1_0080F5").unwrap() as u32);
        for answer in host.children(list[4]) {
            assert_eq!(tiqs_of(answer), Some(tiqs(None, Some(100))), "each answer marks the welcome said when it ends");
        }
        assert_eq!(resume_of(host.children(list[1])[0]).and_then(|(_, _, stage)| stage).map(|(_, quest)| quest), Some(raw(quest)), "and its Goodbye resumes it");
    }

    /// Red (`025251`): the greeting of her rescue and the one back in Big Town offer the same lists. An answer in her cell
    /// spent the second one, and Big Trouble in Big Town never reached stage 50.
    #[test]
    fn an_answer_two_greetings_lead_to_marks_neither_of_them_said() {
        let (red, quest, greeting) = (0x025251, 0x014E94, 0x0000C8);
        let (rescue, home) = (0x02AB70, 0x02AB6F);
        let mut host = Host::default();
        host.npc(red, "Red", &[]);
        host.dial(greeting, quest, "GREETING");
        let mut source = MenuSource { blocking: vec![greeting], npcs: vec![red], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(greeting, vec![rescue, home]);
        for (line, stage) in [(rescue, 5.0), (home, 80.0)] {
            host.info(line, u16::from(SAY_ONCE), &[cond(GET_STAGE, raw(quest), 0, 0, stage), is_id(red)]);
            source.links.insert(line, (false, vec![0x0292CF]));
        }
        host.dial(0x0292CF, quest, "Is there anyone else?");
        host.info(0x02AB78, 0, &[is_id(red)]);
        source.infos_by_topic.insert(0x0292CF, vec![0x02AB78]);
        source.stage_setters.insert(0x02AB78);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        for line in greeting_lines(&host, "T_Talk_Red_Greeting").into_iter().filter(|line| get(line, b"DNAM").is_some()) {
            let said = if get(line, b"DNAM") == Some(raw(rescue)) { 100 } else { 101 };
            assert_eq!(tiqs_of(line), Some(tiqs(Some(TALKED_STAGE), Some(said))), "each marks itself");
        }
        let (phases, actions) = layout(host.scenes()[0]);
        let list = slots_at(&actions, phases.iter().position(|p| p == "N1_0292CF").unwrap() as u32);
        assert_eq!(host.children(list[4]).iter().map(|answer| tiqs_of(answer)).collect::<Vec<_>>(), [None]);
    }

    /// `StartConversation player <topic>` (VLegateScript: `VHDLegateCongratulatesYou`): the talk opens on the topic's
    /// lines, first among the greetings and only while FusionPapyrus holds its gate global at 1.
    #[test]
    fn a_script_conversation_opens_on_its_topic_while_its_gate_is_set() {
        let (mut host, mut source) = lucas();
        for (topic, answer, goodbye) in [(0x5000, 0x5001, false), (0x5100, 0x5101, true)] {
            host.dial(topic, MS11, "");
            host.info(answer, 0, &[is_id(LUCAS)]);
            source.infos_by_topic.insert(topic, vec![answer]);
            source.links.insert(answer, (goodbye, if goodbye { vec![] } else { vec![0x3D9E8, 0x3D9E7, 0x3D9E6] }));
            source.barks.insert(answer);
        }
        source.script_conversations.insert(LUCAS, vec![("MS11LucasWarning".into(), vec![0x5000]), ("MS11LucasBye".into(), vec![0x5100])]);
        let warnings = build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert!(warnings[0].ends_with("conversation_greetings=2"), "{warnings:?}");
        let gate = |name: &str| {
            let global = host.by_edid(&format!("B21_Conv_{name}"));
            assert_eq!((text(&global.3, b"FNAM").as_deref(), get(&global.3, b"FLTV")), (Some("f"), Some(0)));
            PLUGIN | global.1
        };
        let (warning, bye) = (gate("MS11LucasWarning"), gate("MS11LucasBye"));
        let lines = host.children(PLUGIN | host.by_edid("T_Talk_LucasSimms_Greeting").1);
        assert_eq!(lines.iter().map(|l| get(l, b"DNAM")).collect::<Vec<_>>()[..2], [Some(raw(0x5001)), Some(raw(0x5101))], "before every greeting");
        for (line, gate) in [(lines[0], warning), (lines[1], bye)] {
            assert!(ctdas(line).contains(&(GET_GLOBAL_VALUE, gate, 1.0)));
            assert!(ctdas(line).contains(&(GET_IS_ID, raw(LUCAS), 1.0)));
            assert_ne!(flags(line) & u16::from(REQUIRES_PLAYER_ACTIVATION), 0, "the native opens it by activation");
        }
        assert_eq!((text(lines[0], b"NAM0").as_deref(), get(lines[0], b"ALFA")), (Some("N2_03D9E8"), Some(0)));
        assert_eq!((get(lines[1], b"TSCE"), flags(lines[1]) & u16::from(END_RUNNING_SCENE)), (None, 0), "said, and the talk is over");
    }

    /// ED-E's force greet waits on `GetTalkedToPC == 0`; read from the raw flag it greeted again after every talk.
    /// A package another NPC also runs keeps the raw test: the stage is one speaker's.
    #[test]
    fn a_force_greet_on_get_talked_to_pc_reads_the_talk_quests_stage_and_a_shared_package_keeps_it() {
        let (mut host, source) = lucas();
        const SHARED_SANDBOX: u32 = 0x01E95F;
        let talked = || cond(GET_TALKED_TO_PC, 0, 0, 0, 0.0).ctda().to_vec();
        for package in [LUCAS_FORCE_GREET, SHARED_SANDBOX] {
            host.records.entry(raw(package)).or_insert_with(|| rec(b"PACK", package, vec![])).subs.push(Sub { sig: *b"CTDA", data: talked() });
        }
        host.npc(LUCAS, "LucasSimms", &[LUCAS_FORCE_GREET, SHARED_SANDBOX]);
        host.npc(0x2000, "MegatonSettler", &[SHARED_SANDBOX]);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let quest_raw = PLUGIN | host.by_edid("T_Dlg_LucasSimms").1;
        let mut stage_test = cond(GET_STAGE_DONE, quest_raw, u32::from(TALKED_STAGE), 0, 0.0).ctda().to_vec();
        stage_test[20..24].copy_from_slice(&RUN_ON_SUBJECT.to_le_bytes());
        let ctda = |package: u32| host.records[&raw(package)].subs.iter().find(|s| s.sig == *b"CTDA" && s.data[8..10] != GET_GLOBAL_VALUE.to_le_bytes()).unwrap().data.clone();
        assert_eq!(ctda(LUCAS_FORCE_GREET), stage_test, "GetStageDone talk quest 10 == 0");
        assert_eq!(ctda(SHARED_SANDBOX), talked());
    }

    /// Micky (`WaterBeggar01`): WaterBeggars' GREETING names nobody (only `GetActorValue(Variable) == 1`), answered for any beggar.
    #[test]
    fn generic_greetings_that_name_nobody_take_the_generic_scene_and_pass_for_their_speaker_only() {
        let mut host = Host::default();
        host.npc(0x0C6E90, "WaterBeggar01", &[]);
        let beggars = 0x0C6E93;
        host.dial(0x51DDB2, beggars, "GREETING");
        host.info(0x0C6E77, 0x02, &[cond(14, 0x30A, 0, 0, 1.0)]);
        let mut source = MenuSource { blocking: vec![0x51DDB2], npcs: vec![0x0C6E90], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(0x51DDB2, vec![0x0C6E77]);
        source.links.insert(0x0C6E77, (false, vec![0x0C6E6C, 0x0C6E6B]));
        for (topic, answer) in [(0x0C6E6C, 0x0C6E70), (0x0C6E6B, 0x0C6E71)] {
            host.dial(topic, beggars, "Here, have some water.");
            host.info(answer, 0, &[]);
            source.infos_by_topic.insert(topic, vec![answer]);
        }
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert!(!host.added.iter().any(|r| r.3.iter().any(|s| s.sig == *b"EDID" && s.data.starts_with(b"T_Dlg_WaterBeggar"))), "nobody is named");
        let greeting = host.by_edid("T_TalkGeneric_Greeting");
        assert_eq!(greeting.2, Some(OWNER.local), "on the support quest");
        let line = host.children(PLUGIN | greeting.1)[0];
        assert_eq!((get(line, b"DNAM"), get(line, b"ALFA"), text(line, b"NAM0").as_deref()), (Some(raw(0x0C6E77)), Some(0), Some("N1_0C6E6C")));
        assert_eq!(flags(line), 0x02 | u16::from(START_SCENE_ON_END | REQUIRES_PLAYER_ACTIVATION), "Random kept");
        assert_eq!(get(line, b"TSCE"), Some(PLUGIN | host.by_edid("T_TalkGeneric").1));
        {
            let mut host = Host::default();
            let (church, voice, generic, megaton, greeting, about) = (0x000A6E, 0x02AB62, 0x0038B2, 0x003B31, 0x0000C8, 0x2A000);
            host.records.insert(raw(church), rec(b"NPC_", church, vec![(b"EDID", z("DocChurch")), (b"VTCK", raw(voice).to_le_bytes().to_vec())]));
            host.dial(greeting, generic, "GREETING");
            host.info(0x0038C2, 0, &[cond(GET_IS_VOICE_TYPE, raw(voice), 0, 0, 1.0)]);
            host.dial(about, megaton, "What can you tell me about Megaton?");
            host.info(0x2A001, 0, &[is_id(church)]);
            let mut source = MenuSource { blocking: vec![greeting], top_level: vec![about], npcs: vec![church], plugin: "T.esm".into(), ..MenuSource::default() };
            source.infos_by_topic.insert(greeting, vec![0x0038C2]);
            source.infos_by_topic.insert(about, vec![0x2A001]);
            build(&mut host, &source, &NAMES, OWNER).unwrap();
            let copy_in = |topic: &str| *host.children(PLUGIN | host.by_edid(topic).1).iter().find(|line| get(line, b"DNAM") == Some(raw(0x0038C2))).unwrap();
            assert!(ctdas(copy_in("T_Talk_DocChurch_Greeting")).contains(&(GET_IS_ID, raw(church), 1.0)));
            assert!(!ctdas(copy_in("T_TalkGeneric_Greeting")).iter().any(|c| c.0 == GET_IS_ID), "the generic scene takes whoever the greeting passes for");
        }
    }

    /// Gomorrah's generic "Welcome back" (Random, no choices), Goodsprings' Powder Gang line (Goodbye) and top-level
    /// `DoctorSupplies`. FO4 says the first passing INFO of the support quest's Greeting topics, so the greeting opens `TOP`.
    #[test]
    fn a_generic_greeting_without_choices_opens_the_generic_top_level_answers() {
        let mut host = Host::default();
        let (gomorrah, doctors, greeting, supplies) = (0x1164BF, 0x0963D4, 0x0000C8, 0x0B7615);
        host.dial(greeting, gomorrah, "GREETING");
        host.info(0x152E3C, 0x02, &[cond(450, 0, 0, 3, 2.0), cond(GET_IN_FACTION, raw(0x10C6F8), 0, 0, 1.0), cond(GET_IN_FACTION, raw(0x1164B4), 0, 0, 0.0)]);
        host.info(0x15F103, 0x02, &[cond(GET_STAGE_DONE, raw(0x15EC5B), 100, 0, 1.0)]);
        host.dial(supplies, doctors, "I need medical supplies.");
        host.info(0x0377F3, 0, &[cond(GET_IN_FACTION, raw(0x037803), 0, 0, 1.0)]);
        let mut source = MenuSource { blocking: vec![greeting], top_level: vec![supplies], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(greeting, vec![0x152E3C, 0x15F103]);
        source.infos_by_topic.insert(supplies, vec![0x0377F3]);
        source.links.insert(0x15F103, (true, vec![]));
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert!(!host.added.iter().any(|r| r.3.iter().any(|s| s.sig == *b"EDID" && s.data == z("T_TalkGeneric_Openers"))), "one Greeting topic");
        let lines = host.children(PLUGIN | host.by_edid("T_TalkGeneric_Greeting").1);
        assert_eq!(lines.len(), 3, "the two greetings, then the opener");
        let (welcome, goodbye, opener) = (lines[0], lines[1], lines[2]);
        assert_eq!((get(welcome, b"DNAM"), text(welcome, b"NAM0").as_deref(), get(welcome, b"INTV"), get(welcome, b"ALFA")), (Some(raw(0x152E3C)), Some("TOP"), Some(0), Some(0)), "plays, then opens TOP");
        assert_eq!(flags(welcome), 0x02 | u16::from(START_SCENE_ON_END | REQUIRES_PLAYER_ACTIVATION), "Random kept");
        assert_eq!((get(goodbye, b"DNAM"), get(goodbye, b"TSCE")), (Some(raw(0x15F103)), None), "a Goodbye greeting stays a plain line");
        assert_eq!((get(opener, b"DNAM"), text(opener, b"NAM0").as_deref()), (None, Some("TOP")));
        assert!(ctdas(opener).contains(&(GET_IN_FACTION, raw(0x037803), 1.0)), "the opener needs a top-level answer to pass");
    }

    /// FO3 `DoctorSupplies` is a generic top-level topic gated on the doctors' faction (`037803`): a
    /// speaker's scene offers it only when the speaker (or its NPC template) is in that faction.
    #[test]
    fn a_generic_topic_reaches_only_speakers_its_faction_test_can_pass() {
        let (mut host, mut source) = lucas();
        let (doctors, doctor, template) = (0x037803, 0x2131F, 0x2132F);
        host.records.insert(raw(template), rec(b"NPC_", template, vec![(b"ACBS", vec![0; 20]), (b"SNAM", [raw(doctors).to_le_bytes(), [0; 4]].concat())]));
        host.records.insert(raw(doctor), rec(b"NPC_", doctor, vec![(b"EDID", z("DocChurch")), (b"TPLT", raw(template).to_le_bytes().to_vec())]));
        source.npcs.push(doctor);
        host.dial(0x2A000, MS11, "I need medical supplies.");
        host.info(0x2A001, 0, &[cond(GET_IN_FACTION, raw(doctors), 0, 0, 1.0)]);
        host.dial(0x2B000, MS11, "Doc, got a minute?");
        host.info(0x2B001, 0, &[is_id(doctor)]);
        source.infos_by_topic.insert(0x2A000, vec![0x2A001]);
        source.infos_by_topic.insert(0x2B000, vec![0x2B001]);
        source.top_level = vec![0x2A000, 0x2B000];
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let top_prompts = |edid: &str| -> Vec<String> {
            let scene = &host.by_edid(edid).3;
            let (_, actions) = layout(scene);
            host.children(slots_at(&actions, 0)[0]).iter().filter_map(|l| text(l, b"RNAM")).collect()
        };
        assert_eq!(top_prompts("T_Talk_LucasSimms"), Vec::<String>::new(), "Lucas is no doctor and not Doc Church");
        assert_eq!(top_prompts("T_Talk_DocChurch"), ["I need medical supplies.", "Doc, got a minute?"], "the template's faction counts");
    }

    /// `BoomerCook1M` is the template of `2M`/`3M`, and Nellis's GREETING names them as `GetIsID 1M OR 2M OR 3M`.
    #[test]
    fn templated_speakers_named_in_one_or_clause_each_get_a_talk_scene() {
        let mut host = Host::default();
        let (nellis, greeting, base) = (0x0FED44, 0x0000C8, 0x106628);
        let cooks = [(0x106623, "BoomerCook1M", base), (0x106622, "BoomerCook2M", 0x106623), (0x106621, "BoomerCook3M", 0x106623)];
        host.records.insert(raw(base), rec(b"NPC_", base, vec![(b"EDID", z("Boomer00M")), (b"ACBS", vec![0; 20])]));
        for (local, edid, template) in cooks {
            host.records.insert(raw(local), rec(b"NPC_", local, vec![(b"EDID", z(edid)), (b"ACBS", vec![0; 20]), (b"TPLT", raw(template).to_le_bytes().to_vec())]));
        }
        let any_cook = || {
            let mut conds: Vec<Condition> = cooks.iter().map(|&(local, _, _)| is_id(local)).collect();
            conds[0].subs[0].data[0] |= 1;
            conds[1].subs[0].data[0] |= 1;
            conds
        };
        host.dial(greeting, nellis, "GREETING");
        host.info(0x160292, 0, &any_cook());
        host.dial(0x1602AC, nellis, "I'd like to buy some food.");
        host.dial(0x1602AD, nellis, "Goodbye.");
        for answer in [0x1602B0, 0x1602B1, 0x1602B4] {
            host.info(answer, 0, &any_cook());
        }
        let mut source = MenuSource { blocking: vec![greeting], npcs: cooks.iter().map(|c| c.0).collect(), plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(greeting, vec![0x160292]);
        source.infos_by_topic.insert(0x1602AC, vec![0x1602B0, 0x1602B1]);
        source.infos_by_topic.insert(0x1602AD, vec![0x1602B4]);
        source.links.insert(0x160292, (false, vec![0x1602AC, 0x1602AD]));
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        for (_, edid, _) in cooks {
            let greeting = host.by_edid(&format!("T_Talk_{edid}_Greeting"));
            let line = host.children(PLUGIN | greeting.1)[0];
            assert_eq!((get(line, b"DNAM"), text(line, b"NAM0").as_deref()), (Some(raw(0x160292)), Some("N1_1602AC")), "{edid} opens the cooks' choices");
            assert_eq!(ctdas(line).iter().filter(|c| c.0 == GET_IS_ID).count(), 4, "the copy keeps the OR clause and names its own cook");
        }
        assert!(!host.added.iter().any(|r| r.3.iter().any(|s| s.sig == *b"EDID" && s.data == z("T_TalkGeneric"))), "nothing left for the generic scene");
    }

    /// DeadMoney.esm's Elijah talking activator is a TACT (no ACBS) named by a GREETING. Vanilla FO4 casts TACT aliases in
    /// Player Dialogue scenes (MS09CabotHouseIntercomIntro, V81_00_Intro).
    #[test]
    fn a_talking_activator_named_by_a_greeting_gets_its_own_talk_scene() {
        let mut host = Host::default();
        let (elijah, quest, greeting) = (0x013A42, 0x001305, 0x0000C8);
        host.records.insert(raw(elijah), rec(b"TACT", elijah, vec![(b"EDID", z("NVDLC01ElijahTalkingActivator")), (b"VNAM", raw(0x3574).to_le_bytes().to_vec())]));
        host.dial(greeting, quest, "GREETING");
        host.info(0x013A3B, 0, &[is_id(elijah)]);
        let mut source = MenuSource { blocking: vec![greeting], npcs: vec![elijah], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(greeting, vec![0x013A3B]);
        source.links.insert(0x013A3B, (false, vec![0x013A17, 0x013AE2, 0x013A16]));
        for (topic, answer) in [(0x013A17, 0x013A20), (0x013AE2, 0x013AFC), (0x013A16, 0x013A26)] {
            host.dial(topic, quest, "choice");
            host.info(answer, 0, &[is_id(elijah)]);
            source.infos_by_topic.insert(topic, vec![answer]);
        }
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert_eq!(text(&host.by_edid("T_Dlg_NVDLC01ElijahTalkingActivator").3, b"ALID").as_deref(), Some("Speaker"));
        let line = greeting_lines(&host, "T_Talk_NVDLC01ElijahTalkingActivator_Greeting")[0];
        assert_eq!((get(line, b"DNAM"), get(line, b"ALFA"), text(line, b"NAM0").as_deref()), (Some(raw(0x013A3B)), Some(0), Some("N1_013A17")), "the activator is forced into the Speaker alias");
    }

    /// Benny at the suite intercom: "Chalk me up as a no-show", then "You're a dead man." starts the ambush.
    #[test]
    fn a_greeting_through_an_intercom_offers_the_actors_answers_there() {
        let mut host = Host::default();
        let (benny, benny_ref, quest, greeting) = (0x101C9B, 0x101CA0, 0x1194B8, 0x0000C8);
        host.records.insert(raw(benny), rec(b"NPC_", benny, vec![(b"EDID", z("Benny"))]));
        host.records.insert(raw(benny_ref), rec(b"ACHR", benny_ref, vec![(b"NAME", raw(benny).to_le_bytes().to_vec())]));
        host.dial(greeting, quest, "GREETING");
        host.info(0x147865, 0, &[cond(IS_TALKING_ACTIVATOR_ACTOR, raw(benny_ref), 0, 0, 1.0)]);
        let mut source = MenuSource { blocking: vec![greeting], npcs: vec![benny], plugin: "T.esm".into(), ..MenuSource::default() };
        host.info(0x1194C3, 0, &[is_id(benny)]);
        source.infos_by_topic.insert(greeting, vec![0x147865, 0x1194C3]);
        source.links.insert(0x147865, (false, vec![0x147807, 0x147805]));
        source.links.insert(0x1194C3, (false, vec![0x147807]));
        for (topic, answer, links) in [(0x147807, 0x14785B, vec![0x147803]), (0x147803, 0x147817, vec![]), (0x147805, 0x147808, vec![])] {
            host.dial(topic, quest, "choice");
            host.info(answer, 0, &[is_id(benny)]);
            source.infos_by_topic.insert(topic, vec![answer]);
            source.links.insert(answer, (answer == 0x147808, links));
        }
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let line = greeting_lines(&host, "T_TalkGeneric_Greeting")[0];
        assert_eq!((get(line, b"DNAM"), text(line, b"NAM0").as_deref()), (Some(raw(0x147865)), Some("N1_147807")));
        let (phases, actions) = layout(host.scenes().last().unwrap());
        assert_eq!(phases.iter().filter(|p| !p.ends_with("_none")).collect::<Vec<_>>(), ["TOP", "N1_147807", "N2_147803", "END"]);
        let said = host.children(slots_at(&actions, 2)[4]);
        assert_eq!(said.iter().map(|line| get(line, b"DNAM")).collect::<Vec<_>>(), [Some(raw(0x14785B)), Some(raw(0x147808))]);
        for line in said {
            let tests: Vec<(u16, u32)> = line.iter().filter(|s| s.sig == *b"CTDA").map(|s| (u16::from_le_bytes([s.data[8], s.data[9]]), u32_at(&s.data, 12).unwrap())).collect();
            assert!(tests.contains(&(IS_TALKING_ACTIVATOR_ACTOR, raw(benny_ref))) && !tests.iter().any(|t| t.0 == GET_IS_ID), "{tests:?}");
        }
    }

    /// `10A1E4` is listed at `TOP` and in the greeting's list, so it has two copies: FO4 marks only the one said.
    #[test]
    fn sunny_say_once_answers_get_one_stage_and_a_later_row_waits_for_it() {
        let (mut host, source) = sunny();
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let quest = host.by_edid("T_Dlg_GSSunnySmiles");
        let quest_raw = PLUGIN | quest.1;
        assert_eq!(stages(&quest.3), [TALKED_STAGE, 100, 101], "the first meeting, the Say Once greeting, the Say Once answer");
        let (phases, actions) = layout(host.scenes()[0]);
        assert_eq!((phases[0].as_str(), phases[2].as_str()), ("TOP", "N1_10A1E1"));
        for phase in [0, 2] {
            let slots = slots_at(&actions, phase);
            let (row, copy) = (host.children(slots[0])[0], host.children(slots[4])[0]);
            assert_eq!(get(copy, b"DNAM"), Some(raw(0x10A1E4)));
            for line in [row, copy] {
                assert_eq!(stage_tests(line), [(quest_raw, 101, 0, 0.0)], "phase {phase}: waits for the answer's stage");
            }
            assert_eq!(tiqs_of(copy), Some(vec![101, 0, 0xFF, 0xFF]), "phase {phase}: the copy sets it on begin");
            assert_eq!(tiqs_of(row), None);
        }
        let greeting = host.children(PLUGIN | host.by_edid("T_Talk_GSSunnySmiles_Greeting").1)[0];
        assert_eq!((get(greeting, b"DNAM"), tiqs_of(greeting)), (Some(raw(0x104E7E)), Some(vec![10, 0, 100, 0])), "the first meeting holds the begin, so said is on end");
        assert_eq!(stage_tests(greeting), [(quest_raw, 100, 0, 0.0)]);
        let goodbye = host.children(slots_at(&actions, 2)[4])[1];
        assert_eq!((get(goodbye, b"DNAM"), tiqs_of(goodbye), stage_tests(goodbye)), (Some(raw(0x104E7B)), None, vec![]), "a line said any number of times has no stage");
        {
            let (mut host, mut source) = sunny();
            host.info(0x10A1F0, 0, &[is_id(0x104E84)]);
            source.infos_by_topic.insert(0x10A1E1, vec![0x10A1E4, 0x10A1F0]);
            build(&mut host, &source, &NAMES, OWNER).unwrap();
            let quest_raw = PLUGIN | host.by_edid("T_Dlg_GSSunnySmiles").1;
            let (_, actions) = layout(host.scenes()[0]);
            let rows = host.children(slots_at(&actions, 0)[0]);
            // Sunny is the target and VFreeformGoodsprings runs; only the said stage changes.
            let world = |said: bool| move |function: u16, quest: u32, stage: u32| if function == GET_STAGE_DONE { f32::from(u8::from(said && (quest, stage) == (quest_raw, 101))) } else { 1.0 };
            assert_eq!((passes(rows[0], world(false)), passes(rows[1], world(false))), (true, false), "the Say Once row first");
            assert_eq!((passes(rows[0], world(true)), passes(rows[1], world(true))), (false, true), "then the next one");
        }
    }

    #[test]
    fn a_list_with_its_own_goodbye_shows_the_scenes_goodbye_only_when_its_own_does_not() {
        let (mut host, source) = sunny();
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let (_, actions) = layout(host.scenes()[0]);
        let (top, greeting_list, greeting_fallback) = (slots_at(&actions, 0), slots_at(&actions, 2), slots_at(&actions, 3));
        let (pad, goodbye) = (top[2], (top[1], top[5]));
        assert_eq!(text(host.children(greeting_list[0])[1], b"RNAM").as_deref(), Some("Goodbye."), "104E61 is listed");
        // A conditioned own Goodbye (Victor's VES01 one) may be hidden, which left his menu with no way out.
        assert!(greeting_list[1] != pad && greeting_list[1] != goodbye.0, "the list's own Goodbye row");
        assert_eq!(greeting_list[5], goodbye.1, "playing the scene's closing lines");
        let own_bye = host.children(greeting_list[1]);
        assert_eq!(text(own_bye[0], b"RNAM").as_deref(), Some("Goodbye."));
        assert!(!ctdas(own_bye[0]).is_empty(), "shown only when 104E61's conditions fail");
        assert_ne!(goodbye.0, pad, "TOP lists no Goodbye of its own");
        assert_eq!(text(host.children(goodbye.0)[0], b"RNAM").as_deref(), Some("Goodbye."));
        assert_eq!((greeting_fallback[1], greeting_fallback[5]), goodbye, "the list's fallback phase keeps it");
    }

    /// Sunny runs her own force greet `105CC7` (SunnyMeetPlayerDialoguePackage, first in her package list) and
    /// `164253` (SunnyTriggerGunfightDialoguePackage), which only INFO `105CC2`'s `SunnyRef.AddScriptPackage` gives her.
    #[test]
    fn sunny_greeting_twin_passes_under_her_own_force_greet_and_the_one_a_script_gives_her() {
        let (mut host, mut source) = sunny();
        let (sunny, meet, gunfight, stay) = (0x104E84, 0x105CC7, 0x164253, 0x10A21C);
        host.npc(sunny, "GSSunnySmiles", &[meet, stay]);
        host.force_greet(meet);
        host.force_greet(gunfight);
        source.script_packages.insert(sunny, vec![gunfight]);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let twin = host.children(PLUGIN | host.by_edid("T_Talk_GSSunnySmiles_Greeting").1)[0];
        assert_eq!((get(twin, b"DNAM"), flags(twin) & u16::from(REQUIRES_PLAYER_ACTIVATION)), (Some(raw(0x104E7E)), 0));
        let gate: Vec<(u32, bool)> = twin.iter().filter(|s| s.sig == *b"CTDA" && s.data[8..10] == GET_IS_CURRENT_PACKAGE.to_le_bytes()).map(|s| (u32_at(&s.data, 12).unwrap(), s.data[0] & 1 != 0)).collect();
        assert_eq!(gate, [(raw(meet), true), (raw(gunfight), false)], "one OR clause of both");
        let running = |package: u32| move |function: u16, param1: u32, _: u32| match function {
            GET_IS_CURRENT_PACKAGE => f32::from(u8::from(param1 == raw(package))),
            GET_STAGE_DONE => 0.0,
            _ => 1.0,
        };
        assert!(passes(twin, running(meet)) && passes(twin, running(gunfight)));
        assert!(!passes(twin, running(stay)), "not while she runs another package");
    }

    #[test]
    fn the_player_cannot_walk_out_of_a_talk_the_speaker_starts() {
        let scene_flags = |starts: &dyn Fn(&mut Host, &mut MenuSource)| {
            let (mut host, mut source) = sunny();
            starts(&mut host, &mut source);
            build(&mut host, &source, &NAMES, OWNER).unwrap();
            get(host.scenes()[0], b"FNAM").unwrap()
        };
        assert_eq!(scene_flags(&|_, _| {}), SCENE_FLAGS, "the player starts it");
        assert_eq!(
            scene_flags(&|host, source| {
                host.force_greet(0x105CC7);
                source.script_packages.insert(0x104E84, vec![0x105CC7]);
            }),
            SCENE_FLAGS | PREVENT_PLAYER_EXIT,
            "force greet"
        );
        assert_eq!(
            scene_flags(&|_, source| {
                source.script_conversations.insert(0x104E84, vec![("SunnyTalk".into(), vec![0x10A1E1])]);
            }),
            SCENE_FLAGS | PREVENT_PLAYER_EXIT,
            "StartConversation"
        );
    }

    fn actions_of(scene: &[Sub]) -> Vec<[u32; 5]> {
        let mut out = Vec::new();
        let mut open: Option<[u32; 5]> = None;
        for s in scene {
            let value = || u32_at(&s.data, 0).unwrap();
            match (&s.sig, open.as_mut()) {
                (b"ANAM", None) if s.data.len() == 2 => open = Some([u32::from(u16::from_le_bytes([s.data[0], s.data[1]])), 0, 0, 0, 0]),
                (b"ANAM", Some(_)) if s.data.is_empty() => out.extend(open.take()),
                (b"FNAM", Some(action)) => action[1] = value(),
                (b"SNAM", Some(action)) => action[2] = value(),
                (b"ENAM", Some(action)) => action[3] = value(),
                (b"PNAM", Some(action)) => action[4] = value(),
                _ => {}
            }
        }
        out
    }

    #[test]
    fn every_talk_scene_holds_its_speaker_with_the_one_hold_package_and_keeps_the_players_view() {
        let (mut host, mut source) = lucas();
        host.dial(0x2C000, MS11, "What's new?");
        host.info(0x2C001, 0, &[]);
        source.infos_by_topic.insert(0x2C000, vec![0x2C001]);
        source.top_level.push(0x2C000);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let holds: Vec<&Added> = host.added.iter().filter(|r| r.0 == *b"PACK").collect();
        assert_eq!(holds.len(), 1, "one hold package for the plugin");
        let hold = holds[0];
        assert_eq!((text(&hold.3, b"EDID").as_deref(), hold.2), (Some("T_TalkHold"), None));
        let data = |sig: &Sig| hold.3.iter().find(|s| s.sig == *sig).unwrap().data.clone();
        assert_eq!(data(b"PKCU"), [4u32, TRAVEL_TEMPLATE, 1].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(), "Travel");
        assert_eq!(data(b"PLDT"), [12u32, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(), "near self, radius 0");
        assert_eq!(ctdas(&hold.3), [(IS_IN_SCENE, 0, 1.0), (GET_SITTING, 0, 0.0)]);
        let scenes = host.scenes();
        assert_eq!(scenes.len(), 2);
        for scene in scenes {
            let (phases, _) = layout(scene);
            assert_eq!(get(scene, b"LNAM"), Some(RUN_ONLY_SCENE_PACKAGES));
            let actions = actions_of(scene);
            let packages: Vec<&[u32; 5]> = actions.iter().filter(|a| a[0] == u32::from(PACKAGE_ACTION)).collect();
            assert_eq!(packages, [&[u32::from(PACKAGE_ACTION), IGNORE_FOR_COMPLETION, 0, phases.len() as u32 - 1, PLUGIN | hold.1]], "every phase, never holding one open");
            let dialogue: Vec<&[u32; 5]> = actions.iter().filter(|a| a[0] == u32::from(PLAYER_DIALOGUE_ACTION)).collect();
            assert!(!dialogue.is_empty() && dialogue.iter().all(|a| a[1] == ACTION_FLAGS), "player dialogue never ignores completion");
        }
        {
            let (mut host, source) = lucas();
            build(&mut host, &source, &NAMES, OWNER).unwrap();
            let scenes = host.scenes();
            assert!(!scenes.is_empty());
            for scene in scenes {
                let flags = get(scene, b"FNAM").unwrap();
                // BGSScene::QAllowDialogueCamera: a player-dialogue scene allows the camera unless 0x800.
                assert_eq!(flags & 0x820, 0x820, "scene FNAM {flags:#X} allows the dialogue camera");
            }
        }
    }

    fn top_prompts(host: &Host, scene: &str) -> Vec<String> {
        let (_, actions) = layout(&host.by_edid(scene).3);
        host.children(slots_at(&actions, 0)[0]).iter().filter_map(|l| text(l, b"RNAM")).collect()
    }

    /// WaterBeggars has the dialogue condition `GetInFaction WaterBeggarFaction == 1`: its top-level `0C6E6B` (no
    /// conditions of its own) reached Sunny's TOP while the copies dropped the quest's condition.
    #[test]
    fn a_quests_dialogue_conditions_go_with_its_copies_and_keep_its_topics_from_other_speakers() {
        let (mut host, mut source) = sunny();
        let (beggars, faction, topic, answer) = (0x0C6E93, 0x0C6E8F, 0x0C6E6B, 0x0C6E71);
        let stage_log = cond(GET_STAGE_DONE, raw(beggars), 10, 0, 1.0);
        let quest = vec![(b"DNAM", [&[START_GAME_ENABLED][..], &[0; 11]].concat()), (b"CTDA", cond(GET_IN_FACTION, raw(faction), 0, 0, 1.0).ctda().to_vec()), (b"INDX", vec![0; 4]), (b"CTDA", stage_log.ctda().to_vec())];
        host.records.insert(raw(beggars), rec(b"QUST", beggars, quest));
        host.dial(topic, beggars, "Will any water do?");
        host.info(answer, 0, &[]);
        source.infos_by_topic.insert(topic, vec![answer]);
        source.top_level.push(topic);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert_eq!(top_prompts(&host, "T_Talk_GSSunnySmiles"), ["Doc Mitchell said you could teach me to survive in the desert."], "Sunny is no water beggar");
        // The generic scene keeps the topic for whoever passes the test: the speaker on the copy and the opener, the
        // player's target on the row.
        let (_, actions) = layout(&host.by_edid("T_TalkGeneric").3);
        let top = slots_at(&actions, 0);
        let (row, copy) = (host.children(top[0])[0], host.children(top[4])[0]);
        let opener = host.children(PLUGIN | host.by_edid("T_TalkGeneric_Greeting").1)[0];
        assert_eq!(get(copy, b"DNAM"), Some(raw(answer)));
        let faction_run_on = |line: &[Sub]| -> Vec<u32> { line.iter().filter(|s| s.sig == *b"CTDA" && s.data[8..10] == GET_IN_FACTION.to_le_bytes()).map(|s| u32_at(&s.data, 20).unwrap()).collect() };
        assert_eq!((faction_run_on(copy), faction_run_on(opener), faction_run_on(row)), (vec![0], vec![0], vec![1]));
        assert!(!ctdas(copy).iter().any(|c| c.0 == GET_STAGE_DONE), "the stage's condition stays with the stage");
    }

    /// FalloutNV.esm vCaravanQuest (`157F76`) has the dialogue condition `GetInFaction CaravanPlayerFaction (157F77) == 1`.
    /// Ringo (`104C7C`) is not in that faction in his record, and CaravanOffer's (`157F69`) answer `157F6D` names him.
    #[test]
    fn a_response_that_names_its_speaker_stays_his_whatever_faction_his_record_holds() {
        let mut host = Host::default();
        let (ringo, caravan, faction, offer, answer) = (0x104C7C, 0x157F76, 0x157F77, 0x157F69, 0x157F6D);
        host.npc(ringo, "GSRingo", &[]);
        host.records.insert(raw(caravan), rec(b"QUST", caravan, vec![(b"DNAM", [&[START_GAME_ENABLED][..], &[0; 11]].concat()), (b"CTDA", cond(GET_IN_FACTION, raw(faction), 0, 0, 1.0).ctda().to_vec())]));
        host.dial(offer, caravan, "Want to play a hand of Caravan?");
        host.info(answer, 0, &[is_id(ringo)]);
        let mut source = MenuSource { top_level: vec![offer], npcs: vec![ringo], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(offer, vec![answer]);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert_eq!(top_prompts(&host, "T_Talk_GSRingo"), ["Want to play a hand of Caravan?"]);
        let (_, actions) = layout(&host.by_edid("T_Talk_GSRingo").3);
        assert!(ctdas(host.children(slots_at(&actions, 0)[4])[0]).contains(&(GET_IN_FACTION, raw(faction), 1.0)), "the copy tests the faction when it is said");
    }

    /// A quest whose dialogue conditions alone name its speakers, as FalloutNV.esm vDialogueEDE (`1572E8`) ORs `GetIsID`
    /// over ED-E's forms: each of them gets a talk scene with its topics, and Sunny's leaves them out.
    #[test]
    fn speakers_named_only_by_a_quests_dialogue_conditions_get_its_topics_in_their_own_talk_scene() {
        let (mut host, mut source) = sunny();
        let (quest, topic, answer) = (0x1572E8, 0x2D000, 0x2D001);
        let speakers = [(0x2E001, "EDE1"), (0x2E002, "EDE2")];
        let mut subs = vec![(b"DNAM", vec![0; 12])];
        for (i, &(local, edid)) in speakers.iter().enumerate() {
            let mut named = is_id(local);
            named.subs[0].data[0] |= u8::from(i == 0);
            subs.push((b"CTDA", named.ctda().to_vec()));
            host.npc(local, edid, &[]);
            source.npcs.push(local);
        }
        host.records.insert(raw(quest), rec(b"QUST", quest, subs));
        host.dial(topic, quest, "Let's talk.");
        host.info(answer, 0, &[]);
        source.infos_by_topic.insert(topic, vec![answer]);
        source.top_level.push(topic);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        for (_, edid) in speakers {
            assert_eq!(top_prompts(&host, &format!("T_Talk_{edid}")), ["Let's talk."], "{edid}");
        }
        assert_eq!(top_prompts(&host, "T_Talk_GSSunnySmiles"), ["Doc Mitchell said you could teach me to survive in the desert."]);
        assert!(!host.added.iter().any(|r| r.3.iter().any(|s| s.sig == *b"EDID" && s.data == z("T_TalkGeneric"))), "nobody else says it");
    }

    /// Sunny's GOODBYE lines: `15F530` (Say Once, gated on bSunnyHelp; a global stands in) then `15F531`.
    #[test]
    fn goodbye_is_one_row_and_plays_the_first_closing_line_that_passes() {
        let (mut host, mut source) = sunny();
        let (sunny, helped) = (0x104E84, 0x0F0F0F);
        host.dial(GOODBYE, 0x104C66, "GOODBYE");
        host.info(0x15F530, u16::from(SAY_ONCE), &[is_id(sunny), cond(GET_GLOBAL_VALUE, raw(helped), 0, 0, 1.0)]);
        host.info(0x15F531, 0, &[is_id(sunny)]);
        source.goodbyes.push(GOODBYE);
        source.infos_by_topic.insert(GOODBYE, vec![0x15F530, 0x15F531]);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let (_, actions) = layout(host.scenes()[0]);
        let top = slots_at(&actions, 0);
        let (rows, lines) = (host.children(top[1]), host.children(top[5]));
        assert_eq!(lines.iter().map(|l| get(l, b"DNAM")).collect::<Vec<_>>(), [Some(raw(0x15F530)), Some(raw(0x15F531)), None], "her lines, then the silent one");
        assert!(lines.iter().all(|l| flags(l) & u16::from(END_RUNNING_SCENE) != 0));
        assert_eq!(rows.iter().map(|r| (text(r, b"RNAM"), ctdas(r).len())).collect::<Vec<_>>(), [(Some("Goodbye.".to_string()), 0)], "one row, always shown");
        // Sunny speaking, her quest running; `said`: 15F530 has been said. XDI says the first line that passes.
        let world = |helped: bool, said: bool| move |function: u16, _: u32, _: u32| match function {
            GET_GLOBAL_VALUE => f32::from(u8::from(helped)),
            GET_STAGE_DONE => f32::from(u8::from(said)),
            _ => 1.0,
        };
        let first = |helped: bool, said: bool| lines.iter().position(|l| passes(l, world(helped, said)));
        assert_eq!(first(true, false), Some(0), "the Say Once line first");
        assert_eq!(first(true, true), Some(1), "then Until next time");
        assert_eq!(first(false, false), Some(1));
    }

    /// FalloutNV.esm VMS33 (`1271EA`) is started by a script, so FO4 has its INFOs only while it runs: the copy
    /// carries the response. Sunny's own quest starts with the game: her answer stays shared.
    #[test]
    fn a_response_of_a_quest_that_starts_later_is_written_into_its_copy() {
        let (mut host, mut source) = sunny();
        let (sunny, freeform, vms33, topic, answer) = (0x104E84, 0x104C66, 0x1271EA, 0x128F37, 0x128F50);
        for (quest, flags) in [(freeform, START_GAME_ENABLED), (vms33, 0)] {
            host.records.insert(raw(quest), rec(b"QUST", quest, vec![(b"DNAM", [&[flags][..], &[0; 11]].concat())]));
        }
        host.dial(topic, vms33, "Who sent you?");
        let line = vec![(b"VMAD", vec![5, 0]), (b"ENAM", vec![0; 4]), (b"TRDA", vec![7; 24]), (b"NAM1", z("Nobody.")), (b"CTDA", is_id(sunny).ctda().to_vec())];
        host.records.insert(raw(answer), rec(b"INFO", answer, line));
        source.infos_by_topic.insert(topic, vec![answer]);
        source.top_level.push(topic);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let (_, actions) = layout(&host.by_edid("T_Talk_GSSunnySmiles").3);
        let copies = host.children(slots_at(&actions, 0)[4]);
        assert_eq!(get(copies[0], b"DNAM"), Some(raw(0x10A1E4)));
        let carried = copies[1];
        assert_eq!(carried.iter().map(|s| &s.sig).take(6).collect::<Vec<_>>(), [b"VMAD", b"ENAM", b"PNAM", b"IOVR", b"TRDA", b"NAM1"]);
        assert_eq!((get(carried, b"DNAM"), text(carried, b"IOVR").as_deref(), text(carried, b"NAM1").as_deref()), (None, Some("00128F50"), Some("Nobody.")), "the original's voice files by name");
        assert!(ctdas(carried).contains(&(GET_QUEST_RUNNING, raw(vms33), 1.0)));
        // Fragments are attached after the menu is built: the run gives the copy its original's then (VCG02's
        // "Follow me." never set stage 25).
        let copy = host.added.iter().find(|r| r.3.as_slice() == carried).unwrap().1;
        assert_eq!(host.carried, [(PLUGIN | copy, raw(answer))]);
    }

    /// GREETING split per quest at one topic priority: vDialogueMojaveCivilian (priority 15) greets every civilian;
    /// VES09BoulderCity (55) greets its Traveling Merchant. FNV tries the higher-priority quest first; in topic order the
    /// civilian line won and the merchant could not trade.
    #[test]
    fn a_higher_priority_quests_greeting_goes_first_whatever_the_topic_order() {
        let mut host = Host::default();
        let (civilian, ves09, civilian_greeting, ves09_greeting, wares) = (0x13FB74, 0x15C48A, 0x51D000, 0x51D001, 0x163C9A);
        for (quest, priority) in [(civilian, 15), (ves09, 55)] {
            host.records.insert(raw(quest), rec(b"QUST", quest, vec![(b"DNAM", [&[START_GAME_ENABLED, 0, priority][..], &[0; 9]].concat())]));
        }
        let trader = cond(GET_IN_FACTION, raw(0x13F8A1), 0, 0, 1.0);
        host.dial(civilian_greeting, civilian, "GREETING");
        host.info(0x15A47C, 0, &[cond(GET_IN_FACTION, raw(0x13F89B), 0, 0, 1.0)]);
        host.dial(ves09_greeting, ves09, "GREETING");
        host.info(0x163CA9, 0, std::slice::from_ref(&trader));
        host.dial(wares, ves09, "I'd like to see your wares.");
        host.info(0x163CA6, 0, &[trader]);
        let mut source = MenuSource { blocking: vec![civilian_greeting, ves09_greeting], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.insert(civilian_greeting, vec![0x15A47C]);
        source.infos_by_topic.insert(ves09_greeting, vec![0x163CA9]);
        source.infos_by_topic.insert(wares, vec![0x163CA6]);
        source.links.insert(0x163CA9, (false, vec![wares]));
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let lines = host.children(PLUGIN | host.by_edid("T_TalkGeneric_Greeting").1);
        let order: Vec<_> = lines.iter().filter_map(|line| get(line, b"DNAM")).collect();
        assert_eq!(order, [raw(0x163CA9), raw(0x15A47C)]);
    }

    /// Every talk-scene record takes its id from its key: a second run over the first's registry gives each the same
    /// id although another record took an id first, and no two records share one.
    #[test]
    fn talk_scene_records_keep_their_ids_from_run_to_run() {
        use conv_core::converter_ids::{ConverterIds, Registry};
        let (mut first, source) = lucas();
        build(&mut first, &source, &NAMES, OWNER).unwrap();
        let ids = |host: &Host| host.added.iter().map(|r| (r.0, r.1)).collect::<Vec<_>>();
        let mut unique: Vec<u32> = first.added.iter().map(|r| r.1).collect();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), first.added.len(), "one id per record");
        assert!(first.added.iter().any(|r| r.0 == *b"SCEN") && first.added.iter().any(|r| r.0 == *b"QUST"));
        let (mut second, source) = lucas();
        second.ids = ConverterIds::new(std::sync::Arc::new(Registry::from_entries(first.ids.resolved().to_vec()).unwrap()));
        second.next = 0x1000;
        let ahead = second.allocate_keyed(&ConverterKey::new("GLOB.test", "ahead")).unwrap();
        build(&mut second, &source, &NAMES, OWNER).unwrap();
        assert_eq!(ids(&second), ids(&first));
        assert!(!unique.contains(&ahead.local));
    }
}
