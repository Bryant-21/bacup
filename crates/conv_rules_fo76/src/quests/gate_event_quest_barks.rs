//! Gates converted bark topics on their owning quest running.
//!
//! FO76 scopes event-quest barks with `GetIsAliasRef(..) == 0` or `GetStage(..) < N`, which both pass on a
//! dormant quest, so in FO4 only `GetIsVoiceType` survives and every actor of that voice barks map-wide
//! (`TW003`: every super mutant shouts "Freedom!"). INFOs under a bark topic (`DIAL.SNAM` not SCEN/CUST/GREE)
//! whose `QNAM` quest is in this plugin and not `StartGameEnabled` get `GetQuestRunning(<quest>) == 1`
//! prepended, so it ANDs instead of joining a trailing OR group.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::world::World;

use super::common::{INFO_OPTIONAL_FORMIDS, ctda_sub, drop_null_formids, has_condition, info_condition_position, sync_condition_counts};
use super::{OBJECT_ID, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "gate_event_quest_barks", build };

const GET_QUEST_RUNNING: u16 = 56;
const START_GAME_ENABLED: u8 = 0x01;
const TOPIC_CHILDREN: i32 = 7;
const PLAYER_DRIVEN_TOPIC_SUBTYPES: &[[u8; 4]] = &[*b"SCEN", *b"CUST", *b"GREE"];

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let target_game = run.target_game;
    Ok((target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn needs_mapper(&self) -> bool { false }

    fn run(&self, world: &mut World) -> Report {
        let mut quests = FxHashSet::default();
        let mut autostart = FxHashSet::default();
        for quest in world.target_form_ids(b"QUST") {
            quests.insert(quest);
            if world.target_record(quest).and_then(|r| r.first(b"DNAM").map(|d| d.len() >= 2 && d[0] & START_GAME_ENABLED != 0)) == Some(true) {
                autostart.insert(quest);
            }
        }
        let mut gated_topics = FxHashMap::default();
        for topic in world.target_form_ids(b"DIAL") {
            let Some(rec) = world.target_record(topic) else { continue };
            let bark = rec.first(b"SNAM").and_then(|d| <[u8; 4]>::try_from(d.get(..4)?).ok()).is_some_and(|s| !PLAYER_DRIVEN_TOPIC_SUBTYPES.contains(&s));
            let owner = rec.first(b"QNAM").filter(|d| d.len() >= 4).map(|d| u32_at(d, 0)).filter(|q| *q != 0);
            if let (true, Some(owner)) = (bark, owner) {
                gated_topics.insert(topic & OBJECT_ID, owner);
            }
        }
        gated_topics.retain(|_, owner| quests.contains(owner) && !autostart.contains(owner));
        let mut owner_by_info = FxHashMap::default();
        for info in world.target_form_ids(b"INFO") {
            let Some(group) = world.target.group_path(info).last().filter(|g| g.kind == TOPIC_CHILDREN) else { continue };
            if let Some(owner) = gated_topics.get(&(u32::from_le_bytes(group.label) & OBJECT_ID)) {
                owner_by_info.insert(info & OBJECT_ID, *owner);
            }
        }
        let mut changed = Vec::new();
        for info in world.target_form_ids(b"INFO") {
            let Some(&owner) = owner_by_info.get(&(info & OBJECT_ID)) else { continue };
            let Some(mut rec) = world.target_record(info) else { continue };
            if has_condition(&rec, GET_QUEST_RUNNING, owner) {
                continue;
            }
            let at = info_condition_position(&rec);
            rec.subs.insert(at, ctda_sub(GET_QUEST_RUNNING, owner, 0, -1));
            sync_condition_counts(&mut rec);
            drop_null_formids(&mut rec, INFO_OPTIONAL_FORMIDS);
            changed.push(rec);
        }
        let mut report = Report::default();
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}
