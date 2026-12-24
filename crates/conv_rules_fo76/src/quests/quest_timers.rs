//! Carries FO76 quest and objective timers onto the converted quests as `B21:QuestTimer` and
//! `B21:ObjectiveTimers` bindings.
//!
//! FO4 has no field for them: `QTLM` names the quest timer's length global, stage `INDX` flags mark the
//! stages that start it (`StartTimer`) and run when it expires (`TimerEnd`), and objectives flagged
//! `UsesTimer` carry their own `QOTM` length global and `SNAM` expiry stage.

use conv_core::error::ConversionError;
use conv_codecs::vmad::{Script, Value};

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::plugin::Rec;
use conv_core::world::{FormKey, World};

use super::quest_script::{Attach, attach, emitted_target_form, object, own_source_ids, property, script, source_key_at, target_quest, warn};

pub const FACTORY: RuleFactory = RuleFactory { name: "attach_fo76_quest_timers", build };

const QUEST_TIMER_SCRIPT: &str = "B21:QuestTimer";
const OBJECTIVE_TIMERS_SCRIPT: &str = "B21:ObjectiveTimers";
const STAGE_FLAG_TIMER_END: u8 = 0x10;
const STAGE_FLAG_START_TIMER: u8 = 0x20;
const OBJECTIVE_FLAG_USES_TIMER: u32 = 0x8;
const NO_EXPIRY_STAGE: i32 = -1;
const OBJECTIVE_SCOPE_END_SIGS: &[[u8; 4]] = &[*b"QOBJ", *b"ANAM", *b"ALST", *b"ALLS", *b"ALCS"];

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let (source_game, target_game) = (run.source_game, run.target_game);
    Ok((source_game == "fo76" && target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

#[derive(Default)]
struct SourceTimers {
    quest_timer: Option<FormKey>,
    stages: Vec<i32>,
    start_timer_stages: Vec<i32>,
    timer_end_stages: Vec<i32>,
    objectives: Vec<SourceObjective>,
}

#[derive(Default)]
struct SourceObjective {
    objective: i32,
    uses_timer: bool,
    timer: Option<FormKey>,
    expiry_stage: Option<i32>,
}

impl SourceTimers {
    fn has_quest_timer(&self) -> bool {
        self.quest_timer.is_some() || !self.start_timer_stages.is_empty() || !self.timer_end_stages.is_empty()
    }

    fn timed_objectives(&self) -> impl Iterator<Item = &SourceObjective> {
        self.objectives.iter().filter(|o| o.uses_timer)
    }
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let source = world.source.as_ref().expect("source plugin");
        let quests: Vec<_> = own_source_ids(world, b"QUST")
            .into_iter()
            .filter_map(|raw| {
                let timers = parse_source_timers(world, &source.read(raw)?);
                (timers.has_quest_timer() || timers.timed_objectives().next().is_some()).then(|| (world.source_key(raw), timers))
            })
            .collect();
        let name = FACTORY.name;
        for (source_quest, timers) in quests {
            let local = source_quest.local;
            let Some(mut quest) = target_quest(world, source_quest) else {
                warn(&mut report, name, local, "target_quest_missing");
                continue;
            };
            let mut bindings: Vec<(&str, Option<Script>)> = Vec::new();
            if timers.has_quest_timer() {
                let length = timers.quest_timer.and_then(|timer| {
                    let emitted = emitted_target_form(world, timer);
                    if emitted.is_none() {
                        warn(&mut report, name, local, "quest_timer_global_missing");
                    }
                    emitted
                });
                let script = object(world, length).map(|length| {
                    script(
                        QUEST_TIMER_SCRIPT,
                        vec![
                            property("TimerLength", Value::Object(length)),
                            property("StartTimerStages", Value::IntArray(timers.start_timer_stages.clone())),
                            property("TimerEndStages", Value::IntArray(timers.timer_end_stages.clone())),
                        ],
                    )
                });
                bindings.push((QUEST_TIMER_SCRIPT, script));
            }

            let (mut objectives, mut lengths, mut expiries) = (Vec::new(), Vec::new(), Vec::new());
            for objective in timers.timed_objectives() {
                // FO76 writes SNAM 65535 for a countdown that sets no stage (MTR05 objective 60,
                // MTR10_Battle objective 182); the row still owns the countdown, so only a missing
                // length global drops it.
                let expiry = objective.expiry_stage.filter(|stage| timers.stages.contains(stage)).unwrap_or(NO_EXPIRY_STAGE);
                let Some(timer) = objective.timer.and_then(|timer| emitted_target_form(world, timer)) else {
                    warn(&mut report, name, local, &format!("objective_timer_skipped={}", objective.objective));
                    continue;
                };
                objectives.push(objective.objective);
                lengths.push(timer);
                expiries.push(expiry);
            }
            if !objectives.is_empty() {
                let script = lengths.iter().map(|fk| object(world, Some(*fk))).collect::<Option<Vec<_>>>().map(|lengths| {
                    script(
                        OBJECTIVE_TIMERS_SCRIPT,
                        vec![
                            property("TimedObjectives", Value::IntArray(objectives)),
                            property("TimerLengths", Value::ObjectArray(lengths)),
                            property("ExpiryStages", Value::IntArray(expiries)),
                        ],
                    )
                });
                bindings.push((OBJECTIVE_TIMERS_SCRIPT, script));
            }

            for (script_name, script) in bindings {
                let Some(script) = script else {
                    warn(&mut report, name, local, &format!("{script_name}:vmad_encode_failed"));
                    continue;
                };
                match attach(&mut quest, script) {
                    Some(Attach::Changed) => report.changed(name, 1),
                    Some(Attach::AlreadyPresent) => {}
                    Some(Attach::Conflict(reason)) => warn(&mut report, name, local, &format!("{script_name}:{reason}")),
                    None => warn(&mut report, name, local, "quest_vmad_missing"),
                }
            }
            world.commit(vec![quest]);
        }
        report
    }
}

fn parse_source_timers(world: &World, quest: &Rec) -> SourceTimers {
    let mut timers = SourceTimers::default();
    let mut objective: Option<SourceObjective> = None;
    for sub in &quest.subs {
        let data = sub.data.as_slice();
        if OBJECTIVE_SCOPE_END_SIGS.contains(&sub.sig) {
            timers.objectives.extend(objective.take());
        }
        let u16_at0 = || i32::from(u16::from_le_bytes([data[0], data[1]]));
        match (&sub.sig, objective.as_mut()) {
            (b"QTLM", None) => timers.quest_timer = source_key_at(world, data, 0),
            (b"INDX", None) if data.len() >= 3 => {
                let stage = u16_at0();
                timers.stages.push(stage);
                if data[2] & STAGE_FLAG_START_TIMER != 0 {
                    timers.start_timer_stages.push(stage);
                }
                if data[2] & STAGE_FLAG_TIMER_END != 0 {
                    timers.timer_end_stages.push(stage);
                }
            }
            (b"QOBJ", None) if data.len() >= 2 => objective = Some(SourceObjective { objective: u16_at0(), ..Default::default() }),
            (b"FNAM", Some(o)) if data.len() >= 4 => {
                o.uses_timer = u32::from_le_bytes(data[..4].try_into().unwrap()) & OBJECTIVE_FLAG_USES_TIMER != 0;
            }
            (b"QOTM", Some(o)) => o.timer = source_key_at(world, data, 0),
            (b"SNAM", Some(o)) if data.len() >= 2 => o.expiry_stage = Some(u16_at0()),
            _ => {}
        }
    }
    timers.objectives.extend(objective);
    timers
}
