//! Gives converted quests with a completing stage a `QuestCompletionXP` (`XNAM`) global. FO76 pays ordinary
//! completion XP through `GMRW` reward records on the completing stages, FO4 through the quest's flat `XNAM`
//! GLOB. Prefer the source quest's own `XNAM`, then unconditional rewards, then rewards for the active player
//! alone. Conflicting completion globals fall back to FO76's `XPNone`.

use conv_codecs::ctda::Ctda;
use conv_codecs::{Codec, Game};
use conv_core::error::ConversionError;
use rustc_hash::FxHashSet;

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::plugin::Rec;
use conv_core::world::{FormKey, World};

use super::rewards::{FO76_XP_NONE, complete_flag, editor_id, form_field, quests_with_source, set_xnam};

pub const FACTORY: RuleFactory = RuleFactory { name: "repair_quest_completion_xp", build };
const GET_IS_ACTIVE_PLAYER: u16 = 837;

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let source_game = run.source_game;
    Ok((source_game == "fo76").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SourceXp {
    Global(FormKey),
    Curve(FormKey),
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let source_xp_none = world
            .source
            .as_ref()
            .map(|source| world.source_key((source.own_index() << 24) | FO76_XP_NONE))
            .filter(|fk| world.source_record(*fk).is_some_and(|r| r.sig == *b"GLOB" && r.first(b"EDID").is_some_and(|e| editor_id(e) == b"XPNone")));
        let mut changed = Vec::new();
        for (raw, source_fk) in quests_with_source(world) {
            let Some(mut target) = world.target_record(raw) else { continue };
            let has_xp = target.subs.iter().any(|s| s.sig == *b"XNAM" && s.data.len() >= 4 && u32::from_le_bytes(s.data[..4].try_into().unwrap()) & 0x00FF_FFFF != 0);
            if has_xp || !target.subs.iter().any(|s| s.sig == *b"QSDT" && complete_flag(&s.data)) {
                continue;
            }
            let Some(source) = world.source_record(source_fk) else { continue };
            let global = match choose(world, &source, source_xp_none) {
                Some(SourceXp::Global(global)) => target_global(world, global),
                _ => None,
            };
            let Some(global) = global.and_then(|g| world.target_raw(g)) else { continue };
            set_xnam(&mut target, global);
            changed.push(target);
        }
        let mut report = Report::default();
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

fn choose(world: &World, quest: &Rec, xp_none: Option<FormKey>) -> Option<SourceXp> {
    if let Some(global) = quest.subs.iter().filter(|s| s.sig == *b"XNAM").find_map(|s| form_field(world, &s.data)) {
        return Some(SourceXp::Global(global));
    }
    let mut in_stage = false;
    let mut completes = false;
    let mut rewards = FxHashSet::default();
    let mut player_logs = Vec::new();
    for sub in &quest.subs {
        match &sub.sig {
            b"INDX" => (in_stage, completes) = (true, false),
            b"QSDT" if in_stage => {
                completes = complete_flag(&sub.data);
                if completes {
                    player_logs.push(Vec::new());
                }
            }
            b"QRWD" if in_stage && completes => {
                let Some(reward) = form_field(world, &sub.data) else { continue };
                if let Some(xp) = reward_xp(world, reward, player_logs.last_mut()?) {
                    rewards.insert(xp);
                }
            }
            _ => {}
        }
    }
    // A failure can also complete the quest without a reward (Lucky Mucker stage 900).
    // Flat XP would pay it too, so require one matching player grant on every completion.
    if rewards.is_empty() && player_logs.iter().all(|log| matches!(log.as_slice(), [SourceXp::Global(_)])) {
        rewards.extend(player_logs.into_iter().flatten());
    }
    if rewards.len() == 1 {
        return rewards.into_iter().next();
    }
    xp_none.map(SourceXp::Global)
}

fn reward_xp(world: &World, reward: FormKey, player_rewards: &mut Vec<SourceXp>) -> Option<SourceXp> {
    let rec = world.source_record(reward).filter(|r| r.sig == *b"GMRW")?;
    for group in rec.subs.split(|s| s.sig == *b"ITME").filter(|g| !g.is_empty()) {
        let mut conditions = group.iter().filter(|s| matches!(&s.sig, b"CTDA" | b"CIS1" | b"CIS2"));
        if let Some(condition) = conditions.next() {
            if condition.sig != *b"CTDA" || conditions.next().is_some() {
                continue;
            }
            let Some(c) = Ctda::parse(&condition.data, Game::Fo76) else { continue };
            if c.function != GET_IS_ACTIVE_PLAYER || c.type_flags != 0 || c.run_on != 0 || c.comparison_f32() != 1.0 {
                continue;
            }
            for sub in group.iter().filter(|s| matches!(&s.sig, b"NAM7" | b"XPCT")) {
                let Some(key) = form_field(world, &sub.data) else { continue };
                player_rewards.push(if sub.sig == *b"NAM7" { SourceXp::Global(key) } else { SourceXp::Curve(key) });
            }
            continue;
        }
        let field = |sig: &[u8; 4]| group.iter().find(|s| s.sig == *sig).and_then(|s| form_field(world, &s.data));
        if let Some(global) = field(b"NAM7") {
            return Some(SourceXp::Global(global));
        }
        if let Some(curve) = field(b"XPCT") {
            return Some(SourceXp::Curve(curve));
        }
    }
    None
}

fn target_global(world: &World, source: FormKey) -> Option<FormKey> {
    let target = world.map_source(source)?;
    if !world.is_target_plugin(target) {
        return Some(target);
    }
    world.target_record(world.target_raw(target)?).filter(|r| r.sig == *b"GLOB").map(|_| target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Sub};
    use std::sync::Arc;

    fn xp(id: u32) -> Sub {
        Sub { sig: *b"NAM7", data: id.to_le_bytes().to_vec() }
    }

    fn active_player(value: f32) -> Sub {
        let mut data = vec![0; 32];
        data[4..8].copy_from_slice(&value.to_le_bytes());
        data[8..10].copy_from_slice(&837u16.to_le_bytes());
        Sub { sig: *b"CTDA", data }
    }

    fn completion_xp(subs: Vec<Sub>) -> Option<u32> {
        quest_xp(subs, vec![])
    }

    fn quest_xp(subs: Vec<Sub>, other_stages: Vec<Sub>) -> Option<u32> {
        let reward = Rec { sig: *b"GMRW", form_id: 0x631232, flags: 0, version_control: 0, form_version: 211, version2: 0, subs };
        let source = Plugin::from_records("SeventySix.esm", &[], &[reward]).unwrap();
        let target = Plugin::from_records("SeventySix.esm", &[], &[]).unwrap();
        let world = World::new(target, vec![], Some(Arc::new(source)));
        let mut quest = Rec {
            sig: *b"QUST", form_id: 0x04695D, flags: 0, version_control: 0, form_version: 211, version2: 0,
            subs: vec![
                Sub { sig: *b"INDX", data: vec![90, 0, 0, 0] },
                Sub { sig: *b"QSDT", data: vec![1] },
                Sub { sig: *b"QRWD", data: 0x631232u32.to_le_bytes().to_vec() },
            ],
        };
        quest.subs.extend(other_stages);
        match choose(&world, &quest, None) {
            Some(SourceXp::Global(key)) => Some(key.local),
            _ => None,
        }
    }

    #[test]
    fn lucky_mucker_failure_without_reward_must_not_pay_success_xp() {
        let groups = vec![xp(1), active_player(1.0)];
        let mut other = vec![Sub { sig: *b"INDX", data: vec![0x84, 3, 0, 0] }, Sub { sig: *b"QSDT", data: vec![1] }];
        assert_eq!(quest_xp(groups.clone(), other.clone()), None);
        assert_eq!(quest_xp(vec![xp(2)], other.clone()), Some(2));
        other.push(Sub { sig: *b"QRWD", data: 0x631232u32.to_le_bytes().to_vec() });
        assert_eq!(quest_xp(groups, other), Some(1));
    }

    #[test]
    fn ambiguous_or_non_player_gates_never_become_flat_xp() {
        let active = active_player(1.0);
        let end = Sub { sig: *b"ITME", data: vec![] };
        assert_eq!(completion_xp(vec![xp(1), active.clone(), end, xp(2), active.clone()]), None);
        assert_eq!(completion_xp(vec![xp(1), xp(2), active.clone()]), None);
        assert_eq!(completion_xp(vec![xp(1), active.clone(), active_player(0.0)]), None);
        assert_eq!(completion_xp(vec![xp(1), Sub { sig: *b"CTDA", data: vec![0; 28] }]), None);
        assert_eq!(completion_xp(vec![xp(1), active.clone(), Sub { sig: *b"CIS1", data: vec![0] }]), None);
        assert_eq!(completion_xp(vec![xp(1), active_player(0.0)]), None);
        for (offset, value) in [(0, 1), (0, 4), (0, 32), (8, 74), (20, 1)] {
            let mut other = active.clone();
            other.data[offset] = value;
            assert_eq!(completion_xp(vec![xp(1), other]), None);
        }
    }
}
