//! Sets the quest stages FO76 set from scene phases on its server. Most FO76 scenes and their lines carry no
//! fragments and no `SCQS` in the client plugin, so after conversion nothing sets those stages. The quest's
//! per-stage `SCFC` note still names the producer ("Set by Phase 9 of the
//! Storm_MQ07_OberlinPt1_DwellersReturn_Hub scene"), and FO4 phases take `SCQS` natively, so each such note
//! becomes the phase's `SCQS` On Start, or the scene's On End unless an answer in that talk sets the stage itself. The scene name must belong to the same quest:
//! exactly, else uniquely as a whole-segment prefix with at most one wrong letter inside the quest's own name
//! (MQ08's notes say `Storm_M808_...` for `Storm_MQ08_...`). A note that mentions an option or a choice, and
//! a phase or end two stages claim, depends on the player's choice, which `SCQS` cannot see.

use std::sync::LazyLock;

use conv_core::error::ConversionError;
use regex::Regex;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;

use super::rewards::{editor_id, quests_with_source};
use super::u16_at;

pub const FACTORY: RuleFactory = RuleFactory { name: "restore_scene_phase_stages", build };

const QUEST_CHILDREN: i32 = 10;
const TOPIC_CHILDREN: i32 = 7;
const NO_STAGE: i16 = -1;

static PHASE_OF_SCENE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:phase|stage)\s*(\d+)\s+of\s+(?:the\s+)?(?:scene\s+)?([A-Za-z0-9]+_[A-Za-z0-9_]+)").unwrap());
static NAMED_SCENE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bscene\s+([A-Za-z0-9]+_[A-Za-z0-9_]+)(?:\s*[(,]?\s*(?:at\s+the\s+beginning\s+of\s+)?phase\s*(\d+))?").unwrap());
static OBSOLETE_SECTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im)^[ \t]*obsolete[ \t]*:").unwrap());
static PLAYER_CHOICE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:options?|choices?|choos\w*)\b").unwrap());

/// `(quest, stage, scene)`: notes that name their scene only in prose; the stage is set when that scene ends.
const PROSE_SCENE_ENDS: &[(&str, i16, &str)] = &[
    // "set by completing hugo dialogue"
    ("Storm_MQ09_OberlinPt3", 610, "Storm_MQ09_OberlinPt3_HugoOptional"),
    // "Stage set from Completing Oberlin Return dialogue"
    ("Storm_MQ09_OberlinPt3", 700, "Storm_MQ09_OberlinPt3_OberlinReturn"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Moment {
    Phase(usize),
    End,
}

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(run.is_pair("fo76", "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let mut quest_scenes: FxHashMap<u32, Vec<(u32, Vec<u8>)>> = FxHashMap::default();
        let mut scen_ids = world.target_form_ids(b"SCEN");
        scen_ids.sort_unstable();
        for raw in scen_ids {
            let Some(quest) = world.group_path(raw).last().filter(|g| g.kind == QUEST_CHILDREN).map(|g| u32::from_le_bytes(g.label)) else { continue };
            if let Some(eid) = world.target_record(raw).and_then(|rec| rec.first(b"EDID").map(|d| editor_id(d).to_ascii_lowercase())) {
                quest_scenes.entry(quest).or_default().push((raw, eid));
            }
        }

        let line_stages = stages_set_by_lines(world);

        let mut plans: FxHashMap<u32, FxHashMap<Moment, Vec<i16>>> = FxHashMap::default();
        for (quest, source_fk) in quests_with_source(world) {
            let (Some(scenes), Some(source), Some(target)) = (quest_scenes.get(&quest), world.source_record(source_fk), world.target_record(quest)) else { continue };
            let quest_eid = source.first(b"EDID").map(|d| editor_id(d).to_ascii_lowercase()).unwrap_or_default();
            let prose = PROSE_SCENE_ENDS.iter().filter(|(q, ..)| q.as_bytes().eq_ignore_ascii_case(&quest_eid)).map(|&(_, stage, scene)| (stage, Moment::End, scene.to_string()));
            for (stage, moment, scene_name) in stage_notes(&source).into_iter().chain(prose) {
                if let Some(scene) = match_scene(&scene_name, &quest_eid, scenes).filter(|_| has_stage(&target, stage)) {
                    plans.entry(scene).or_default().entry(moment).or_default().push(stage);
                }
            }
        }

        let mut scenes: Vec<_> = plans.into_iter().collect();
        scenes.sort_by_key(|(scene, _)| *scene);
        let mut changed = Vec::new();
        for (scene, moments) in scenes {
            let Some(mut rec) = world.target_record(scene) else { continue };
            if rec.first(b"VMAD").is_some() {
                continue;
            }
            let native_stages = native_scene_stages(&rec);
            let answers = topics_of_a_talk_with_choices(&rec);
            let mut moments: Vec<_> = moments.into_iter().collect();
            moments.sort_by_key(|(moment, _)| *moment);
            let mut edited = false;
            for (moment, mut stages) in moments {
                stages.sort_unstable();
                stages.dedup();
                match (moment, &stages[..]) {
                    (_, [stage]) if native_stages.contains(stage) => continue,
                    (Moment::End, [stage]) if answers.iter().any(|topic| line_stages.contains(&(*topic, *stage))) => continue,
                    (Moment::Phase(phase), &[stage]) => edited |= set_phase_start_stage(&mut rec.subs, phase, stage),
                    (Moment::End, &[stage]) => edited |= set_scene_end_stage(&mut rec.subs, stage),
                    _ => report.diagnostic(FACTORY.name, format!("scene {scene:08X} {moment:?}: stages {stages:?} share it, left unset")),
                }
            }
            if edited {
                changed.push(rec);
            }
        }
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

/// `(topic, stage)` that a spoken line sets itself (`TIQS`). The end of a talk with choices would also set it
/// for a player who leaves before that line.
fn stages_set_by_lines(world: &World) -> FxHashSet<(u32, i16)> {
    let mut set = FxHashSet::default();
    for raw in world.target_form_ids(b"INFO") {
        let Some(info) = world.target_record(raw) else { continue };
        let Some(stages) = info.first(b"TIQS").filter(|d| d.len() >= 4) else { continue };
        if let Some(topic) = world.group_path(raw).last().filter(|g| g.kind == TOPIC_CHILDREN).map(|g| u32::from_le_bytes(g.label)) {
            set.extend([0, 2].map(|at| (topic, u16_at(stages, at) as i16)).into_iter().filter(|(_, stage)| *stage != NO_STAGE));
        }
    }
    set
}

fn topics_of_a_talk_with_choices(scene: &Rec) -> Vec<u32> {
    if scene.first(b"PTOP").is_none() {
        return Vec::new();
    }
    let topics = scene.subs.iter().filter(|s| matches!(&s.sig, b"DATA" | b"PTOP" | b"NTOP" | b"NETO" | b"QTOP" | b"NPOT" | b"NNGT" | b"NNUT" | b"NQUT"));
    topics.filter_map(|s| Some(u32::from_le_bytes(s.data[..].try_into().ok()?))).collect()
}

fn stage_notes(quest: &Rec) -> Vec<(i16, Moment, String)> {
    let mut stage = None;
    let mut notes = Vec::new();
    for sub in &quest.subs {
        match &sub.sig {
            b"INDX" if sub.data.len() >= 2 => stage = Some(u16_at(&sub.data, 0) as i16),
            b"QOBJ" | b"ANAM" | b"ALST" | b"ALLS" | b"ALCS" => stage = None,
            b"SCFC" => {
                let Some(stage) = stage else { continue };
                let note = String::from_utf8_lossy(editor_id(&sub.data));
                let note = OBSOLETE_SECTION.find(&note).map_or(note.as_ref(), |heading| &note[..heading.start()]);
                if PLAYER_CHOICE.is_match(note) {
                    continue;
                }
                let mut phase_spans = Vec::new();
                for caps in PHASE_OF_SCENE.captures_iter(note) {
                    phase_spans.push(caps.get(0).unwrap().range());
                    if let Ok(phase @ 1..) = caps[1].parse::<usize>() {
                        notes.push((stage, Moment::Phase(phase), caps[2].to_string()));
                    }
                }
                for caps in NAMED_SCENE.captures_iter(note) {
                    if phase_spans.iter().any(|span| span.contains(&caps.get(0).unwrap().start())) {
                        continue;
                    }
                    let moment = match caps.get(2).map(|m| m.as_str().parse::<usize>()) {
                        None => Moment::End,
                        Some(Ok(phase @ 1..)) => Moment::Phase(phase),
                        Some(_) => continue,
                    };
                    notes.push((stage, moment, caps[1].to_string()));
                }
            }
            _ => {}
        }
    }
    notes
}

/// The quest's scene `name` names: its exact EditorID, else the one scene whose EditorID starts with `name`
/// at a `_` boundary, allowing one wrong letter where the scene's EditorID repeats the quest's (`quest_eid`,
/// lowercase), so `..._Intercom02` never stands for `..._Intercom01`.
fn match_scene(name: &str, quest_eid: &[u8], scenes: &[(u32, Vec<u8>)]) -> Option<u32> {
    let name = name.to_ascii_lowercase().into_bytes();
    if let Some((raw, _)) = scenes.iter().find(|(_, eid)| *eid == name) {
        return Some(*raw);
    }
    let mut close = scenes.iter().filter(|(_, eid)| {
        let shared = eid.iter().zip(quest_eid).take_while(|(a, b)| a == b).count();
        let wrong: Vec<usize> = eid.iter().zip(&name).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect();
        eid.len() >= name.len() && eid.get(name.len()).is_none_or(|b| *b == b'_') && wrong.len() <= 1 && wrong.iter().all(|&i| i < shared)
    });
    match (close.next(), close.next()) {
        (Some((raw, _)), None) => Some(*raw),
        _ => None,
    }
}

fn has_stage(quest: &Rec, stage: i16) -> bool {
    quest.subs.iter().any(|s| s.sig == *b"INDX" && s.data.len() >= 2 && u16_at(&s.data, 0) as i16 == stage)
}

fn native_scene_stages(scene: &Rec) -> Vec<i16> {
    let mut stages = Vec::new();
    let mut in_action = false;
    for sub in &scene.subs {
        match &sub.sig {
            // Action SCQS is a single stage, sometimes still padded to four bytes before target write.
            b"ANAM" => in_action = !sub.data.is_empty(),
            b"SCQS" if !in_action && sub.data.len() == 4 => {
                for offset in [0, 2] {
                    let stage = u16_at(&sub.data, offset) as i16;
                    if stage != NO_STAGE {
                        stages.push(stage);
                    }
                }
            }
            _ => {}
        }
    }
    stages
}

/// Sets `SCQS` On Start of the 1-based `phase`, which runs `HNAM` to `HNAM`; `false` when it has no such
/// phase or the phase already sets a stage. On Start rather than On Completion: a player who walks out of the
/// conversation ends the scene before the phase completes, which would strand the quest again.
fn set_phase_start_stage(subs: &mut Vec<Sub>, phase: usize, stage: i16) -> bool {
    let markers: Vec<usize> = subs.iter().enumerate().filter(|(_, s)| s.sig == *b"HNAM").map(|(i, _)| i).collect();
    let Some(&[start, end]) = markers.chunks_exact(2).nth(phase - 1) else { return false };
    put_scqs(subs, start..end, end, [stage, NO_STAGE])
}

/// Sets the scene's own `SCQS` On End, which follows the last action's closing `ANAM` and precedes
/// `NNAM`/`TNAM`/`XNAM`; `false` when the scene already sets a stage there.
fn set_scene_end_stage(subs: &mut Vec<Sub>, stage: i16) -> bool {
    let tail = subs.iter().rposition(|s| s.sig == *b"ANAM" && s.data.is_empty()).or_else(|| subs.iter().rposition(|s| s.sig == *b"HNAM")).map_or(0, |i| i + 1);
    let insert_at = subs[tail..].iter().position(|s| matches!(&s.sig, b"NNAM" | b"TNAM" | b"XNAM")).map_or(subs.len(), |i| tail + i);
    put_scqs(subs, tail..subs.len(), insert_at, [NO_STAGE, stage])
}

fn put_scqs(subs: &mut Vec<Sub>, range: std::ops::Range<usize>, insert_at: usize, stages: [i16; 2]) -> bool {
    let data = [stages[0].to_le_bytes(), stages[1].to_le_bytes()].concat();
    match subs[range.clone()].iter().position(|s| s.sig == *b"SCQS") {
        Some(offset) => {
            let sub = &mut subs[range.start + offset];
            if sub.data.len() < 4 || u16_at(&sub.data, 0) as i16 != NO_STAGE || u16_at(&sub.data, 2) as i16 != NO_STAGE {
                return false;
            }
            sub.data = data;
        }
        None => subs.insert(insert_at, Sub { sig: *b"SCQS", data }),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;
    use regen_taps::read::GroupKey;
    use std::sync::Arc;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() }
    }

    fn zstring(text: &str) -> Vec<u8> {
        [text.as_bytes(), &[0]].concat()
    }

    fn stage(index: u16) -> (&'static [u8; 4], Vec<u8>) {
        (b"INDX", [index.to_le_bytes().as_slice(), &[0, 0]].concat())
    }

    fn phase(name: &str) -> Vec<(&'static [u8; 4], Vec<u8>)> {
        vec![(b"HNAM", vec![]), (b"NAM0", zstring(name)), (b"NEXT", vec![]), (b"NEXT", vec![]), (b"WNAM", 350u32.to_le_bytes().to_vec()), (b"HNAM", vec![])]
    }

    fn phase_stages(rec: &Rec) -> Vec<Option<(i16, i16)>> {
        let markers: Vec<usize> = rec.subs.iter().enumerate().filter(|(_, s)| s.sig == *b"HNAM").map(|(i, _)| i).collect();
        markers
            .chunks_exact(2)
            .map(|pair| rec.subs[pair[0]..pair[1]].iter().find(|s| s.sig == *b"SCQS").map(|s| (u16_at(&s.data, 0) as i16, u16_at(&s.data, 2) as i16)))
            .collect()
    }

    #[test]
    fn reads_the_phase_notes_and_skips_player_options() {
        let quest = rec(
            b"QUST",
            0x0072_C01B,
            vec![
                stage(510),
                (b"SCFC", zstring("Set by Phase 1 of the Storm_MQ07_OberlinPt1_DwellersReturn_Hub scene")),
                stage(600),
                (b"SCFC", zstring("Set by Stage 9 of the Storm_MQ07_OberlinPt1_DwellersReturn_Hub Scene")),
                stage(620),
                (b"SCFC", zstring("Set by option 2 of Phase 2 of the Storm_MQ07_OberlinPt1_OberlinReturn scene")),
                stage(700),
                (b"SCFC", zstring("Set by Phase 4 of the Storm_MQ07_OberlinPt1_OberlinReturn scene")),
                stage(410),
                (b"SCFC", zstring("Set by the secondary log entry on stages 410, 420, and 430")),
                (b"QOBJ", 10u16.to_le_bytes().to_vec()),
                (b"SCFC", zstring("Phase 2 of Storm_MQ07_OberlinPt1_OberlinReturn")),
            ],
        );
        let hub = "Storm_MQ07_OberlinPt1_DwellersReturn_Hub".to_string();
        assert_eq!(
            stage_notes(&quest),
            [(510, Moment::Phase(1), hub.clone()), (600, Moment::Phase(9), hub), (700, Moment::Phase(4), "Storm_MQ07_OberlinPt1_OberlinReturn".to_string())]
        );
    }

    #[test]
    fn reads_scene_notes_as_a_phase_or_the_scene_end() {
        let quest = rec(
            b"QUST",
            0x006F_BF34,
            vec![
                stage(200),
                (b"SCFC", zstring("How does it progress?\r\n---\r\nStage set from:\r\nSCENE Storm_MQ08_OberlinPt2_OberlinIntro  (phase 1, action 1, first response)")),
                stage(500),
                (b"SCFC", zstring("Stage set from:\r\nSCENE Storm_M808_OberlinPt2_HildaIntro_Office")),
                stage(2600),
                (b"SCFC", zstring("Stage set from:  SCENE Storm_MQ08_OberlinPt2_OberlinReturn phase 1")),
                stage(100),
                (b"SCFC", zstring("Stage set by phase 2 of scene FS03_MQ_Fruition_AbbieIntroScene.")),
                stage(1810),
                (b"SCFC", zstring("Set in scene Set via scene BS02_MQ04_Conscience_Ambient_Valdez_Research")),
                stage(430),
                (b"SCFC", zstring("Set from player dialogue choice in Phase 4 of the BS01_Invention_Valdez_DungeonStart_Scene")),
                stage(610),
                (b"SCFC", zstring("Player has the option to continue the conversation.")),
            ],
        );
        let notes: Vec<_> = stage_notes(&quest).into_iter().map(|(stage, moment, name)| (stage, moment, name.to_ascii_lowercase())).collect();
        assert_eq!(
            notes,
            [
                (200, Moment::Phase(1), "storm_mq08_oberlinpt2_oberlinintro".into()),
                (500, Moment::End, "storm_m808_oberlinpt2_hildaintro_office".into()),
                (2600, Moment::Phase(1), "storm_mq08_oberlinpt2_oberlinreturn".into()),
                (100, Moment::Phase(2), "fs03_mq_fruition_abbieintroscene".into()),
                (1810, Moment::End, "bs02_mq04_conscience_ambient_valdez_research".into()),
            ]
        );
    }

    #[test]
    fn matches_scene_names_exactly_else_as_a_unique_prefix_with_one_slip_in_the_quest_name() {
        let quest = b"storm_mq08_oberlinpt2";
        let scenes: Vec<(u32, Vec<u8>)> = [
            "storm_mq08_oberlinpt2_hildaintercom01_greenhouse",
            "storm_mq08_oberlinpt2_hildaintercom02_drugslab",
            "storm_mq08_oberlinpt2_oberlinreturn",
            "storm_mq08_oberlinpt2_oberlinreturn_precompleteorganics",
            "storm_mq08_oberlinpt2_hildaoffice",
            "storm_mq08_oberlinpt2_hildaoffice_hub",
        ]
        .into_iter()
        .zip(1..)
        .map(|(eid, raw)| (raw, eid.as_bytes().to_vec()))
        .collect();
        let find = |name| match_scene(name, quest, &scenes);
        assert_eq!(find("Storm_M808_OberlinPt2_HildaIntercom01"), Some(1));
        assert_eq!(find("Storm_M808_OberlinPt2_HildaIntercom02"), Some(2));
        assert_eq!(find("Storm_MQ08_OberlinPt2_OberlinReturn"), Some(3), "exact beats the longer scene it prefixes");
        assert_eq!(find("Storm_MQ08_OberlinPt2_HildaIntercom03"), None, "a slip outside the quest name is another scene");
        assert_eq!(find("Storm_MQ08_OberlinPt2_HildaOff"), None, "a prefix must end at a segment");
        assert_eq!(find("Storm_M808_OberlinPt2_HildaOffice"), None, "two scenes start with it");
    }

    #[test]
    fn sets_the_scene_end_after_its_last_action_and_before_xnam() {
        let mut subs: Vec<Sub> = [phase("Intro"), vec![(b"ANAM", vec![3, 0]), (b"ALID", 5u32.to_le_bytes().to_vec()), (b"ANAM", vec![])]]
            .concat()
            .into_iter()
            .chain([(b"PNAM", vec![0; 4]), (b"INAM", vec![0; 4]), (b"VNAM", vec![0; 16]), (b"XNAM", vec![0; 4])])
            .map(|(sig, data)| Sub { sig: *sig, data })
            .collect();
        assert!(set_scene_end_stage(&mut subs, 2500));
        let sigs: Vec<&[u8; 4]> = subs.iter().map(|s| &s.sig).collect();
        assert_eq!(&sigs[sigs.len() - 3..], [b"VNAM", b"SCQS", b"XNAM"]);
        let scqs = subs.iter().find(|s| s.sig == *b"SCQS").unwrap();
        assert_eq!(scqs.data, [(-1i16).to_le_bytes(), 2500i16.to_le_bytes()].concat(), "On Begin stays unset");
        assert!(!set_scene_end_stage(&mut subs, 2600), "a scene end that sets a stage keeps it");
        assert_eq!(subs.iter().filter(|s| s.sig == *b"SCQS").count(), 1);
    }

    const OWN: u32 = 0x0100_0000;

    fn world_with(quests: Vec<(u32, Vec<(&'static [u8; 4], Vec<u8>)>)>) -> World<'static> {
        let source_recs: Vec<Rec> = quests.iter().map(|(id, subs)| rec(b"QUST", *id, subs.clone())).collect();
        let source = Plugin::from_records("SeventySix.esm", &[], &source_recs).unwrap();
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[]).unwrap();
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let mut world = World::new(target, vec![fo4], Some(Arc::new(source)));
        for (id, subs) in quests {
            world.add(rec(b"QUST", OWN | id, subs.into_iter().filter(|(sig, _)| *sig == b"INDX").collect()));
            let (source_quest, target_quest) = (world.source_key(id), world.target_key(OWN | id));
            world.add_mapping(source_quest, target_quest);
        }
        world
    }

    fn add_scene(world: &mut World, quest: u32, scene: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) {
        world.add_in_group(rec(b"SCEN", scene, subs), vec![GroupKey { label: *b"QUST", kind: 0 }, GroupKey { label: quest.to_le_bytes(), kind: QUEST_CHILDREN }]);
    }

    fn action() -> Vec<(&'static [u8; 4], Vec<u8>)> {
        vec![(b"ANAM", vec![3, 0]), (b"ALID", 5u32.to_le_bytes().to_vec()), (b"INAM", 1u32.to_le_bytes().to_vec()), (b"ANAM", vec![])]
    }

    fn scene_end_stages(rec: &Rec) -> Vec<(i16, i16)> {
        let tail = rec.subs.iter().rposition(|s| s.sig == *b"ANAM" && s.data.is_empty()).unwrap();
        rec.subs[tail..].iter().filter(|s| s.sig == *b"SCQS").map(|s| (u16_at(&s.data, 0) as i16, u16_at(&s.data, 2) as i16)).collect()
    }

    #[test]
    fn sets_on_start_of_the_named_phase_only_where_no_stage_is_set() {
        let (quest, hub, scripted) = (OWN | 0x72C01B, OWN | 0x73141B, OWN | 0x73141C);
        let mut world = world_with(vec![(
            0x0072_C01B,
            vec![
                stage(510),
                (b"SCFC", zstring("Set by Phase 1 of the Storm_MQ07_OberlinPt1_DwellersReturn_Hub scene")),
                stage(550),
                (b"SCFC", zstring("Set by Phase 2 of the Storm_MQ07_OberlinPt1_DwellersReturn_Hub scene.")),
                stage(600),
                (b"SCFC", zstring("Set by Stage 3 of the Storm_MQ07_OberlinPt1_DwellersReturn_Hub Scene")),
                stage(610),
                (b"SCFC", zstring("Set by Phase 4 of the Storm_MQ07_OberlinPt1_DwellersReturn_Hub scene")),
                stage(620),
                (b"SCFC", zstring("Set by Phase 4 of the Storm_MQ07_OberlinPt1_DwellersReturn_Hub scene")),
                stage(700),
                (b"SCFC", zstring("Set by Phase 1 of the Storm_MQ07_OberlinPt1_OberlinReturn scene")),
                stage(800),
                (b"SCFC", zstring("Set by Phase 9 of the Storm_MQ07_OberlinPt1_DwellersReturn_Hub scene")),
            ],
        )]);

        let mut hub_subs = vec![(b"EDID", zstring("Storm_MQ07_OberlinPt1_DwellersReturn_Hub")), (b"FNAM", 0u32.to_le_bytes().to_vec())];
        hub_subs.extend(phase("Return Intro"));
        let mut gossip = phase("Vault Gossip");
        gossip.insert(5, (b"SCQS", [(-1i16).to_le_bytes(), (-1i16).to_le_bytes()].concat()));
        hub_subs.extend(gossip);
        let mut already = phase("Stage Complete");
        already.insert(5, (b"SCQS", [(-1i16).to_le_bytes(), 300i16.to_le_bytes()].concat()));
        hub_subs.extend(already);
        hub_subs.extend(phase("Shared"));
        hub_subs.extend(action());
        add_scene(&mut world, quest, hub, hub_subs);
        let mut scripted_subs = vec![(b"EDID", zstring("Storm_MQ07_OberlinPt1_OberlinReturn")), (b"VMAD", vec![6, 0, 2, 0, 0, 0])];
        scripted_subs.extend(phase("intro"));
        add_scene(&mut world, quest, scripted, scripted_subs);

        let report = Rules.run(&mut world);

        let hub_rec = world.target_record(hub).unwrap();
        assert_eq!(
            phase_stages(&hub_rec),
            [Some((510, -1)), Some((550, -1)), Some((-1, 300)), None],
            "phase 1 gains SCQS, phase 2 fills its empty one, phase 3 keeps its own, phase 4 is claimed twice, phase 9 does not exist"
        );
        let first = hub_rec.subs.iter().position(|s| s.sig == *b"SCQS").unwrap();
        assert_eq!((hub_rec.subs[first - 1].sig, hub_rec.subs[first + 1].sig), (*b"WNAM", *b"HNAM"), "SCQS closes the phase");
        assert!(world.target_record(scripted).unwrap().subs.iter().all(|s| s.sig != *b"SCQS"), "a scene with fragments keeps them");
        assert_eq!(report.total_changed(), 1);
    }

    #[test]
    fn sets_the_scene_end_from_scene_notes_and_the_prose_table() {
        let (mq08, mq09) = (0x006F_BF34, 0x006F_BF37);
        let (intercom, overlap, hilda_return, hugo) = (OWN | 0x74E4D3, OWN | 0x74E4D4, OWN | 0x74E4D5, OWN | 0x74E4D6);
        let mut world = world_with(vec![
            (
                mq08,
                vec![
                    (b"EDID", zstring("Storm_MQ08_OberlinPt2")),
                    stage(800),
                    (b"SCFC", zstring("How does it progress?\r\n---\r\n  Stage set from:  SCENE Storm_M808_OberlinPt2_HildaIntercom01")),
                    stage(1300),
                    (b"SCFC", zstring("Stage set from:  SCENE Storm_M808_OberlinPt2_HildaIntercom02")),
                    stage(2500),
                    (b"SCFC", zstring("Stage set from:  SCENE Storm_MQ08_OberlinPt2_HildaReturn")),
                    stage(2600),
                    (b"SCFC", zstring("Stage set from:   SCENE Storm_MQ08_OberlinPt2_HildaReturn_Overlap")),
                ],
            ),
            (mq09, vec![(b"EDID", zstring("Storm_MQ09_OberlinPt3")), stage(610), (b"SCFC", zstring("set by completing hugo dialogue"))]),
        ]);
        let scene = |eid: &str| [vec![(b"EDID", zstring(eid))], phase("Intro"), action(), vec![(b"PNAM", vec![0; 4]), (b"XNAM", vec![0; 4])]].concat();
        add_scene(&mut world, OWN | mq08, intercom, scene("Storm_MQ08_OberlinPt2_HildaIntercom01_Greenhouse"));
        add_scene(&mut world, OWN | mq08, hilda_return, scene("Storm_MQ08_OberlinPt2_HildaReturn"));
        add_scene(&mut world, OWN | mq08, overlap, scene("Storm_MQ08_OberlinPt2_HildaReturn_Overlap"));
        add_scene(&mut world, OWN | mq09, hugo, scene("Storm_MQ09_OberlinPt3_HugoOptional"));

        let report = Rules.run(&mut world);

        let end = |raw| scene_end_stages(&world.target_record(raw).unwrap());
        assert_eq!(end(intercom), [(-1, 800)], "M808 for MQ08, and the scene's own suffix");
        assert_eq!(end(hilda_return), [(-1, 2500)], "the exact name, not the _Overlap scene it prefixes");
        assert_eq!(end(overlap), [(-1, 2600)]);
        assert_eq!(end(hugo), [(-1, 610)], "the prose table");
        assert_eq!(report.total_changed(), 4, "Intercom02 has no scene and never falls back to Intercom01");
    }

    #[test]
    fn a_stage_that_an_answer_sets_is_not_set_by_leaving_the_talk() {
        let (quest, talk, elsewhere, speech, topic) = (OWN | 0x648280, OWN | 0x64F91D, OWN | 0x64F91E, OWN | 0x64F91F, OWN | 0x65FF7D);
        let mut world = world_with(vec![(
            0x0064_8280,
            vec![
                stage(1820), (b"SCFC", zstring("Set by scene Mission_Pitt_Collars")),
                stage(1900), (b"SCFC", zstring("Set by scene Mission_Pitt_Farewell")),
                stage(2000), (b"SCFC", zstring("Set by scene Mission_Pitt_Speech")),
            ],
        )]);
        let uses = |sig, id: u32| vec![(sig, id.to_le_bytes().to_vec())];
        for (scene, name, topics) in [
            (talk, "Mission_Pitt_Collars", [uses(b"PTOP", 1), uses(b"NNGT", topic)].concat()),
            (elsewhere, "Mission_Pitt_Farewell", uses(b"PTOP", 1)),
            (speech, "Mission_Pitt_Speech", uses(b"DATA", topic)),
        ] {
            let mut act = action();
            act.splice(3..3, topics);
            add_scene(&mut world, quest, scene, [vec![(b"EDID", zstring(name))], phase("Talk"), act].concat());
        }
        for (info, line_stage) in [(0x65FF85, 1820i16), (0x65FF86, 1900), (0x65FF87, 2000)] {
            world.add_in_group(
                rec(b"INFO", OWN | info, vec![(b"TIQS", [(-1i16).to_le_bytes(), line_stage.to_le_bytes()].concat())]),
                vec![GroupKey { label: *b"QUST", kind: 0 }, GroupKey { label: quest.to_le_bytes(), kind: QUEST_CHILDREN }, GroupKey { label: topic.to_le_bytes(), kind: TOPIC_CHILDREN }],
            );
        }
        Rules.run(&mut world);
        let end = |id| scene_end_stages(&world.target_record(id).unwrap());
        assert!(end(talk).is_empty());
        assert_eq!(end(elsewhere), [(-1, 1900)]);
        assert_eq!(end(speech), [(-1, 2000)]);
    }
}
