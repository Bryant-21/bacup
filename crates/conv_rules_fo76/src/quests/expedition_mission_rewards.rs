//! Attaches `B21:ExpeditionMissionRewards` to the five FO76 Expedition mission quests and points their `XNAM`
//! at `XPNone`. FO76 pays an Expedition by how many optional objectives the team completed (tier XP +
//! stamps), server-side. The script pays the tier when stage 9000 is set; the flat completion XP is
//! suppressed so the tier is not paid twice. Each quest's stages and reward forms are pinned below and
//! checked against the source before anything is attached.

use conv_core::error::ConversionError;
use conv_codecs::vmad::Value;

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::world::{FormKey, World};

use super::rewards::{Attach, FO76_XP_NONE, attach_script, editor_id, object, objects, property, script, set_xnam};

pub const FACTORY: RuleFactory = RuleFactory { name: "repair_expedition_mission_rewards", build };

const REWARD_SCRIPT: &str = "B21:ExpeditionMissionRewards";
const STAMP_ITEM: u32 = 0x645E16;
const COMPLETION_STAGE: i32 = 9000;

struct MissionRewardSpec {
    source_quest: u32,
    source_quest_eid: &'static str,
    optional_stages: [i32; 3],
    xp_globals: [u32; 4],
    stamp_counts: [i32; 4],
}

const MISSION_REWARD_SPECS: &[MissionRewardSpec] = &[
    MissionRewardSpec {
        source_quest: 0x6BAA3D,
        source_quest_eid: "XPD_AC01_Mission_Tax",
        optional_stages: [5000, 3690, 2650],
        xp_globals: [0x641F0A, 0x641F09, 0x6371B3, 0x6F8B30],
        stamp_counts: [3, 5, 10, 15],
    },
    MissionRewardSpec {
        source_quest: 0x6B231C,
        source_quest_eid: "XPD_AC02_Mission_Sensation",
        optional_stages: [1800, 1805, 1810],
        xp_globals: [0x641F0A, 0x641F09, 0x6371B3, 0x6371B4],
        stamp_counts: [3, 5, 10, 15],
    },
    MissionRewardSpec {
        source_quest: 0x6274EC,
        source_quest_eid: "XPD_Pitt01_Mission",
        optional_stages: [1675, 4950, 4531],
        xp_globals: [0x641F0A, 0x641F09, 0x6371B3, 0x6371B4],
        stamp_counts: [1, 2, 5, 8],
    },
    MissionRewardSpec {
        source_quest: 0x648280,
        source_quest_eid: "XPD_Pitt02_Mission",
        optional_stages: [1810, 7300, 5100],
        xp_globals: [0x6D21E1, 0x6D21E2, 0x6D21E3, 0x6D21E4],
        stamp_counts: [2, 3, 6, 9],
    },
    MissionRewardSpec {
        source_quest: 0x6DBABB,
        source_quest_eid: "XPD_AC03_Mission_Human",
        optional_stages: [860, 870, 750],
        xp_globals: [0x6EF765, 0x6EF766, 0x6EF767, 0x6F8B35],
        stamp_counts: [3, 5, 10, 15],
    },
];

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let source_game = run.source_game;
    Ok((source_game == "fo76").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let mut changed = Vec::new();
        for spec in MISSION_REWARD_SPECS {
            if let Err(reason) = repair(world, spec, &mut changed) {
                report.warn(FACTORY.name, format!("repair_expedition_mission_rewards:{:06X}:{reason}", spec.source_quest));
            }
        }
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

fn repair(world: &World, spec: &MissionRewardSpec, changed: &mut Vec<conv_core::plugin::Rec>) -> Result<(), &'static str> {
    let source_plugin = world.source.as_ref().ok_or("source_quest_unreadable")?;
    let source_key = |local: u32| world.source_key((source_plugin.own_index() << 24) | local);
    let quest = world.source_record(source_key(spec.source_quest)).ok_or("source_quest_unreadable")?;
    let stages: Vec<i32> = quest.subs.iter().filter(|s| s.sig == *b"INDX").filter_map(|s| Some(i16::from_le_bytes(s.data.get(..2)?.try_into().ok()?) as i32)).collect();
    if quest.sig != *b"QUST"
        || quest.first(b"EDID").map(editor_id) != Some(spec.source_quest_eid.as_bytes())
        || !stages.contains(&COMPLETION_STAGE)
        || !spec.optional_stages.iter().all(|stage| stages.contains(stage))
    {
        return Err("source_quest_contract_mismatch");
    }
    let target_quest = world.map_source(source_key(spec.source_quest)).ok_or("quest_unmapped")?;
    let map = |local: u32| world.map_source(source_key(local));
    let xp_globals = spec.xp_globals.iter().map(|local| map(*local)).collect::<Option<Vec<FormKey>>>().ok_or("reward_reference_unmapped")?;
    let stamp_item = map(STAMP_ITEM).ok_or("reward_reference_unmapped")?;
    let xp_none = map(FO76_XP_NONE).ok_or("reward_reference_unmapped")?;
    let has_sig = |fk: FormKey, sig: &[u8; 4]| world.target_raw(fk).and_then(|raw| world.target_record(raw)).is_some_and(|r| r.sig == *sig);
    if !has_sig(target_quest, b"QUST") || !has_sig(xp_none, b"GLOB") || !has_sig(stamp_item, b"MISC") || !xp_globals.iter().all(|g| has_sig(*g, b"GLOB")) {
        return Err("target_reference_type_mismatch");
    }
    let properties = (|| {
        Some(vec![
            property("OptionalStages", Value::IntArray(spec.optional_stages.to_vec())),
            property("TierXP", objects(world, xp_globals.iter().copied())?),
            property("TierStampCounts", Value::IntArray(spec.stamp_counts.to_vec())),
            property("StampItem", Value::Object(object(world, stamp_item)?)),
        ])
    })()
    .ok_or("reward_vmad_encode_failed")?;
    let mut target = world.target_record(world.target_raw(target_quest).ok_or("target_quest_unreadable")?).ok_or("target_quest_unreadable")?;
    let mut vmads = target.subs.iter_mut().filter(|s| s.sig == *b"VMAD");
    let vmad = vmads.next().ok_or("quest_vmad_missing")?;
    if vmads.next().is_some() {
        return Err("multiple_vmad_subrecords");
    }
    let mut patched = vmad.data.clone();
    let vmad_changed = match attach_script(&mut patched, &script(REWARD_SCRIPT, properties)) {
        Attach::Changed => true,
        Attach::AlreadyPresent => false,
        Attach::Conflict(reason) => return Err(reason),
    };
    vmad.data = patched;
    let xnam_changed = set_xnam(&mut target, world.target_raw(xp_none).ok_or("reward_vmad_encode_failed")?);
    if vmad_changed || xnam_changed {
        changed.push(target);
    }
    Ok(())
}
